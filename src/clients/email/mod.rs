//! Sending email.
//!
//! A handler asks for [`Email`], and the settings say who delivers:
//!
//! ```no_run
//! use dayzero::email::{Attachment, Email, EmailMessage};
//!
//! # async fn example(email: Email, invoice: Vec<u8>) -> dayzero::Result<()> {
//! let message = EmailMessage::new("Ann Lee <ann@example.com>", "Your invoice")
//!     .text("Hello Ann, your invoice is attached.")
//!     .html("<p>Hello Ann, your invoice is attached.</p>")
//!     .attach(Attachment::new("invoice.pdf", "application/pdf", invoice));
//! email.send(message).await?;
//! # Ok(())
//! # }
//! ```
//!
//! An app can also deliver through a service of its own: see [`EmailProvider`].

mod address;
mod attachment;
mod check;
mod client;
mod error;
mod message;
mod outgoing;
#[cfg(feature = "ses")]
mod ses;

pub use address::EmailAddress;
pub use attachment::Attachment;
pub use client::Email;
pub use error::EmailError;
pub use message::EmailMessage;
pub use outgoing::OutgoingEmail;
#[cfg(feature = "ses")]
pub use ses::{Ses, SesOptions};

use std::any::Any;

use async_trait::async_trait;

/// A service that delivers emails.
///
/// It gets every email checked: no field holds a line break that could start a new header,
/// and every address is a single one.
///
/// An app can bring its own. The trait needs `#[async_trait]`, from the crate `async-trait` in the
/// `Cargo.toml` of the app, and [`App::provide`](crate::App::provide) takes the [`Email`] around
/// it:
///
/// ```
/// use async_trait::async_trait;
/// use dayzero::email::{Email, EmailError, EmailProvider, OutgoingEmail};
/// use dayzero::prelude::*;
///
/// struct Pigeons;
///
/// #[async_trait]
/// impl EmailProvider for Pigeons {
///     async fn send(&self, email: OutgoingEmail) -> Result<String, EmailError> {
///         # let _ = email;
///         todo!("call the service, and return its ID of the email")
///     }
///
///     async fn ping(&self) -> Result<(), EmailError> {
///         todo!("ask the service whether it answers")
///     }
/// }
///
/// fn app() -> App {
///     App::new("notes").provide(async || Ok(Email::new(Pigeons)))
/// }
/// ```
#[async_trait]
pub trait EmailProvider: Any + Send + Sync {
    /// Hand over an email, and return the ID that the service gives it.
    ///
    /// Repeat the call to the service only if the email was certainly not accepted. If that is
    /// unknown, return [`EmailError::Unknown`], so that nobody gets the same email twice.
    async fn send(&self, email: OutgoingEmail) -> Result<String, EmailError>;

    /// Ask the service whether it would take an email now, without sending one.
    async fn ping(&self) -> Result<(), EmailError>;
}
