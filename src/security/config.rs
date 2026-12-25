//! The settings that hold the keys.

use std::fmt;

use serde::Deserialize;

/// Settings for [`KeyRing::new`](crate::security::KeyRing::new).
///
/// `key` is required. To rotate, move the old pair into `previous_keys` and set a new
/// `key` and `key_id`.
#[derive(Clone, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct CryptoConfig {
    /// ID of the key that encrypts new data, stored next to it. Not secret. Never use
    /// one ID for two different keys.
    pub key_id: String,
    /// 32 random bytes in base64, as printed by `openssl rand -base64 32`.
    pub key: String,
    /// Older keys that can still decrypt, each written `id:base64`.
    pub previous_keys: Vec<String>,
}

impl Default for CryptoConfig {
    fn default() -> Self {
        Self {
            key_id: "1".into(),
            key: String::new(),
            previous_keys: Vec::new(),
        }
    }
}

impl fmt::Debug for CryptoConfig {
    /// Hides the keys.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CryptoConfig")
            .field("key_id", &self.key_id)
            .field("key", &if self.key.is_empty() { "" } else { "***" })
            .field("previous_keys", &self.previous_keys.len())
            .finish()
    }
}
