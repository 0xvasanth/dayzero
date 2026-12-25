//! A panic becomes an answer.

use crate::Error;
use crate::error::ErrorCode;
use crate::runtime::panic;
use crate::server::middleware::Layer;
use crate::server::routes::IntoResponse;

/// Turn a panic while handling a request into a 500.
///
/// The message of the panic is logged and never sent. A panic while an answer is being streamed
/// is not covered: the status is already out, so the connection is closed.
pub(crate) fn panics() -> Layer {
    Layer::from_fn("panics", |request, next| async move {
        // Inside of `async`, so that a layer that panics before its first `.await` counts too.
        match panic::catch(async move { next.run(request).await }).await {
            Ok(response) => response,
            Err(message) => {
                tracing::error!(panic = message, "request handler panicked");
                Error::new(ErrorCode::InternalServerError, "Internal server error").into_response()
            }
        }
    })
}
