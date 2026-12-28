//! What a handler can return beside JSON and text, one file per kind.

mod created;
mod download;
mod errors;
mod headers;
mod live_events;
mod redirect;

pub use created::Created;
pub use download::Download;
pub(super) use live_events::end_at_stop;
pub use live_events::{Event, Sse};
pub use redirect::Redirect;

use crate::Error;
use crate::error::ErrorCode;
use crate::server::routes::{IntoResponse, Response};

/// Marks the answer that [`unusable`] gives.
#[derive(Clone)]
struct Unusable;

/// The answer when the handler's own answer cannot be sent, which is a mistake in the code.
pub(super) fn unusable(error: impl std::fmt::Display) -> Response {
    tracing::error!(%error, "the answer of a handler cannot be sent");
    let mut response =
        Error::new(ErrorCode::InternalServerError, "Something went wrong").into_response();
    response.extensions_mut().insert(Unusable);
    response
}

/// Whether the handler's answer was replaced by a 500. The status and the headers that the
/// handler puts in front of it must then not hide that.
pub(super) fn is_unusable(response: &Response) -> bool {
    response.extensions().get::<Unusable>().is_some()
}
