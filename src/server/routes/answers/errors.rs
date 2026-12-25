//! Errors as answers.

use http::StatusCode;

use crate::context::RequestId;
use crate::error::ErrorResponse;
use crate::server::routes::{IntoResponse, Response, response};

/// The error as JSON, with the id of the request it belongs to. What it holds for developers goes
/// to the log.
impl IntoResponse for crate::Error {
    fn into_response(mut self) -> Response {
        if self.request_id.is_none() {
            self.request_id = RequestId::current().map(|RequestId(id)| id);
        }
        let status = status(self.status);
        self.status = status.as_u16();
        self.log_context();
        (status, response::json(&ErrorResponse::from(self))).into_response()
    }
}

impl IntoResponse for ErrorResponse {
    fn into_response(self) -> Response {
        self.error.into_response()
    }
}

/// An impossible status is a mistake in the code.
fn status(status: u16) -> StatusCode {
    StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR)
}
