//! Handling the first request with a key.

use std::panic::{AssertUnwindSafe, resume_unwind};
use std::sync::Arc;
use std::time::Duration;

use futures::FutureExt;
use tokio::sync::oneshot;
use tracing::Instrument;

use crate::clients::Clients;
use crate::error::ErrorCode;
use crate::runtime::{Shutdown, ShutdownTimings};
use crate::server::middleware::Next;
use crate::server::middleware::traffic::idempotency::{Kept, Store, answer};
use crate::server::routes::{IntoResponse, Request, Response};
use crate::{Error, Result};

/// The right to settle one key.
pub(super) struct Claim {
    pub store: Arc<dyn Store>,
    pub key: String,
    pub token: String,
    /// How long the handler may take.
    pub limit: Duration,
    /// How long to keep the answer.
    pub keep: Duration,
    /// The largest body to keep.
    pub max_bytes: usize,
}

/// Do the work on a task of its own, so that it goes on when the client disconnects. A stop of
/// the app waits for it.
pub(super) async fn finish(
    work: impl Future<Output = Result<Response>> + Send + 'static,
    clients: &Clients,
) -> Result<Response> {
    let (back, answer) = oneshot::channel();
    let work = async move {
        // Caught here, because the task would only log it.
        let answer = AssertUnwindSafe(work).catch_unwind().await;
        // When the client has left, nobody but the task can log it.
        if let Err(Err(panic)) = back.send(answer) {
            resume_unwind(panic);
        }
    };
    let work = work.in_current_span();
    // Routes that run without an `App` have no stop.
    let shutdown = clients.try_get::<Shutdown>();
    let shutdown = shutdown.unwrap_or_else(|| Shutdown::new(ShutdownTimings::default()));
    shutdown.spawn("idempotency", |_| work);
    match answer.await {
        Ok(Ok(answer)) => answer,
        // For the layer that catches panics, as if it had happened here.
        Ok(Err(panic)) => resume_unwind(panic),
        Err(error) => Err(Error::from_service("idempotency", &error, false)),
    }
}

/// Handle the request and keep its answer.
pub(super) async fn handle(claim: Claim, request: Request, next: Next) -> Response {
    let run = async {
        let response = next.run(request).await;
        answer::collect(response, claim.max_bytes).await
    };
    // Caught here so that a panic in the handler frees the key too.
    let run = AssertUnwindSafe(run).catch_unwind();
    match tokio::time::timeout(claim.limit, run).await {
        Ok(Ok(Ok((response, kept)))) => {
            claim.settle(kept).await;
            response
        }
        Ok(Ok(Err(error))) => {
            claim.settle(None).await;
            tracing::error!(%error, "response body failed");
            Error::new(ErrorCode::InternalServerError, "Something went wrong").into_response()
        }
        Ok(Err(panic)) => {
            claim.settle(None).await;
            resume_unwind(panic)
        }
        Err(_) => {
            claim.settle(None).await;
            tracing::warn!(limit = ?claim.limit, "request took too long, dropping it");
            Error::new(ErrorCode::Timeout, "The request took too long").into_response()
        }
    }
}

impl Claim {
    /// Keep the answer, or free the key if there is nothing to keep.
    async fn settle(&self, kept: Option<Kept>) {
        let (key, token) = (&self.key, &self.token);
        // Twice, since an answer that is not kept means the work is done again. Repeating is
        // safe: the token makes sure of that.
        for attempt in 1..=2 {
            let result = match kept.clone() {
                Some(kept) => self.store.finish(key, token, kept, self.keep).await,
                None => self.store.release(key, token).await,
            };
            match result {
                Ok(()) => return,
                Err(error) => {
                    tracing::error!(%error, attempt, "could not save the outcome of a request");
                }
            }
        }
    }
}
