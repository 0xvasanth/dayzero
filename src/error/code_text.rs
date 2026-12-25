//! How an [`ErrorCode`] is written, and read back.

use crate::error::ErrorCode;

/// Writes both directions from one table. A code missing from it does not compile.
macro_rules! texts {
    ($($code:ident => $text:literal,)*) => {
        impl AsRef<str> for ErrorCode {
            fn as_ref(&self) -> &str {
                match self {
                    $(Self::$code => $text,)*
                    Self::Custom(text) => text,
                }
            }
        }

        impl From<String> for ErrorCode {
            /// Any text that is not a known code is a custom one.
            fn from(text: String) -> Self {
                match text.as_str() {
                    $($text => Self::$code,)*
                    _ => Self::Custom(text),
                }
            }
        }

        #[cfg(test)]
        const KNOWN: &[ErrorCode] = &[$(ErrorCode::$code),*];
    };
}

texts! {
    InvalidCredentials => "INVALID_CREDENTIALS",
    TokenExpired => "TOKEN_EXPIRED",
    TokenInvalid => "TOKEN_INVALID",
    Unauthorized => "UNAUTHORIZED",
    Forbidden => "FORBIDDEN",
    InsufficientPermissions => "INSUFFICIENT_PERMISSIONS",
    MissingToken => "MISSING_TOKEN",
    MissingClaims => "MISSING_CLAIMS",
    NotFound => "NOT_FOUND",
    AlreadyExists => "ALREADY_EXISTS",
    ResourceConflict => "RESOURCE_CONFLICT",
    ResourceDeleted => "RESOURCE_DELETED",
    ResourceLocked => "RESOURCE_LOCKED",
    ValidationError => "VALIDATION_ERROR",
    InvalidEmail => "INVALID_EMAIL",
    InvalidFormat => "INVALID_FORMAT",
    TooShort => "TOO_SHORT",
    TooLong => "TOO_LONG",
    OutOfRange => "OUT_OF_RANGE",
    RequiredFieldMissing => "REQUIRED_FIELD_MISSING",
    InvalidUuid => "INVALID_UUID",
    InvalidDateTime => "INVALID_DATE_TIME",
    InvalidUrl => "INVALID_URL",
    InvalidPhoneNumber => "INVALID_PHONE_NUMBER",
    DuplicateValue => "DUPLICATE_VALUE",
    PayloadTooLarge => "PAYLOAD_TOO_LARGE",
    UnsupportedMediaType => "UNSUPPORTED_MEDIA_TYPE",
    InsufficientCredit => "INSUFFICIENT_CREDIT",
    OperationNotAllowed => "OPERATION_NOT_ALLOWED",
    RateLimited => "RATE_LIMITED",
    QuotaExceeded => "QUOTA_EXCEEDED",
    BusinessRuleViolation => "BUSINESS_RULE_VIOLATION",
    InvalidState => "INVALID_STATE",
    OperationExpired => "OPERATION_EXPIRED",
    InternalServerError => "INTERNAL_SERVER_ERROR",
    DatabaseError => "DATABASE_ERROR",
    ExternalServiceError => "EXTERNAL_SERVICE_ERROR",
    ConfigurationError => "CONFIGURATION_ERROR",
    ServiceUnavailable => "SERVICE_UNAVAILABLE",
    Timeout => "TIMEOUT",
    NotImplemented => "NOT_IMPLEMENTED",
}

/// The same as from a `String`: a known code, or one of the app's own.
impl From<&str> for ErrorCode {
    fn from(text: &str) -> Self {
        Self::from(text.to_owned())
    }
}

impl std::fmt::Display for ErrorCode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.as_ref())
    }
}

impl serde::Serialize for ErrorCode {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        serializer.serialize_str(self.as_ref())
    }
}

impl<'de> serde::Deserialize<'de> for ErrorCode {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        String::deserialize(deserializer).map(Self::from)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_error_code_serialization() {
        let code = ErrorCode::NotFound;
        let json = serde_json::to_string(&code).unwrap();
        assert_eq!(json, r#""NOT_FOUND""#);

        let custom = ErrorCode::Custom("CUSTOM_ERROR".to_string());
        let json = serde_json::to_string(&custom).unwrap();
        assert_eq!(json, r#""CUSTOM_ERROR""#);
    }

    #[test]
    fn every_code_survives_a_round_trip() {
        let custom = ErrorCode::Custom("PAYMENT_DECLINED".into());
        for code in KNOWN.iter().chain([&custom]) {
            let json = serde_json::to_string(code).unwrap();
            assert_eq!(&serde_json::from_str::<ErrorCode>(&json).unwrap(), code);
        }
    }

    #[test]
    fn a_known_text_is_the_known_code() {
        assert_eq!(ErrorCode::from("NOT_FOUND"), ErrorCode::NotFound);
        let own = ErrorCode::from("not_found");
        assert_eq!(own, ErrorCode::Custom("not_found".into()));
    }
}
