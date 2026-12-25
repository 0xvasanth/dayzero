//! Outgoing HTTP calls with time limits and safe retries.
//!
//! ```no_run
//! use dayzero::config::HttpConfig;
//! use dayzero::http::Http;
//!
//! # async fn example() -> Result<(), dayzero::http::HttpError> {
//! let http = Http::connect(&HttpConfig::default())?;
//!
//! let rates: serde_json::Value = http
//!     .get("https://api.example.com/rates")
//!     .query(&[("base", "EUR")])
//!     .send()
//!     .await?
//!     .error_for_status()?
//!     .json()
//!     .await?;
//!
//! // A POST is only repeated after a failure if the server can recognise the repeat.
//! http.post("https://api.example.com/payments")
//!     .idempotency_key("order-1042")
//!     .json(&serde_json::json!({ "amount": 500 }))
//!     .send()
//!     .await?
//!     .error_for_status()?;
//! # Ok(())
//! # }
//! ```
//!
//! What it does for you:
//!
//! - One time limit covers all attempts and reading the response.
//! - Connection failures and the statuses 429, 502, 503 and 504 are retried, if the
//!   request is safe to repeat. `Retry-After` is followed.
//! - Redirects are followed only within the same host, so headers and bodies never reach
//!   another one. A redirect elsewhere is returned as the response.
//! - Responses over a size limit are refused.
//! - Errors name the host, never the path, query, headers or body.
//! - The id of the [current request](crate::context::RequestId::current) is passed on. Its trace
//!   is not: add the headers of `otel::trace_headers` where the other side is yours.

mod breaker;
mod client;
mod error;
mod request;
mod response;
mod retry;
mod send;

pub use client::Http;
pub use error::HttpError;
pub use request::Request;
pub use response::Response;

#[cfg(feature = "gcp")]
pub(crate) use {client::Authorize, error::is_temporary_status};
