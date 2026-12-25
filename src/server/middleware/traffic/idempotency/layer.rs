//! The layer that recognises a repeated request.

use std::sync::{Arc, Once};
use std::time::Duration;

use bytes::Bytes;
use http::{HeaderMap, HeaderName, HeaderValue, Method, header};
use uuid::Uuid;

use crate::clients::Clients;
use crate::error::ErrorCode;
use crate::server::middleware::traffic::Redis;
use crate::server::middleware::traffic::idempotency::memory::Memory;
use crate::server::middleware::traffic::idempotency::work::{Claim, finish, handle};
use crate::server::middleware::traffic::idempotency::{IdempotencyConfig, State, Store, answer};
use crate::server::middleware::traffic::per::{digest, of_client};
use crate::server::middleware::traffic::time_limit::take_over;
use crate::server::middleware::{Layer, Next, Per};
use crate::server::routes::{Argument, Body, IntoResponse, Request, Response};
use crate::{Error, Result};

const KEY: HeaderName = HeaderName::from_static("idempotency-key");
const MAX_KEY_LENGTH: usize = 255;
/// Added to the handler's time limit, to save the answer before the key is free again.
const HOLD_MARGIN: Duration = Duration::from_secs(10);

/// Marks a request that one of these layers looks after already.
#[derive(Clone)]
struct Recognised;

/// Make it safe to repeat a request that has an `Idempotency-Key` header.
///
/// The first request with a key is handled, and its answer is kept. A repeat gets that answer
/// again, with `Idempotent-Replayed: true`, and does not reach the handler.
///
/// | Repeat | Answer |
/// |---|---|
/// | while the first is being handled | 409, with `Retry-After` |
/// | with another method, path, query or body | 422 |
/// | after a 401, 408, 425, 429 or 5xx, or a panic | handled again |
///
/// `per` says whose keys belong together, and is nearly always [`Per::caller`]: whoever sends the
/// key of another in the same place could read their answer.
///
/// Good to know:
/// - `GET`, `HEAD`, `OPTIONS` and `TRACE` pass through.
/// - The handler finishes even if the client disconnects, so that a retry finds the result.
/// - Of two such layers around a route, only the outer one acts. In Redis, all groups of the app
///   share their keys: the same key for another route is a 422.
/// - The body of the request is read into memory, up to the
///   [`body_limit`](crate::server::middleware::body_limit) outside this layer. A limit inside it
///   comes too late.
/// - The body of the answer is read before it is sent. Event streams are passed on but not kept.
/// - Answers are kept in the app's Redis as they are, including any personal data in them. While
///   it does not answer, requests with a key get a 503: handling them could do the work twice.
/// - With [`Per::caller`], a request with a key gets the error of `App::caller`'s function while
///   that function fails with a 408, 425, 429 or 5xx. A repeat could not be recognised.
/// - An app without Redis keeps them in this process. That is for development: another copy of
///   the app, or this one after a restart, would do the work again. So production refuses to
///   start without a Redis.
///
/// ```
/// use dayzero::{Access, Routes};
/// use dayzero::server::middleware::{IdempotencyConfig, Per, idempotency};
///
/// # async fn pay() {}
/// let routes = Routes::new("/payments")
///     .post("/", pay, Access::needs("payments:write"))
///     .layer(idempotency(IdempotencyConfig::default(), Per::caller()));
/// ```
pub fn idempotency(config: IdempotencyConfig, per: Per) -> Layer {
    let mut needs = per.needs();
    let instead = "answers to repeated requests, kept in this process";
    needs.or_stand_in::<Redis>("redis", instead);
    let config = Arc::new(config);
    // Made here and not for each route, so that a key belongs to one route of the group.
    let (memory, said) = (Arc::new(Memory::default()), Once::new());
    Layer::new("idempotency", needs, move |next, clients| {
        let store = shared(clients)?.unwrap_or_else(|| {
            said.call_once(|| {
                tracing::warn!(
                    "there is no Redis, so only this copy of the app recognises repeated requests, until it restarts"
                );
            });
            memory.clone()
        });
        let shared = Arc::new((
            Arc::clone(&config),
            per.clone(),
            store,
            next,
            clients.clone(),
        ));
        Ok(Next::new(move |request| {
            let shared = Arc::clone(&shared);
            async move {
                let (config, per, store, next, clients) = &*shared;
                let answer = run(config, per, store, request, next.clone(), clients).await;
                answer.into_response()
            }
        }))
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

pub(super) async fn run(
    config: &IdempotencyConfig,
    per: &Per,
    store: &Arc<dyn Store>,
    mut request: Request,
    next: Next,
    clients: &Clients,
) -> Result<Response> {
    let safe = [Method::GET, Method::HEAD, Method::OPTIONS, Method::TRACE];
    if safe.contains(request.method()) {
        return Ok(next.run(request).await);
    }
    let Some(key) = client_key(request.headers())? else {
        if config.require_key {
            let message = "The Idempotency-Key header is required";
            return Err(Error::new(ErrorCode::InvalidFormat, message));
        }
        return Ok(next.run(request).await);
    };
    if request.extensions_mut().insert(Recognised).is_some() {
        return Ok(next.run(request).await);
    }
    let whose = match per.of(&mut request, clients).await {
        Ok(whose) => whose,
        // The repeat may find out who is calling. It then has another key than this request, and
        // would do the work again.
        Err(error) if answer::may_pass(error.status) => return Err(error),
        // Such as a wrong token, which is for the access rule to report.
        Err(_) => of_client(&request),
    };
    let body = Bytes::take(&mut request, clients).await?;
    let limit = Duration::from_secs(config.handler_timeout_secs.max(1));
    let claim = Claim {
        store: Arc::clone(store),
        key: digest(&[whose.as_bytes(), key.as_bytes()]),
        token: Uuid::new_v4().to_string(),
        limit,
        keep: Duration::from_secs(config.keep_secs.max(1)),
        max_bytes: config.max_response_bytes,
    };
    let fingerprint = fingerprint(&request, &body);
    *request.body_mut() = Body::from(body);
    finish(first(claim, fingerprint, request, next), clients).await
}

/// Handle the request if it is the first one with its key. The key can be taken from here on, so
/// this has to run to its end.
async fn first(
    claim: Claim,
    fingerprint: String,
    mut request: Request,
    next: Next,
) -> Result<Response> {
    let hold = claim.limit.saturating_add(HOLD_MARGIN);
    let state = claim
        .store
        .begin(&claim.key, &fingerprint, &claim.token, hold)
        .await;
    let state = match state {
        Ok(state) => state,
        Err(error) => {
            // A store that was only slow gives the key a moment later. The client does not wait.
            tokio::spawn(async move { claim.store.release(&claim.key, &claim.token).await });
            return Err(Error::from_service("idempotency", &error, true));
        }
    };
    match state {
        State::Started => {
            // Otherwise the client gets a 504 while the handler goes on and the key stays taken.
            take_over(&mut request);
            Ok(handle(claim, request, next).await)
        }
        State::Done(kept) => {
            answer::replay(kept).map_err(|error| Error::from_service("idempotency", &error, false))
        }
        State::Mismatch => {
            let code = ErrorCode::Custom("IDEMPOTENCY_KEY_REUSED".into());
            let message = "This Idempotency-Key was already used for a different request";
            Err(Error::new(code, message).with_status(422))
        }
        State::InProgress => {
            let code = ErrorCode::Custom("REQUEST_IN_PROGRESS".into());
            let message = "A request with this Idempotency-Key is still being handled";
            let mut response = Error::new(code, message).with_status(409).into_response();
            let headers = response.headers_mut();
            headers.insert(header::RETRY_AFTER, HeaderValue::from_static("1"));
            Ok(response)
        }
    }
}

fn client_key(headers: &HeaderMap) -> Result<Option<String>> {
    let mut keys = headers.get_all(KEY).iter();
    let Some(key) = keys.next() else {
        return Ok(None);
    };
    let valid = key.to_str().ok().filter(|key| {
        (1..=MAX_KEY_LENGTH).contains(&key.len()) && key.bytes().all(|b| b.is_ascii_graphic())
    });
    match (valid, keys.next()) {
        (Some(key), None) => Ok(Some(key.to_owned())),
        _ => {
            let message = "Idempotency-Key must be one value of 1 to 255 visible ASCII characters";
            Err(Error::new(ErrorCode::InvalidFormat, message))
        }
    }
}

/// What makes two requests the same.
fn fingerprint(request: &Request, body: &Bytes) -> String {
    let target = request.uri().path_and_query();
    let target = target.map_or("", |target| target.as_str());
    digest(&[
        request.method().as_str().as_bytes(),
        target.as_bytes(),
        body,
    ])
}
