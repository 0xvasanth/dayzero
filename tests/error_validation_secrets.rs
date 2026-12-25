//! Rejected input must not come back in the response.
#![cfg(feature = "validator")]

use dayzero::Error;
use dayzero::error::{ErrorCode, ErrorResponse};
use validator::Validate;

#[derive(Validate)]
struct SignUp {
    #[validate(length(min = 12))]
    password: String,
    #[validate(must_match(other = "password"))]
    confirmation: String,
}

#[test]
fn rejected_values_are_left_out_but_limits_are_kept() {
    let input = SignUp {
        password: "hunter2".into(),
        confirmation: "swordfish".into(),
    };
    let error = Error::from(input.validate().unwrap_err());
    let body = serde_json::to_value(ErrorResponse::new(error)).unwrap();

    let text = body.to_string();
    assert!(!text.contains("hunter2"), "password in response: {text}");
    assert!(
        !text.contains("swordfish"),
        "confirmation in response: {text}"
    );
    assert!(
        text.contains("\"min\":"),
        "limit missing from response: {text}"
    );
}

#[test]
fn a_too_long_value_is_still_classified_by_its_length() {
    #[derive(Validate)]
    struct Name {
        #[validate(length(min = 1, max = 3))]
        name: String,
    }
    let error = Error::from(
        Name {
            name: "abcd".into(),
        }
        .validate()
        .unwrap_err(),
    );
    assert_eq!(
        error.into_details().validation_errors.unwrap()[0].code,
        ErrorCode::TooLong
    );
}
