//! Making an [`Error`]: the common kinds, and what can be added to one.

use std::collections::HashMap;
use std::fmt;

use serde::Serialize;

use crate::Error;
use crate::error::details::CANNOT_START;
use crate::error::{ErrorCode, ValidationError};

impl Error {
    /// Nothing is there. `what` names it, so `"note"` becomes "note not found".
    pub fn not_found(what: impl fmt::Display) -> Self {
        Self::new(ErrorCode::NotFound, format!("{what} not found"))
    }

    /// Nobody is signed in, or not in a way that counts. Status 401.
    pub fn unauthorized(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::Unauthorized, message)
    }

    /// The caller is known and may not do this. Status 403.
    pub fn forbidden(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::Forbidden, message)
    }

    /// What was sent breaks a rule. `errors` says which field and why. Status 422.
    pub fn validation(message: impl Into<String>, errors: Vec<ValidationError>) -> Self {
        Self::new(ErrorCode::ValidationError, message).with_validation_errors(errors)
    }

    /// The app cannot start. The message is shown to whoever started it, as it is.
    pub fn start(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::Custom(CANNOT_START.into()), message)
    }

    /// Add message parameters (for i18n)
    pub fn with_params(mut self, params: HashMap<String, serde_json::Value>) -> Self {
        self.params.get_or_insert_default().extend(params);
        self
    }

    /// Add a single parameter
    pub fn with_param(mut self, key: impl Into<String>, value: impl Serialize) -> Self {
        let params = self.params.get_or_insert_with(HashMap::new);
        params.insert(
            key.into(),
            serde_json::to_value(value).unwrap_or(serde_json::Value::Null),
        );
        self
    }

    /// Set request correlation ID
    pub fn with_request_id(mut self, request_id: impl Into<String>) -> Self {
        self.request_id = Some(request_id.into());
        self
    }

    /// Override HTTP status code
    ///
    /// By default, the status code is determined from the error code.
    /// Use this method to override it if needed.
    pub fn with_status(mut self, status: u16) -> Self {
        self.status = status;
        self
    }

    /// Add validation errors
    pub fn with_validation_errors(mut self, errors: Vec<ValidationError>) -> Self {
        self.validation_errors = Some(errors);
        self
    }

    /// Add details for developers. They are never part of an answer.
    ///
    /// With a status of 500 or above they are logged, once, when the error is sent or ends a job.
    pub fn with_debug_context(mut self, context: impl Into<String>) -> Self {
        self.debug_context = Some(context.into());
        self.is_logged = false;
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_structured_error_with_params() {
        let error = Error::new(ErrorCode::NotFound, "User {user_id} not found")
            .with_param("user_id", "123")
            .with_param("action", "fetch");

        let params = error.into_details().params.unwrap();
        assert_eq!(params.get("user_id"), Some(&serde_json::json!("123")));
        assert_eq!(params.get("action"), Some(&serde_json::json!("fetch")));
    }

    #[test]
    fn adding_several_values_keeps_earlier_ones() {
        let more = HashMap::from([("later".to_owned(), serde_json::json!(2))]);
        let error = Error::not_found("note")
            .with_param("first", 1)
            .with_params(more);
        let params = error.into_details().params.unwrap();
        assert_eq!(params.get("first"), Some(&serde_json::json!(1)));
        assert_eq!(params.get("later"), Some(&serde_json::json!(2)));
    }

    #[test]
    fn test_structured_error_with_validation() {
        let validation_errors = vec![
            ValidationError::new("email", ErrorCode::InvalidEmail, "Invalid email"),
            ValidationError::new("password", ErrorCode::TooShort, "Too short"),
        ];

        let error = Error::new(ErrorCode::ValidationError, "Validation failed")
            .with_validation_errors(validation_errors.clone());

        assert_eq!(error.validation_errors, Some(validation_errors));
    }

    #[test]
    fn test_structured_error_convenience_methods() {
        let not_found = Error::not_found("note");
        assert_eq!(not_found.code, ErrorCode::NotFound);

        let unauthorized = Error::unauthorized("Unauthorized");
        assert_eq!(unauthorized.code, ErrorCode::Unauthorized);

        let forbidden = Error::forbidden("Forbidden");
        assert_eq!(forbidden.code, ErrorCode::Forbidden);
    }
}
