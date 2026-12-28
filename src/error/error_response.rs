//! The JSON around an error.

use serde::{Deserialize, Serialize};

use crate::Error;

/// Top-level error response wrapper
///
/// This is the root JSON object returned in error responses.
/// It wraps the [`Error`] in an `error` field for consistent API responses.
///
/// # JSON Format
///
/// ```json
/// {
///   "error": {
///     "code": "NOT_FOUND",
///     "type": "not_found",
///     "message": "Resource not found",
///     "status": 404,
///     "timestamp": "2025-01-11T10:30:00Z"
///   }
/// }
/// ```
///
/// # Examples
///
/// ```
/// use dayzero::Error;
/// use dayzero::error::{ErrorCode, ErrorResponse};
///
/// let error = Error::new(ErrorCode::NotFound, "Resource not found");
/// let response = ErrorResponse::new(error);
///
/// let json = serde_json::to_string_pretty(&response).unwrap();
/// ```
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(
    feature = "openapi",
    derive(schemars::JsonSchema),
    schemars(description = "The answer when a request fails")
)]
pub struct ErrorResponse {
    /// The structured error details
    pub error: Error,
}

impl ErrorResponse {
    /// Create a new error response from a structured error
    pub fn new(error: Error) -> Self {
        Self { error }
    }
}

impl From<Error> for ErrorResponse {
    fn from(error: Error) -> Self {
        Self::new(error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_error_is_wrapped_in_a_field_of_that_name() {
        let error = Error::not_found("note").with_request_id("req_123");
        let json = serde_json::to_value(ErrorResponse::from(error)).unwrap();
        assert_eq!(json["error"]["code"], "NOT_FOUND");
        assert_eq!(json["error"]["status"], 404);
        assert_eq!(json["error"]["message"], "note not found");
        assert_eq!(json["error"]["request_id"], "req_123");
    }
}
