//! The exact bytes clients receive. If one of these fails, the change breaks
//! existing clients: fix the code, not the expected text.

use dayzero::Error;
use dayzero::error::{ErrorCode, ErrorResponse, ValidationError};

fn at(mut error: Error, timestamp: &str) -> ErrorResponse {
    error.timestamp = timestamp.parse().unwrap();
    ErrorResponse::new(error)
}

const FULL: &str = concat!(
    r#"{"error":{"code":"VALIDATION_ERROR","type":"validation","#,
    r#""message":"Request validation failed","params":{"form":"signup"},"status":422,"#,
    r#""request_id":"req_1","timestamp":"2025-01-11T10:30:00.123456Z","validation_errors":["#,
    r#"{"field":"email","code":"INVALID_EMAIL","message":"Invalid email address","#,
    r#""rejected_value":"nope"},"#,
    r#"{"field":"name","code":"REQUIRED_FIELD_MISSING","message":"This field is required","#,
    r#""params":{"min":2}}]}}"#,
);

#[test]
fn every_field_set() {
    let error = Error::validation(
        "Request validation failed",
        vec![
            ValidationError::invalid_email("email", "nope"),
            ValidationError::required_field("name").with_param("min", 2),
        ],
    )
    .with_param("form", "signup")
    .with_request_id("req_1");

    let response = at(error, "2025-01-11T10:30:00.123456Z");
    assert_eq!(serde_json::to_string(&response).unwrap(), FULL);
}

#[test]
fn unset_fields_are_left_out() {
    let error =
        Error::new(ErrorCode::Custom("PAYMENT_DECLINED".into()), "Declined").with_status(402);

    assert_eq!(
        serde_json::to_string(&at(error, "2025-01-11T10:30:00Z")).unwrap(),
        concat!(
            r#"{"error":{"code":"PAYMENT_DECLINED","type":"custom","message":"Declined","#,
            r#""status":402,"timestamp":"2025-01-11T10:30:00Z"}}"#
        )
    );
}

#[test]
fn debug_context_is_never_sent() {
    let error =
        Error::new(ErrorCode::InternalServerError, "Failed").with_debug_context("pool full");
    assert_eq!(
        serde_json::to_string(&at(error, "2025-01-11T10:30:00Z")).unwrap(),
        concat!(
            r#"{"error":{"code":"INTERNAL_SERVER_ERROR","type":"server","message":"Failed","#,
            r#""status":500,"timestamp":"2025-01-11T10:30:00Z"}}"#
        )
    );
}

#[test]
fn a_client_can_read_a_response_back() {
    let response: ErrorResponse = serde_json::from_str(FULL).unwrap();

    assert_eq!(response.error.code, ErrorCode::ValidationError);
    assert_eq!(
        response.error.validation_errors.as_ref().unwrap()[0].field,
        "email"
    );
    assert_eq!(serde_json::to_string(&response).unwrap(), FULL);
}
