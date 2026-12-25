//! How long a request may take.

use std::future::pending;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use tokio::time::sleep;

use crate::Error;
use crate::error::ErrorCode;
use crate::server::middleware::{Layer, Next};
use crate::server::routes::{IntoResponse, Request, Response};

/// Leaves a limit further out without effect, once a limit further in has taken over.
#[derive(Clone, Default)]
pub(super) struct TakenOver(Arc<AtomicBool>);

/// Answer 504 with code `TIMEOUT` when an answer has not begun within `limit`. A limit of zero
/// means that there is none.
///
/// The innermost limit wins, so a group of routes can take longer than the setting
/// `server.time_limit_secs`, or has to be faster. Requests with an `Idempotency-Key` have the limit
/// of [`IdempotencyConfig`](crate::server::middleware::IdempotencyConfig) as well.
///
/// The handler is dropped, so its work stops at the `.await` it is waiting on. Reading the body
/// of the request counts, so give routes for large uploads more time. Sending the answer does
/// not count: streams and WebSockets are not cut off. [`Download`](crate::server::routes::Download)
/// says what that means when a client stops reading.
///
/// ```
/// use dayzero::{Access, Routes, server::middleware::time_limit};
/// use std::time::Duration;
///
/// let routes = Routes::new("/reports")
///     .get("/", async || "a slow report", Access::SignedIn)
///     .layer(time_limit(Duration::from_secs(120)));
/// # assert_eq!(routes.table()[0].layers, ["time_limit(120s)"]);
/// ```
pub fn time_limit(limit: Duration) -> Layer {
    let name = match limit.is_zero() {
        true => "time_limit(none)".to_owned(),
        false => format!("time_limit({limit:?})"),
    };
    Layer::from_fn(name, move |request, next| run(limit, request, next))
}

async fn run(limit: Duration, mut request: Request, next: Next) -> Response {
    let taken_over = take_over(&mut request);
    if limit.is_zero() {
        return next.run(request).await;
    }
    let too_late = async {
        sleep(limit).await;
        if taken_over.0.load(Ordering::Relaxed) {
            pending::<()>().await;
        }
    };
    tokio::select! {
        biased;
        response = async { next.run(request).await } => response,
        () = too_late => {
            tracing::warn!(?limit, "request took too long, dropping it");
            Error::new(ErrorCode::Timeout, "The request took too long").into_response()
        }
    }
}

/// Turn off the limit further out, for a layer that has one of its own from here on. The result
/// says whether yet another one, further in, has done the same to this one.
pub(super) fn take_over(request: &mut Request) -> TakenOver {
    let own = TakenOver::default();
    if let Some(TakenOver(outer)) = request.extensions_mut().insert(own.clone()) {
        outer.store(true, Ordering::Relaxed);
    }
    own
}
