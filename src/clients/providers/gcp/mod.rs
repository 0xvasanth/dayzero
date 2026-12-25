//! Google Cloud: signing in, and calling any of its REST APIs.
//!
//! [`Gcp`] holds the credentials. The clients for storage, encryption keys and content
//! delivery stand on it, and an app reaches them through the settings.
//!
//! # Sheets, Drive and other APIs
//!
//! [`Gcp::get`] and its siblings send an authorised request to any Google API. The
//! spreadsheet or folder must be shared with the service account's email address.
//!
//! ```no_run
//! use dayzero::config::GcpConfig;
//! use dayzero::gcp::{Gcp, scopes};
//!
//! # async fn example() -> Result<(), Box<dyn std::error::Error>> {
//! // With no key set, credentials come from the metadata server, which Cloud Run, GKE
//! // and Compute Engine provide.
//! let gcp = Gcp::connect(&GcpConfig {
//!     credentials_file: "/etc/secrets/service-account.json".into(),
//!     ..Default::default()
//! })
//! .await?;
//! let google = gcp.with_scopes([scopes::SHEETS_READONLY, scopes::DRIVE_READONLY]);
//!
//! let rows: serde_json::Value = google
//!     .get("https://sheets.googleapis.com/v4/spreadsheets/SHEET_ID/values/Prices!A1:C20")
//!     .send()
//!     .await?
//!     .error_for_status()?
//!     .json()
//!     .await?;
//!
//! let file = google
//!     .get("https://www.googleapis.com/drive/v3/files/FILE_ID")
//!     .query(&[("alt", "media")])
//!     .send_streaming()
//!     .await?
//!     .error_for_status()?
//!     .stream();
//! # Ok(())
//! # }
//! ```
//!
//! # Emulators
//!
//! Point the URL settings at the emulator and supply any token:
//!
//! ```no_run
//! # use std::time::Duration;
//! # use dayzero::config::GcpConfig;
//! # use dayzero::gcp::{AccessToken, Gcp};
//! # async fn example() -> Result<(), dayzero::gcp::GcpError> {
//! let gcp = Gcp::connect(&GcpConfig {
//!     storage_url: "http://127.0.0.1:4443".into(),
//!     ..Default::default()
//! })
//! .await?
//! .with_token_source(|_scopes| async {
//!     Ok::<_, String>(AccessToken::new("local", Duration::from_secs(3600)))
//! });
//! # Ok(())
//! # }
//! ```

mod client;
pub(crate) mod error;
pub mod scopes;
mod text;
pub(crate) mod token;
mod trusted;

pub use client::Gcp;
pub use error::GcpError;
pub(crate) use text::{encode, shorten};
pub use token::AccessToken;
