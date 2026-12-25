//! The `encryption` section.

use serde::Deserialize;

use crate::config::checks::some_text;
use crate::config::{AwsOverride, GcpOverride};

/// Who keeps the encryption key.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum EncryptionKind {
    /// AWS KMS, with the feature `aws-kms`.
    AwsKms,
    /// Google Cloud KMS, with the feature `gcp-kms`.
    GcpKms,
}

/// Settings for encryption with a key that never leaves its provider.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct EncryptionConfig {
    /// Who keeps the key: `aws-kms` or `gcp-kms`.
    pub provider: EncryptionKind,
    /// The name of the key, not the key itself. For AWS a key ID, a key ARN or an `alias/`
    /// name. For Google `projects/P/locations/L/keyRings/R/cryptoKeys/K`.
    ///
    /// Only this key opens what it has encrypted. The rotation that the provider does by itself
    /// keeps old values readable. After you name another key here, or point the alias at another
    /// one, read old values with `with_key` of the provider and the old key.
    #[serde(deserialize_with = "some_text")]
    pub key_name: String,
    /// Whether the app refuses to start when the key cannot be looked up. Otherwise it only
    /// logs a warning.
    #[serde(default)]
    pub required: bool,
    /// What differs from the shared `aws` section.
    #[serde(default)]
    pub aws: AwsOverride,
    /// What differs from the shared `gcp` section.
    #[serde(default)]
    pub gcp: GcpOverride,
}

impl EncryptionConfig {
    /// The settings for the key `key_name` at `provider`, with the default for everything else.
    pub fn new(provider: EncryptionKind, key_name: impl Into<String>) -> Self {
        Self {
            provider,
            key_name: key_name.into(),
            required: false,
            aws: AwsOverride::default(),
            gcp: GcpOverride::default(),
        }
    }
}
