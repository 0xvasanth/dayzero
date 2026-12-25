//! The client that a handler asks for, whichever provider the settings name.

use std::any::Any;
use std::sync::Arc;

use crate::clients::email::{EmailAddress, EmailError, EmailMessage, EmailProvider};
use crate::config::{Config, EmailConfig, EmailKind};
use crate::runtime::HealthCheck;

/// Sends emails. Clones share one connection.
#[derive(Clone)]
pub struct Email {
    provider: Arc<dyn EmailProvider>,
    sender: Option<EmailAddress>,
}

impl Email {
    /// Use a provider of your own. Every message has to name its sender, unless you add
    /// [`with_sender`](Self::with_sender).
    pub fn new(provider: impl EmailProvider) -> Self {
        Self {
            provider: Arc::new(provider),
            sender: None,
        }
    }

    /// Connect to the provider that the settings name. Nothing is sent.
    #[allow(unused_variables)] // Without a provider's feature, nothing reads the shared sections.
    pub async fn connect(section: &EmailConfig, config: &Config) -> Result<Self, EmailError> {
        match section.provider {
            #[cfg(feature = "ses")]
            EmailKind::Ses => {
                let ses = crate::clients::email::Ses::connect(section, config).await?;
                Ok(Self {
                    provider: Arc::new(ses),
                    sender: sender(section)?,
                })
            }
            #[cfg(not(feature = "ses"))]
            EmailKind::Ses => Err(EmailError::InvalidConfig(crate::clients::missing_feature(
                "email", "ses",
            ))),
        }
    }

    /// Set the sender of every message that names none.
    pub fn with_sender(mut self, address: &str) -> Result<Self, EmailError> {
        self.sender = Some(EmailAddress::parse("from", address)?);
        Ok(self)
    }

    /// Send an email, and return the ID that the provider gives it. This means that the
    /// provider accepted the email, not that it was delivered.
    ///
    /// An email that may have been accepted is never sent again by itself. The error is then
    /// [`EmailError::Unknown`], and the choice is yours.
    pub async fn send(&self, message: EmailMessage) -> Result<String, EmailError> {
        let email = message.check(self.sender.as_ref())?;
        self.provider.send(email).await
    }

    /// The provider itself, if it is a `P`, for what only that one can do.
    pub fn provider<P: EmailProvider>(&self) -> Option<&P> {
        let provider: &dyn Any = &*self.provider;
        provider.downcast_ref()
    }

    /// The check for the health address, named `email`: would the provider take an email now?
    pub fn health(&self) -> HealthCheck {
        let provider = Arc::clone(&self.provider);
        HealthCheck::new("email", move || {
            let provider = Arc::clone(&provider);
            async move { provider.ping().await }
        })
    }
}

/// The sender that the settings name.
#[cfg(feature = "ses")]
pub(super) fn sender(section: &EmailConfig) -> Result<Option<EmailAddress>, EmailError> {
    if section.from.is_empty() {
        return Ok(None);
    }
    EmailAddress::parse("from", &section.from)
        .map(Some)
        .map_err(|_| {
            let example = "Acme <hello@acme.example>";
            EmailError::InvalidConfig(format!("`email.from` is not an address like `{example}`"))
        })
}
