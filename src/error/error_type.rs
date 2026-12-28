//! The broad groups of errors, and which code belongs to which.

use serde::{Deserialize, Serialize};

use crate::error::ErrorCode;

/// High-level categorization of error types
///
/// Error types provide a way to categorize errors into broad groups,
/// making it easier for clients to handle similar errors in a consistent way.
///
/// # Examples
///
/// ```
/// use dayzero::error::ErrorType;
///
/// let error_type = ErrorType::NotFound;
/// assert_eq!(serde_json::to_string(&error_type).unwrap(), r#""not_found""#);
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
#[cfg_attr(
    feature = "openapi",
    derive(schemars::JsonSchema),
    schemars(description = "The kind of an error")
)]
pub enum ErrorType {
    /// Authentication-related errors (401)
    ///
    /// Indicates that the request lacks valid authentication credentials.
    /// Examples: invalid credentials, expired token, missing token
    Authentication,

    /// Authorization-related errors (403)
    ///
    /// Indicates that the authenticated user lacks permission for the requested resource.
    /// Examples: forbidden access, insufficient permissions
    Authorization,

    /// Resource not found errors (404)
    ///
    /// Indicates that the requested resource does not exist.
    /// Examples: user not found, file not found
    NotFound,

    /// Resource conflict errors (409, 423)
    ///
    /// Indicates a conflict with the current state of the resource.
    /// Examples: duplicate entry, resource locked, concurrent modification
    Conflict,

    /// Validation errors (400, 413, 415, 422)
    ///
    /// Indicates that the request contains invalid or malformed data.
    /// Examples: invalid email, missing required field, value out of range, body too large
    Validation,

    /// Business logic errors (422, 429)
    ///
    /// Indicates that the request is well-formed but cannot be processed due to business rules.
    /// Examples: insufficient credit, operation not allowed, quota exceeded, too many requests
    BusinessLogic,

    /// Server-side errors (5xx)
    ///
    /// Indicates an error on the server side.
    /// Examples: internal server error, database error, service unavailable
    Server,

    /// Custom or unclassified errors
    ///
    /// For domain-specific error types that don't fit into standard categories.
    Custom,
}

impl ErrorType {
    /// Get a human-readable description of this error type
    pub fn description(&self) -> &'static str {
        match self {
            Self::Authentication => "Authentication error",
            Self::Authorization => "Authorization error",
            Self::NotFound => "Resource not found",
            Self::Conflict => "Resource conflict",
            Self::Validation => "Validation error",
            Self::BusinessLogic => "Business logic error",
            Self::Server => "Server error",
            Self::Custom => "Custom error",
        }
    }
}

impl ErrorCode {
    /// Get the error type category for this error code
    pub fn error_type_category(&self) -> ErrorType {
        use ErrorCode::*;

        match self {
            InvalidCredentials | TokenExpired | TokenInvalid | Unauthorized | MissingToken
            | MissingClaims => ErrorType::Authentication,

            Forbidden | InsufficientPermissions => ErrorType::Authorization,

            NotFound | ResourceDeleted => ErrorType::NotFound,

            AlreadyExists | ResourceConflict | ResourceLocked | DuplicateValue => {
                ErrorType::Conflict
            }

            ValidationError | InvalidEmail | InvalidFormat | TooShort | TooLong | OutOfRange
            | RequiredFieldMissing | InvalidUuid | InvalidDateTime | InvalidUrl
            | InvalidPhoneNumber | PayloadTooLarge | UnsupportedMediaType => ErrorType::Validation,

            InsufficientCredit
            | OperationNotAllowed
            | RateLimited
            | QuotaExceeded
            | BusinessRuleViolation
            | InvalidState
            | OperationExpired => ErrorType::BusinessLogic,

            InternalServerError | DatabaseError | ExternalServiceError | ConfigurationError
            | ServiceUnavailable | Timeout | NotImplemented => ErrorType::Server,

            Custom(_) => ErrorType::Custom,
        }
    }
}

impl std::fmt::Display for ErrorType {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let s = match self {
            Self::Authentication => "authentication",
            Self::Authorization => "authorization",
            Self::NotFound => "not_found",
            Self::Conflict => "conflict",
            Self::Validation => "validation",
            Self::BusinessLogic => "business_logic",
            Self::Server => "server",
            Self::Custom => "custom",
        };
        write!(f, "{s}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_error_type_serialization() {
        assert_eq!(
            serde_json::to_string(&ErrorType::NotFound).unwrap(),
            r#""not_found""#
        );
        assert_eq!(
            serde_json::to_string(&ErrorType::Validation).unwrap(),
            r#""validation""#
        );
        assert_eq!(
            serde_json::to_string(&ErrorType::Server).unwrap(),
            r#""server""#
        );
    }

    #[test]
    fn test_error_type_description() {
        assert_eq!(ErrorType::Validation.description(), "Validation error");
        assert_eq!(ErrorType::Server.description(), "Server error");
        assert_eq!(ErrorType::NotFound.description(), "Resource not found");
    }

    #[test]
    fn test_error_type_display() {
        assert_eq!(ErrorType::NotFound.to_string(), "not_found");
        assert_eq!(ErrorType::Validation.to_string(), "validation");
        assert_eq!(ErrorType::BusinessLogic.to_string(), "business_logic");
    }

    #[test]
    fn test_error_code_categories() {
        assert_eq!(
            ErrorCode::NotFound.error_type_category(),
            ErrorType::NotFound
        );
        assert_eq!(
            ErrorCode::ValidationError.error_type_category(),
            ErrorType::Validation
        );
        assert_eq!(
            ErrorCode::InternalServerError.error_type_category(),
            ErrorType::Server
        );
    }
}
