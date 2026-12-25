//! Conversion from `validator::ValidationErrors`.
//!
//! ```
//! use dayzero::error::ErrorCode;
//! use validator::Validate;
//!
//! #[derive(Validate)]
//! struct CreateUser {
//!     #[validate(email)]
//!     email: String,
//! }
//!
//! fn create_user(input: &CreateUser) -> dayzero::Result<()> {
//!     input.validate()?;
//!     Ok(())
//! }
//!
//! let error = create_user(&CreateUser { email: "nope".into() }).unwrap_err();
//! assert_eq!(error.validation_errors.as_ref().unwrap()[0].code, ErrorCode::InvalidEmail);
//! ```

use std::borrow::Cow;
use std::collections::HashMap;

use validator::{ValidationErrors, ValidationErrorsKind};

use crate::error::{Error, ErrorCode, ValidationError};

impl From<ValidationErrors> for Error {
    /// Lists every failed field, including those in nested structs
    /// (`address.street`) and lists (`items[0].name`), sorted by path.
    ///
    /// Rejected values are left out, since they may be passwords.
    fn from(errors: ValidationErrors) -> Self {
        let mut found = Vec::new();
        collect(&errors, "", &mut found);
        found.sort_by(|a, b| a.field.cmp(&b.field));
        Error::validation("Request validation failed", found)
    }
}

fn collect(errors: &ValidationErrors, prefix: &str, found: &mut Vec<ValidationError>) {
    for (field, kind) in errors.errors() {
        let path = if prefix.is_empty() {
            field.to_string()
        } else {
            format!("{prefix}.{field}")
        };
        match kind {
            ValidationErrorsKind::Field(errors) => {
                found.extend(errors.iter().map(|error| convert(&path, error)));
            }
            ValidationErrorsKind::Struct(nested) => collect(nested, &path, found),
            ValidationErrorsKind::List(items) => {
                for (index, nested) in items {
                    collect(nested, &format!("{path}[{index}]"), found);
                }
            }
        }
    }
}

fn convert(path: &str, error: &validator::ValidationError) -> ValidationError {
    let code = map_validator_code(error.code.as_ref(), &error.params);
    let message = match &error.message {
        Some(message) => message.to_string(),
        None => default_message_for_code(&code, path),
    };
    let mut converted = ValidationError::new(path, code, message);
    for (key, value) in &error.params {
        // These hold what the caller sent, which may be a password.
        let is_input = key == "value" || (key == "other" && error.code == "must_match");
        if is_input {
            continue;
        }
        converted = converted.with_param(key.to_string(), value);
    }
    converted
}

/// Map validator error codes to our ErrorCode enum
fn map_validator_code(
    code: &str,
    params: &HashMap<Cow<'static, str>, serde_json::Value>,
) -> ErrorCode {
    match code {
        "email" => ErrorCode::InvalidEmail,
        "url" => ErrorCode::InvalidUrl,
        "length" => length_error_code(params),
        "range" => ErrorCode::OutOfRange,
        "required" => ErrorCode::RequiredFieldMissing,
        "phone" => ErrorCode::InvalidPhoneNumber,
        "credit_card" => ErrorCode::InvalidFormat,
        "regex" => ErrorCode::InvalidFormat,
        "contains" => ErrorCode::InvalidFormat,
        "must_match" => ErrorCode::InvalidFormat,
        "custom" => ErrorCode::ValidationError,
        _ => ErrorCode::ValidationError,
    }
}

/// Length of the offending value a validator error carries in its params —
/// chars for strings, element count for arrays, entry count for maps.
fn value_len(v: &serde_json::Value) -> Option<u64> {
    v.as_str()
        .map(|s| s.chars().count() as u64)
        .or_else(|| v.as_array().map(|a| a.len() as u64))
        .or_else(|| v.as_object().map(|o| o.len() as u64))
}

/// Disambiguate the validator crate's single "length" code into TooShort/TooLong
/// using the constraint params it attaches (`min`, `max`, `equal`, and the
/// offending `value`).
fn length_error_code(params: &HashMap<Cow<'static, str>, serde_json::Value>) -> ErrorCode {
    let actual_len = params.get("value").and_then(value_len);

    match (params.get("min"), params.get("max")) {
        (Some(_), None) => ErrorCode::TooShort,
        (None, Some(_)) => ErrorCode::TooLong,
        (Some(_), Some(max)) => match (actual_len, max.as_u64()) {
            (Some(len), Some(max)) if len > max => ErrorCode::TooLong,
            _ => ErrorCode::TooShort,
        },
        // `length(equal = N)`: params carry neither min nor max.
        (None, None) => match (actual_len, params.get("equal").and_then(|v| v.as_u64())) {
            (Some(len), Some(equal)) if len > equal => ErrorCode::TooLong,
            _ => ErrorCode::TooShort,
        },
    }
}

/// Generate default error messages for error codes
fn default_message_for_code(code: &ErrorCode, field: &str) -> String {
    match code {
        ErrorCode::InvalidEmail => format!("'{field}' must be a valid email address"),
        ErrorCode::InvalidUrl => format!("'{field}' must be a valid URL"),
        ErrorCode::TooShort => format!("'{field}' is too short"),
        ErrorCode::TooLong => format!("'{field}' is too long"),
        ErrorCode::OutOfRange => format!("'{field}' is out of range"),
        ErrorCode::RequiredFieldMissing => format!("'{field}' is required"),
        ErrorCode::InvalidPhoneNumber => format!("'{field}' must be a valid phone number"),
        ErrorCode::InvalidFormat => format!("'{field}' has an invalid format"),
        ErrorCode::DuplicateValue => format!("'{field}' must be unique"),
        _ => format!("Validation failed for field '{field}'"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use validator::ValidationError as ValidatorError;

    #[test]
    fn test_map_validator_codes() {
        let no_params = HashMap::new();
        assert_eq!(
            map_validator_code("email", &no_params),
            ErrorCode::InvalidEmail
        );
        assert_eq!(map_validator_code("url", &no_params), ErrorCode::InvalidUrl);
        assert_eq!(
            map_validator_code("length", &no_params),
            ErrorCode::TooShort
        );
        assert_eq!(
            map_validator_code("range", &no_params),
            ErrorCode::OutOfRange
        );
        assert_eq!(
            map_validator_code("required", &no_params),
            ErrorCode::RequiredFieldMissing
        );
    }

    #[test]
    fn test_length_code_disambiguation() {
        let mut min_only: HashMap<Cow<'static, str>, serde_json::Value> = HashMap::new();
        min_only.insert(Cow::from("min"), serde_json::json!(8));
        assert_eq!(map_validator_code("length", &min_only), ErrorCode::TooShort);

        let mut max_only: HashMap<Cow<'static, str>, serde_json::Value> = HashMap::new();
        max_only.insert(Cow::from("max"), serde_json::json!(64));
        assert_eq!(map_validator_code("length", &max_only), ErrorCode::TooLong);

        // Both bounds set: the offending value's length decides
        let mut both: HashMap<Cow<'static, str>, serde_json::Value> = HashMap::new();
        both.insert(Cow::from("min"), serde_json::json!(2));
        both.insert(Cow::from("max"), serde_json::json!(4));
        both.insert(Cow::from("value"), serde_json::json!("toolongvalue"));
        assert_eq!(map_validator_code("length", &both), ErrorCode::TooLong);

        both.insert(Cow::from("value"), serde_json::json!("x"));
        assert_eq!(map_validator_code("length", &both), ErrorCode::TooShort);

        // length(equal = N): neither min nor max in params
        let mut equal: HashMap<Cow<'static, str>, serde_json::Value> = HashMap::new();
        equal.insert(Cow::from("equal"), serde_json::json!(4));
        equal.insert(Cow::from("value"), serde_json::json!("toolong"));
        assert_eq!(map_validator_code("length", &equal), ErrorCode::TooLong);
        equal.insert(Cow::from("value"), serde_json::json!("ab"));
        assert_eq!(map_validator_code("length", &equal), ErrorCode::TooShort);

        // collection values: arrays and maps measured by element count
        let mut arr: HashMap<Cow<'static, str>, serde_json::Value> = HashMap::new();
        arr.insert(Cow::from("min"), serde_json::json!(1));
        arr.insert(Cow::from("max"), serde_json::json!(2));
        arr.insert(Cow::from("value"), serde_json::json!([1, 2, 3]));
        assert_eq!(map_validator_code("length", &arr), ErrorCode::TooLong);
        arr.insert(Cow::from("value"), serde_json::json!({"a":1, "b":2, "c":3}));
        assert_eq!(map_validator_code("length", &arr), ErrorCode::TooLong);
    }

    #[test]
    fn test_default_messages() {
        assert_eq!(
            default_message_for_code(&ErrorCode::InvalidEmail, "email"),
            "'email' must be a valid email address"
        );
        assert_eq!(
            default_message_for_code(&ErrorCode::TooShort, "password"),
            "'password' is too short"
        );
    }

    #[test]
    fn test_validator_errors_conversion() {
        // Create validation errors manually
        let mut errors = ValidationErrors::new();

        // Add email validation error
        errors.add(
            "email",
            ValidatorError {
                code: Cow::from("email"),
                message: None,
                params: HashMap::new(),
            },
        );

        // Add password validation error
        let mut password_params: HashMap<Cow<'static, str>, serde_json::Value> = HashMap::new();
        password_params.insert(Cow::from("min"), serde_json::json!(8));
        errors.add(
            "password",
            ValidatorError {
                code: Cow::from("length"),
                message: None,
                params: password_params,
            },
        );

        let structured_error: Error = errors.into();

        assert_eq!(structured_error.code, ErrorCode::ValidationError);
        assert!(structured_error.validation_errors.is_some());

        let validation_errors = structured_error.into_details().validation_errors.unwrap();
        assert_eq!(validation_errors.len(), 2);
    }

    #[test]
    fn test_validation_with_custom_message() {
        let mut errors = ValidationErrors::new();
        let params: HashMap<Cow<'static, str>, serde_json::Value> = HashMap::new();

        errors.add(
            "email",
            ValidatorError {
                code: Cow::from("email"),
                message: Some(Cow::from("Please provide a valid email")),
                params,
            },
        );

        let structured_error: Error = errors.into();
        let validation_errors = structured_error.into_details().validation_errors.unwrap();

        assert_eq!(validation_errors[0].message, "Please provide a valid email");
    }

    #[test]
    fn nested_and_list_errors_keep_their_full_path() {
        use validator::Validate;

        #[derive(Validate)]
        struct Item {
            #[validate(length(min = 1))]
            name: String,
        }
        #[derive(Validate)]
        struct Address {
            #[validate(length(max = 3))]
            street: String,
        }
        #[derive(Validate)]
        struct Order {
            #[validate(email)]
            email: String,
            #[validate(nested)]
            address: Address,
            #[validate(nested)]
            items: Vec<Item>,
        }

        let order = Order {
            email: "nope".into(),
            address: Address {
                street: "too long".into(),
            },
            items: vec![
                Item { name: "ok".into() },
                Item {
                    name: String::new(),
                },
            ],
        };
        let error = Error::from(order.validate().unwrap_err());

        let found: Vec<_> = error
            .into_details()
            .validation_errors
            .unwrap()
            .into_iter()
            .map(|e| (e.field, e.code, e.message))
            .collect();
        assert_eq!(
            found,
            [
                (
                    "address.street".into(),
                    ErrorCode::TooLong,
                    "'address.street' is too long".to_string()
                ),
                (
                    "email".into(),
                    ErrorCode::InvalidEmail,
                    "'email' must be a valid email address".to_string()
                ),
                (
                    "items[1].name".into(),
                    ErrorCode::TooShort,
                    "'items[1].name' is too short".to_string()
                ),
            ]
        );
    }
}
