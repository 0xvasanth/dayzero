//! The layer that refuses requests over the limit.

use std::sync::{Arc, Once};
use std::time::Duration;

use http::{HeaderMap, HeaderName, HeaderValue, header};

use crate::clients::Clients;
use crate::error::ErrorCode;
use crate::server::middleware::traffic::Redis;
use crate::server::middleware::traffic::per::of_client;
use crate::server::middleware::traffic::rate_limit::memory::Memory;
use crate::server::middleware::traffic::rate_limit::{RateLimit, Status, Store};
use crate::server::middleware::{Layer, Next, Per};
use crate::server::routes::{IntoResponse, Request, Response};
use crate::{Error, Result};

const LIMIT: HeaderName = HeaderName::from_static("ratelimit-limit");
const REMAINING: HeaderName = HeaderName::from_static("ratelimit-remaining");
const RESET: HeaderName = HeaderName::from_static("ratelimit-reset");

/// Limit how often the same client or caller may make requests. More get a 429 with
/// `Retry-After`.
///
/// `per` says which requests count together. `name` separates limits from each other, so give
/// each its own. All routes of a group share one limit.
///
/// Every answer carries `RateLimit-Limit`, `RateLimit-Remaining` and `RateLimit-Reset` in
/// seconds. When several limits apply, these are of the one with the least remaining.
///
/// The counts are kept in the app's Redis. An app without one counts in each copy on its own,
/// so that several copies together allow more, and says so in the log at start. While Redis does
/// not answer, that is logged and requests go ahead, unless
/// [`deny_without_store`](RateLimit::deny_without_store) is set. `App` does not start without
/// that Redis, and is not ready while it is away, unless `redis.required` is false.
///
/// ```
/// use dayzero::{Access, Routes};
/// use dayzero::server::middleware::{Per, RateLimit, rate_limit};
///
/// let limit = RateLimit { requests: 10, deny_without_store: true, ..Default::default() };
/// let routes = Routes::new("/login")
///     .post("/", async || "welcome", Access::Public)
///     .layer(rate_limit("login", limit, Per::client()));
/// # assert_eq!(routes.table()[0].layers, ["rate_limit(login: 10/60s)"]);
/// ```
pub fn rate_limit(name: &str, limit: RateLimit, per: Per) -> Layer {
    let label = format!(
        "rate_limit({name}: {}/{}s)",
        limit.requests.max(1),
        limit.period_secs.max(1)
    );
    let mut needs = per.needs();
    needs.if_there::<Redis>("redis");
    let name: Arc<str> = name.into();
    // Made here and not for each route, which would then have a limit of its own.
    let (memory, said) = (Arc::new(Memory::default()), Once::new());
    Layer::new(label, needs, move |next, clients| {
        let store = shared(clients)?.unwrap_or_else(|| {
            said.call_once(|| {
                let text = "there is no Redis, so each copy of the app counts this limit alone";
                tracing::info!(limit = &*name, "{text}");
            });
            memory.clone()
        });
        Ok(count(
            Arc::clone(&name),
            limit.clone(),
            per.clone(),
            store,
            next,
            clients,
        ))
    })
}

#[cfg(feature = "redis")]
fn shared(clients: &Clients) -> Result<Option<Arc<dyn Store>>> {
    let store = super::redis::OnRedis::new(clients)?;
    Ok(store.map(|store| Arc::new(store) as _))
}

#[cfg(not(feature = "redis"))]
fn shared(_: &Clients) -> Result<Option<Arc<dyn Store>>> {
    Ok(None)
}

fn count(
    name: Arc<str>,
    limit: RateLimit,
    per: Per,
    store: Arc<dyn Store>,
    next: Next,
    clients: &Clients,
) -> Next {
    let shared = Arc::new((name, limit, per, store, next, clients.clone()));
    Next::new(move |mut request: Request| {
        let shared = Arc::clone(&shared);
        async move {
            let (name, limit, per, store, next, clients) = &*shared;
            let next = next.clone();
            // An error, such as a wrong token, is for the access rule to report.
            let key = per.of(&mut request, clients).await;
            let key = key.unwrap_or_else(|_| of_client(&request));
            let status = match store.take(&format!("{name}:{key}"), limit).await {
                Ok(status) => status,
                Err(error) => {
                    tracing::warn!(limit = &**name, %error, "rate limit store failed");
                    if !limit.deny_without_store {
                        return next.run(request).await;
                    }
                    let message = "The service is temporarily unavailable";
                    return Error::new(ErrorCode::ServiceUnavailable, message).into_response();
                }
            };
            let mut response = if status.allowed {
                next.run(request).await
            } else {
                tracing::debug!(limit = &**name, "rate limit exceeded");
                refuse(&status)
            };
            describe(response.headers_mut(), limit, &status);
            response
        }
    })
}

fn refuse(status: &Status) -> Response {
    let error = Error::new(ErrorCode::RateLimited, "Too many requests, try again later");
    let mut response = error.into_response();
    let wait = seconds(status.retry_after).max(1);
    response
        .headers_mut()
        .insert(header::RETRY_AFTER, wait.into());
    response
}

fn describe(headers: &mut HeaderMap, limit: &RateLimit, status: &Status) {
    // An inner limit was here first.
    let inner = headers
        .get(REMAINING)
        .and_then(|value| value.to_str().ok()?.parse().ok());
    if inner.is_some_and(|inner: u32| inner <= status.remaining) {
        return;
    }
    headers.insert(LIMIT, HeaderValue::from(limit.requests.max(1)));
    headers.insert(REMAINING, HeaderValue::from(status.remaining));
    headers.insert(RESET, HeaderValue::from(seconds(status.reset_after)));
}

/// Rounded up, so that a client that waits this long is not refused again.
fn seconds(duration: Duration) -> u64 {
    duration.as_secs() + u64::from(duration.subsec_nanos() > 0)
}
