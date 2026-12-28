//! An answer for something new.

use http::StatusCode;

use crate::server::routes::{IntoResponse, Response};

/// The answer inside, with the status 201. Unlike `(StatusCode, T)`, its type says the status.
///
/// ```
/// use dayzero::server::routes::Created;
/// use dayzero::{Json, Result};
///
/// async fn create() -> Result<Created<Json<i64>>> {
///     Ok(Created(Json(7)))
/// }
/// ```
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Created<T>(pub T);

impl<T: IntoResponse> IntoResponse for Created<T> {
    fn into_response(self) -> Response {
        (StatusCode::CREATED, self.0).into_response()
    }
}
