//! What is wrong with one field of a request.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;

use crate::error::ErrorCode;

/// Field-level validation error
///
/// Represents a validation error for a specific field in a request.
/// Supports nested fields (`address.street`) and array indices (`items[0].name`).
///
/// # Examples
///
/// ```
/// use dayzero::error::{ErrorCode, ValidationError};
///
/// let error = ValidationError::new("email", ErrorCode::InvalidEmail, "Invalid email address")
///     .with_rejected_value("not-an-email");
///
/// assert_eq!(error.field, "email");
/// assert_eq!(error.code, ErrorCode::InvalidEmail);
/// ```
///
/// ## Nested Fields
///
/// ```
/// use dayzero::error::{ErrorCode, ValidationError};
///
/// let error = ValidationError::new(
///     "address.street",
///     ErrorCode::TooShort,
///     "Street name is too short"
/// ).with_param("min_length", 2);
/// ```
///
/// ## Array Fields
///
/// ```
/// use dayzero::error::{ErrorCode, ValidationError};
///
/// let error = ValidationError::new(
///     "items[0].quantity",
///     ErrorCode::OutOfRange,
///     "Quantity must be positive"
/// ).with_param("min", 1);
/// ```
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[cfg_attr(
    feature = "openapi",
    derive(schemars::JsonSchema),
    schemars(description = "A field that breaks a rule")
)]
pub struct ValidationError {
    /// Field name that failed validation
    ///
    /// Supports nested fields (`address.street`) and array indices (`items[0].name`).
    pub field: String,

    /// Error code for this validation failure
    #[cfg_attr(feature = "openapi", schemars(with = "String"))]
    pub code: ErrorCode,

    /// Human-readable error message
    ///
    /// May contain parameter placeholders like {min_length} for i18n
    pub message: String,

    /// The rejected value that failed validation (optional)
    ///
    /// This field is optional and can be omitted in production to avoid
    /// exposing sensitive data.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rejected_value: Option<serde_json::Value>,

    /// Parameters for message interpolation
    ///
    /// Used for i18n and to provide context about validation constraints.
    /// For example: `{"min_length": 8, "max_length": 100}`
    #[serde(skip_serializing_if = "Option::is_none")]
    pub params: Option<HashMap<String, serde_json::Value>>,
}

impl ValidationError {
    /// Create a new validation error
    pub fn new(
        field: impl Into<String>,
        code: impl Into<ErrorCode>,
        message: impl Into<String>,
    ) -> Self {
        Self {
            field: field.into(),
            code: code.into(),
            message: message.into(),
            rejected_value: None,
            params: None,
        }
    }

    /// Add the rejected value to the error
    ///
    /// **Warning**: Be careful not to include sensitive data in rejected values.
    pub fn with_rejected_value(mut self, value: impl Serialize) -> Self {
        self.rejected_value = Some(serde_json::to_value(value).unwrap_or(serde_json::Value::Null));
        self
    }

    /// Add a parameter for message interpolation
    pub fn with_param(mut self, key: impl Into<String>, value: impl Serialize) -> Self {
        let params = self.params.get_or_insert_with(HashMap::new);
        params.insert(
            key.into(),
            serde_json::to_value(value).unwrap_or(serde_json::Value::Null),
        );
        self
    }

    /// Add multiple parameters at once
    pub fn with_params(mut self, params: HashMap<String, serde_json::Value>) -> Self {
        self.params.get_or_insert_default().extend(params);
        self
    }

    /// Helper to create an invalid email error
    pub fn invalid_email(field: impl Into<String>, value: impl Serialize) -> Self {
        Self::new(field, ErrorCode::InvalidEmail, "Invalid email address")
            .with_rejected_value(value)
    }

    /// Helper to create a required field error
    pub fn required_field(field: impl Into<String>) -> Self {
        Self::new(
            field,
            ErrorCode::RequiredFieldMissing,
            "This field is required",
        )
    }

    /// Helper to create a "too short" error
    pub fn too_short(field: impl Into<String>, min_length: usize, actual_length: usize) -> Self {
        Self::new(
            field,
            ErrorCode::TooShort,
            "Value is too short (minimum length: {min_length})",
        )
        .with_param("min_length", min_length)
        .with_param("actual_length", actual_length)
    }

    /// Helper to create a "too long" error
    pub fn too_long(field: impl Into<String>, max_length: usize, actual_length: usize) -> Self {
        Self::new(
            field,
            ErrorCode::TooLong,
            "Value is too long (maximum length: {max_length})",
        )
        .with_param("max_length", max_length)
        .with_param("actual_length", actual_length)
    }

    /// Helper to create an "out of range" error
    pub fn out_of_range<T: Serialize>(field: impl Into<String>, min: T, max: T, actual: T) -> Self {
        Self::new(
            field,
            ErrorCode::OutOfRange,
            "Value is out of range (min: {min}, max: {max})",
        )
        .with_param("min", min)
        .with_param("max", max)
        .with_param("actual", actual)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_validation_error_creation() {
        let error = ValidationError::new("email", ErrorCode::InvalidEmail, "Invalid email");

        assert_eq!(error.field, "email");
        assert_eq!(error.code, ErrorCode::InvalidEmail);
        assert_eq!(error.message, "Invalid email");
        assert!(error.rejected_value.is_none());
        assert!(error.params.is_none());
    }

    #[test]
    fn test_validation_error_with_rejected_value() {
        let error = ValidationError::new("email", ErrorCode::InvalidEmail, "Invalid email")
            .with_rejected_value("not-an-email");

        assert_eq!(
            error.rejected_value,
            Some(serde_json::json!("not-an-email"))
        );
    }

    #[test]
    fn test_validation_error_with_params() {
        let error = ValidationError::new("password", ErrorCode::TooShort, "Too short")
            .with_param("min_length", 8)
            .with_param("actual_length", 5);

        let params = error.params.unwrap();
        assert_eq!(params.get("min_length"), Some(&serde_json::json!(8)));
        assert_eq!(params.get("actual_length"), Some(&serde_json::json!(5)));
    }

    #[test]
    fn adding_several_values_keeps_earlier_ones() {
        let more = HashMap::from([("later".to_owned(), serde_json::json!(2))]);
        let error = ValidationError::new("title", ErrorCode::TooLong, "Too long");
        let error = error.with_param("first", 1).with_params(more);
        let params = error.params.unwrap();
        assert_eq!(params.get("first"), Some(&serde_json::json!(1)));
        assert_eq!(params.get("later"), Some(&serde_json::json!(2)));
    }

    #[test]
    fn test_validation_error_helpers() {
        let email_error = ValidationError::invalid_email("email", "bad");
        assert_eq!(email_error.code, ErrorCode::InvalidEmail);

        let required_error = ValidationError::required_field("username");
        assert_eq!(required_error.code, ErrorCode::RequiredFieldMissing);

        let short_error = ValidationError::too_short("password", 8, 5);
        assert_eq!(short_error.code, ErrorCode::TooShort);

        let long_error = ValidationError::too_long("bio", 500, 600);
        assert_eq!(long_error.code, ErrorCode::TooLong);

        let range_error = ValidationError::out_of_range("age", 18, 120, 150);
        assert_eq!(range_error.code, ErrorCode::OutOfRange);
    }

    #[test]
    fn test_validation_error_serialization() {
        let error = ValidationError::new("email", ErrorCode::InvalidEmail, "Invalid email")
            .with_rejected_value("bad-email")
            .with_param("format", "RFC 5322");

        let json = serde_json::to_value(&error).unwrap();

        assert_eq!(json["field"], "email");
        assert_eq!(json["code"], "INVALID_EMAIL");
        assert_eq!(json["message"], "Invalid email");
        assert_eq!(json["rejected_value"], "bad-email");
        assert!(json["params"].is_object());
    }
}
