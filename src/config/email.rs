//! The `email` section.

use serde::Deserialize;

use crate::config::AwsOverride;

/// Who delivers the emails.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum EmailKind {
    /// Amazon SES, with the feature `ses`.
    Ses,
}

/// Settings for sending email.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct EmailConfig {
    /// Who delivers the emails: `ses`.
    pub provider: EmailKind,
    /// The sender of every email that names none, such as `Acme <hello@acme.example>`.
    #[serde(default)]
    pub from: String,
    /// Whether the app refuses to start when the provider does not answer. Otherwise it only
    /// logs a warning.
    #[serde(default)]
    pub required: bool,
    /// What differs from the shared `aws` section.
    #[serde(default)]
    pub aws: AwsOverride,
}

impl EmailConfig {
    /// The settings for `provider`, with the default for everything else.
    pub fn new(provider: EmailKind) -> Self {
        Self {
            provider,
            from: String::new(),
            required: false,
            aws: AwsOverride::default(),
        }
    }
}
