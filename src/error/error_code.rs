//! The codes that tell a program why a request failed.

/// Machine-readable error codes for API responses
///
/// Error codes are organized by category and use SCREAMING_SNAKE_CASE format
/// for consistency and readability. Each code maps to a default HTTP status code
/// and error type category.
///
/// # Examples
///
/// ```
/// use dayzero::error::ErrorCode;
///
/// let code = ErrorCode::NotFound;
/// assert_eq!(code.default_status_code(), 404);
/// ```
///
/// # Codes of the app's own
///
/// Any other text is a code too. [`Error::new`](crate::Error::new) takes it as it is, with a
/// status, since only the app knows which one fits:
///
/// ```
/// use dayzero::{Error, error::ErrorCode};
///
/// let error = Error::new("PAYMENT_DECLINED", "The bank declined the card").with_status(402);
/// assert_eq!(error.code, ErrorCode::Custom("PAYMENT_DECLINED".into()));
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ErrorCode {
    // Authentication & Authorization
    /// Invalid login credentials provided
    InvalidCredentials,

    /// Authentication token has expired
    TokenExpired,

    /// Authentication token is invalid or malformed
    TokenInvalid,

    /// Missing required authentication
    Unauthorized,

    /// Insufficient permissions to access resource
    Forbidden,

    /// Required permissions are missing
    InsufficientPermissions,

    /// Missing authentication token
    MissingToken,

    /// Invalid or missing claims in token
    MissingClaims,

    // Resource Errors
    /// Requested resource was not found
    NotFound,

    /// Resource already exists
    AlreadyExists,

    /// Resource conflict (e.g., concurrent modification)
    ResourceConflict,

    /// Resource has been deleted
    ResourceDeleted,

    /// Resource is locked and cannot be modified
    ResourceLocked,

    // Validation Errors
    /// General validation error
    ValidationError,

    /// Invalid email address format
    InvalidEmail,

    /// The request, or a part of it, cannot be read. In `validation_errors`, the field has the
    /// wrong format
    InvalidFormat,

    /// Value is too short (below minimum length)
    TooShort,

    /// Value is too long (exceeds maximum length)
    TooLong,

    /// Value is outside the acceptable range
    OutOfRange,

    /// Required field is missing
    RequiredFieldMissing,

    /// Invalid UUID format
    InvalidUuid,

    /// Invalid date or time format
    InvalidDateTime,

    /// Invalid URL format
    InvalidUrl,

    /// Invalid phone number format
    InvalidPhoneNumber,

    /// Value must be unique but is already in use
    DuplicateValue,

    /// Body of the request is larger than allowed
    PayloadTooLarge,

    /// Body of the request has a content type that is not accepted here
    UnsupportedMediaType,

    // Business Logic Errors
    /// Insufficient credit or balance
    InsufficientCredit,

    /// Operation is not allowed in current state
    OperationNotAllowed,

    /// Too many requests in a short time, so slow down
    RateLimited,

    /// The amount that a caller may use is used up
    QuotaExceeded,

    /// Operation would violate business rules
    BusinessRuleViolation,

    /// Resource is in an invalid state for the operation
    InvalidState,

    /// Operation has expired or is no longer valid
    OperationExpired,

    // Server Errors
    /// Internal server error occurred
    InternalServerError,

    /// Database operation failed
    DatabaseError,

    /// External service call failed
    ExternalServiceError,

    /// Configuration error
    ConfigurationError,

    /// Service is temporarily unavailable
    ServiceUnavailable,

    /// The work took longer than allowed
    Timeout,

    /// Not implemented yet
    NotImplemented,

    // Custom Errors
    /// Custom domain-specific error code
    ///
    /// Use this variant for error codes specific to your application domain.
    /// The string should be in SCREAMING_SNAKE_CASE format.
    Custom(String),
}

impl ErrorCode {
    /// Get the default HTTP status code for this error code
    pub fn default_status_code(&self) -> u16 {
        use ErrorCode::*;
        match self {
            // Authentication - 401 Unauthorized
            InvalidCredentials | Unauthorized | TokenExpired | TokenInvalid | MissingToken
            | MissingClaims => 401,

            // Authorization - 403 Forbidden
            Forbidden | InsufficientPermissions => 403,

            // Not Found - 404
            NotFound | ResourceDeleted => 404,

            // Conflict - 409
            AlreadyExists | ResourceConflict | DuplicateValue => 409,

            // Locked - 423
            ResourceLocked => 423,

            // The request cannot be read - 400 Bad Request
            InvalidFormat => 400,
            PayloadTooLarge => 413,
            UnsupportedMediaType => 415,

            // Validation - 422 Unprocessable Entity
            ValidationError | InvalidEmail | TooShort | TooLong | OutOfRange
            | RequiredFieldMissing | InvalidUuid | InvalidDateTime | InvalidUrl
            | InvalidPhoneNumber => 422,

            // Business Logic - 422 Unprocessable Entity
            InsufficientCredit
            | OperationNotAllowed
            | BusinessRuleViolation
            | InvalidState
            | OperationExpired => 422,

            // Too Many Requests - 429
            RateLimited | QuotaExceeded => 429,

            // Server Errors - 500 Internal Server Error
            InternalServerError | DatabaseError | ConfigurationError => 500,

            // Service Unavailable - 503
            ServiceUnavailable => 503,

            // Gateway Timeout - 504
            Timeout => 504,

            // External Service - 502 Bad Gateway
            ExternalServiceError => 502,

            // Not Implemented - 501
            NotImplemented => 501,

            // Custom - default to 500
            Custom(_) => 500,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_error_code_status_codes() {
        assert_eq!(ErrorCode::NotFound.default_status_code(), 404);
        assert_eq!(ErrorCode::Unauthorized.default_status_code(), 401);
        assert_eq!(ErrorCode::Forbidden.default_status_code(), 403);
        assert_eq!(ErrorCode::InternalServerError.default_status_code(), 500);
    }

    /// One rule for all of them, so that no app has to know which code brings which status.
    #[test]
    fn a_wrong_value_is_a_422_and_only_what_cannot_be_read_is_a_400() {
        for code in [
            ErrorCode::ValidationError,
            ErrorCode::InvalidEmail,
            ErrorCode::TooShort,
            ErrorCode::TooLong,
            ErrorCode::OutOfRange,
            ErrorCode::RequiredFieldMissing,
            ErrorCode::InvalidUuid,
            ErrorCode::InvalidDateTime,
            ErrorCode::InvalidUrl,
            ErrorCode::InvalidPhoneNumber,
        ] {
            assert_eq!(code.default_status_code(), 422, "{code}");
        }
        assert_eq!(ErrorCode::InvalidFormat.default_status_code(), 400);
    }

    /// The codes that say the same as their status. `Error::new` takes both from here, so an app
    /// that answers with one of these codes sends what the crate sends.
    #[test]
    fn a_code_for_one_status_brings_that_status() {
        for (text, status) in [
            ("PAYLOAD_TOO_LARGE", 413),
            ("UNSUPPORTED_MEDIA_TYPE", 415),
            ("RATE_LIMITED", 429),
            ("QUOTA_EXCEEDED", 429),
            ("SERVICE_UNAVAILABLE", 503),
            ("TIMEOUT", 504),
        ] {
            let error = crate::Error::new(text, "x");
            assert!(!matches!(error.code, ErrorCode::Custom(_)), "{text}");
            assert_eq!(error.status, status, "{text}");
        }
    }

    #[test]
    fn test_custom_error_code() {
        let custom = ErrorCode::Custom("PAYMENT_DECLINED".to_string());
        assert_eq!(custom.as_ref(), "PAYMENT_DECLINED");
        assert_eq!(custom.default_status_code(), 500);
    }
}
