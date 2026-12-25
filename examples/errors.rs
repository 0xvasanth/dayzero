//! Builds a few errors and prints the JSON a client would receive.
//!
//! Run with `cargo run --example errors`.

use dayzero::Error;
use dayzero::error::{ErrorCode, ErrorResponse, ValidationError};

fn main() {
    let errors = [
        Error::new(ErrorCode::NotFound, "User {user_id} not found")
            .with_param("user_id", "123")
            .with_request_id("req_abc123"),
        Error::validation(
            "Request validation failed",
            vec![
                ValidationError::invalid_email("email", "not-an-email"),
                ValidationError::too_short("password", 8, 5),
            ],
        ),
        // A code of your own. It answers 500 unless you set a status.
        Error::new("PAYMENT_DECLINED", "Payment was declined by the processor")
            .with_status(402)
            .with_param("balance", 30)
            .with_param("required", 50),
    ];

    for error in errors {
        println!(
            "{}\n",
            serde_json::to_string_pretty(&ErrorResponse::new(error)).unwrap()
        );
    }
}
