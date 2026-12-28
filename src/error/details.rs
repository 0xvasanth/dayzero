//! The one error type of handlers, jobs and clients.

use std::collections::HashMap;
use std::fmt;
use std::ops::{Deref, DerefMut};

use jiff::Timestamp;
use serde::{Deserialize, Serialize};

use crate::error::{ErrorCode, ErrorType, ValidationError};

/// The code of an app that could not start. Its message is for the operator, not for a caller.
pub(super) const CANNOT_START: &str = "CANNOT_START";

/// Why a handler, a job or a client failed, and what a caller may know about it.
///
/// It is sent as JSON, see [`ErrorResponse`](crate::error::ErrorResponse). The errors of
/// every client convert into it, so `?` works in a handler.
///
/// ```
/// use dayzero::{Error, error::ErrorCode};
///
/// let error = Error::not_found("note");
/// assert_eq!(error.message, "note not found");
/// assert_eq!(error.status, 404);
///
/// // The caller can translate a message with parameters.
/// let error = Error::new(ErrorCode::NotFound, "User {user_id} not found")
///     .with_param("user_id", 12);
/// assert_eq!(error.code, ErrorCode::NotFound);
/// ```
///
/// It is a pointer to its [`ErrorDetails`], so that results stay small.
#[derive(Clone, Serialize, Deserialize)]
#[serde(transparent)]
#[cfg_attr(feature = "openapi", derive(schemars::JsonSchema), schemars(inline))]
pub struct Error(Box<ErrorDetails>);

/// The parts of an [`Error`], in the form that is sent.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(
    feature = "openapi",
    derive(schemars::JsonSchema),
    schemars(rename = "Error", description = "Why a request failed")
)]
pub struct ErrorDetails {
    /// Machine-readable error code
    #[cfg_attr(feature = "openapi", schemars(with = "String"))]
    pub code: ErrorCode,

    /// Error type category
    #[serde(rename = "type")]
    pub error_type: ErrorType,

    /// Human-readable error message
    ///
    /// May contain placeholders such as `{param_name}`. They are sent as they are, and the caller
    /// fills them in from `params`.
    pub message: String,

    /// Parameters for message interpolation (for i18n)
    ///
    /// These parameters can be used to substitute values in the message template,
    /// enabling client-side or server-side translation.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub params: Option<HashMap<String, serde_json::Value>>,

    /// HTTP status code
    #[cfg_attr(feature = "openapi", schemars(range(min = 100, max = 999)))]
    pub status: u16,

    /// Request correlation ID
    ///
    /// Used to trace errors across distributed systems
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,

    /// Error timestamp
    #[cfg_attr(feature = "openapi", schemars(with = "String", extend("format" = "date-time")))]
    pub timestamp: Timestamp,

    /// Field-level validation errors
    ///
    /// Present only for validation errors (ErrorCode::ValidationError)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub validation_errors: Option<Vec<ValidationError>>,

    /// Details for developers, such as the cause. It is never part of an answer.
    #[serde(default, skip_serializing)]
    pub debug_context: Option<String>,

    /// Whether the log has `debug_context` already.
    #[serde(skip)]
    pub(super) is_logged: bool,
}

impl Error {
    /// An error with this code. A whole sentence is a good message, since the caller reads it.
    ///
    /// The code brings its status. For a code of the app's own, which is any other text, set
    /// the status too, since it is 500 otherwise:
    ///
    /// ```
    /// use dayzero::Error;
    ///
    /// let error = Error::new("PAYMENT_DECLINED", "The bank declined the card").with_status(402);
    /// assert_eq!(error.code.as_ref(), "PAYMENT_DECLINED");
    /// ```
    pub fn new(code: impl Into<ErrorCode>, message: impl Into<String>) -> Self {
        let code = code.into();
        let status = code.default_status_code();
        let error_type = code.error_type_category();

        Self(Box::new(ErrorDetails {
            code,
            error_type,
            message: message.into(),
            params: None,
            status,
            request_id: None,
            timestamp: Timestamp::now(),
            validation_errors: None,
            debug_context: None,
            is_logged: false,
        }))
    }

    /// Check if this is a client error (4xx status code)
    pub fn is_client_error(&self) -> bool {
        (400..500).contains(&self.status)
    }

    /// Check if this is a server error (5xx status code)
    pub fn is_server_error(&self) -> bool {
        self.status >= 500
    }

    /// The parts on their own.
    pub fn into_details(self) -> ErrorDetails {
        *self.0
    }
}

impl Deref for Error {
    type Target = ErrorDetails;

    fn deref(&self) -> &ErrorDetails {
        &self.0
    }
}

impl DerefMut for Error {
    fn deref_mut(&mut self) -> &mut ErrorDetails {
        &mut self.0
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.code {
            ErrorCode::Custom(code) if code == CANNOT_START => f.write_str(&self.message),
            code => write!(f, "[{}] {code}: {}", self.status, self.message),
        }
    }
}

/// The same text as `Display`, because this is what Rust prints when `main` returns an error.
impl fmt::Debug for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

impl std::error::Error for Error {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_structured_error_creation() {
        let error = Error::new(ErrorCode::NotFound, "Resource not found");

        assert_eq!(error.code, ErrorCode::NotFound);
        assert_eq!(error.error_type, ErrorType::NotFound);
        assert_eq!(error.message, "Resource not found");
        assert_eq!(error.status, 404);
        assert!(error.params.is_none());
        assert!(error.request_id.is_none());
        assert!(error.validation_errors.is_none());
    }

    #[test]
    fn test_structured_error_serialization() {
        let error = Error::new(ErrorCode::NotFound, "Not found")
            .with_param("id", "123")
            .with_request_id("req_abc");

        let json = serde_json::to_value(&error).unwrap();

        assert_eq!(json["code"], "NOT_FOUND");
        assert_eq!(json["type"], "not_found");
        assert_eq!(json["message"], "Not found");
        assert_eq!(json["status"], 404);
        assert_eq!(json["request_id"], "req_abc");
        assert!(json["params"].is_object());
    }

    #[test]
    fn test_structured_error_display() {
        let error = Error::not_found("User");
        let display = format!("{error}");
        assert!(display.contains("404"));
        assert!(display.contains("NOT_FOUND"));
        assert!(display.contains("User not found"));
    }

    #[test]
    fn test_client_server_error_detection() {
        let client_error = Error::not_found("note");
        assert!(client_error.is_client_error());
        assert!(!client_error.is_server_error());

        let server_error = Error::internal("Error");
        assert!(!server_error.is_client_error());
        assert!(server_error.is_server_error());
    }
}
