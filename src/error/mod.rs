//! What a caller is told when something fails.
//!
//! An [`Error`] carries a machine-readable code, a message, an HTTP status and
//! optional details. It is sent as `{"error": {...}}`, see [`ErrorResponse`].
//!
//! ```
//! use dayzero::{Error, Result, error::ErrorCode};
//!
//! fn find_user(id: u64) -> Result<String> {
//!     Err(Error::new(ErrorCode::NotFound, "User {user_id} not found").with_param("user_id", id))
//! }
//!
//! let error = find_user(7).unwrap_err();
//! assert_eq!(error.code, ErrorCode::NotFound);
//! assert_eq!(error.status, 404);
//! ```
//!
//! | To say | Write |
//! | --- | --- |
//! | It is not there | `Error::not_found("note")` |
//! | Sign in first | `Error::unauthorized("Your session has ended")` |
//! | You may not do this | `Error::forbidden("Only the owner can delete a note")` |
//! | This field is wrong | `Error::validation("...", vec![...])` |
//! | A code of the app's own | `Error::new("PAYMENT_DECLINED", "...").with_status(402)` |
//! | Something broke, and the caller learns nothing | `Error::internal(cause)` |
//! | A service behind the app failed | `Error::from_service("billing", &cause, temporary)` |
//!
//! # The codes that the crate sends
//!
//! The code says the same as the status. An app that uses a code of [`ErrorCode`] gets its status
//! with it. A request that cannot be read is a 400. One that can be read but has a wrong value is a
//! 422.
//!
//! | Status | Code | When |
//! | --- | --- | --- |
//! | 400 | `INVALID_FORMAT` | The request cannot be read: the JSON or the form is broken, a text is not UTF-8, or the body breaks off. Also: the `Idempotency-Key` is missing or wrong, a file of the form comes before a field that is needed first, or the request does not open a WebSocket |
//! | 401 | `UNAUTHORIZED`, `TOKEN_EXPIRED`, `TOKEN_INVALID` | Nobody is signed in |
//! | 403 | `FORBIDDEN` | The caller may not do this |
//! | 404 | `NOT_FOUND` | There is no such address or row |
//! | 405 | `METHOD_NOT_ALLOWED` | The address takes other methods, see the header `Allow` |
//! | 409 | `ALREADY_EXISTS` | There is such a row already |
//! | 409 | `RESOURCE_CONFLICT` | Somebody else changed the row at the same time |
//! | 409 | `REQUEST_IN_PROGRESS`, `RESPONSE_NOT_KEPT` | A repeated `Idempotency-Key` that has no answer to repeat |
//! | 413 | `PAYLOAD_TOO_LARGE` | The body is over its limit |
//! | 415 | `UNSUPPORTED_MEDIA_TYPE` | The body has another `Content-Type` than the route takes |
//! | 422 | `VALIDATION_ERROR` | A value is wrong or missing. If it breaks a rule of the app, `validation_errors` lists every one |
//! | 422 | `REQUIRED_FIELD_MISSING`, `TOO_LONG` | A form with files lacks a field, or a password is too long |
//! | 422 | `BUSINESS_RULE_VIOLATION` | The database refused the values |
//! | 422 | `IDEMPOTENCY_KEY_REUSED` | The key belongs to a different request |
//! | 429 | `RATE_LIMITED` | Too many requests, see the header `Retry-After` |
//! | 500 | `INTERNAL_SERVER_ERROR` | Something broke, and the log says what |
//! | 501 | `NOT_IMPLEMENTED` | The web server cannot open WebSockets |
//! | 503 | `SERVICE_UNAVAILABLE` | A service behind the app does not answer, or the app is full or stopping |
//! | 504 | `TIMEOUT` | The handler took longer than its time limit |
//!
//! `QUOTA_EXCEEDED` is a 429 too, for a quota of the app's own that is used up. Unlike after
//! `RATE_LIMITED`, waiting for a moment does not help.
//!
//! With the feature `validator`, `validator::ValidationErrors` converts into an error that
//! lists every failed field.

mod build;
mod cause;
mod code_text;
mod details;
mod error_code;
mod error_response;
mod error_type;
mod json;
mod validation_error;
#[cfg(feature = "validator")]
mod validator_support;

pub(crate) use cause::log_context_of;
#[cfg(any(feature = "aws", feature = "http"))]
pub(crate) use cause::with_sources;
pub use details::{Error, ErrorDetails};
pub use error_code::ErrorCode;
pub use error_response::ErrorResponse;
pub use error_type::ErrorType;
#[cfg(feature = "json")]
pub(crate) use json::is_json;
pub(crate) use json::{describe_json, unusable_json};
pub use validation_error::ValidationError;

/// The result of a handler, a job or a call to a client.
pub type Result<T, E = Error> = std::result::Result<T, E>;
