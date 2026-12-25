//! The settings for tokens, their checks, and the keys they hold.

use std::fmt;

use serde::Deserialize;

use crate::auth::{JwtError, JwtKey, JwtKeys};
use crate::config::redact::redact_secret;

const MAX_LEEWAY_SECS: u64 = 300;

/// Settings for [`Jwt::new`](crate::auth::Jwt::new). `key` is required, and so is
/// `audience` unless `skip_audience` is set.
#[derive(Clone, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct JwtConfig {
    /// ID of the signing key, written into every token. Change it when the key changes.
    pub key_id: String,
    /// The signing key: either a random secret of at least 32 bytes (HS256), or a PEM
    /// private key, whose type decides between RS256, ES256 and EdDSA. A PEM public key
    /// makes a service that can only verify. Line breaks may be written as `\n`.
    pub key: String,
    /// Keys that are still accepted but no longer sign, each written `id:key`, where the
    /// key is a secret or a PEM. In an environment variable commas separate the entries,
    /// so avoid commas in secrets.
    pub previous_keys: Vec<String>,
    /// The `iss` claim to write and require. Empty means neither.
    pub issuer: String,
    /// The `aud` claim to write and require.
    pub audience: String,
    /// Accept tokens made for any audience. Only for when no other service trusts the
    /// same key and issuer.
    pub skip_audience: bool,
    /// Seconds of clock difference to tolerate. At most 300.
    pub leeway_secs: u64,
    /// How long access tokens last, in seconds.
    pub access_ttl_secs: u64,
    /// How long refresh tokens last, in seconds.
    pub refresh_ttl_secs: u64,
}

impl Default for JwtConfig {
    fn default() -> Self {
        Self {
            key_id: "1".into(),
            key: String::new(),
            previous_keys: Vec::new(),
            issuer: String::new(),
            audience: String::new(),
            skip_audience: false,
            leeway_secs: 30,
            access_ttl_secs: 15 * 60,
            refresh_ttl_secs: 30 * 24 * 60 * 60,
        }
    }
}

impl fmt::Debug for JwtConfig {
    /// Hides the keys.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self {
            key_id,
            key,
            previous_keys,
            issuer,
            audience,
            skip_audience,
            leeway_secs,
            access_ttl_secs,
            refresh_ttl_secs,
        } = self;
        f.debug_struct("JwtConfig")
            .field("key_id", key_id)
            .field("key", &redact_secret(key))
            .field("previous_keys", &previous_keys.len())
            .field("issuer", issuer)
            .field("audience", audience)
            .field("skip_audience", skip_audience)
            .field("leeway_secs", leeway_secs)
            .field("access_ttl_secs", access_ttl_secs)
            .field("refresh_ttl_secs", refresh_ttl_secs)
            .finish()
    }
}

impl JwtConfig {
    /// Check everything but the keys.
    pub(super) fn check(&self) -> Result<(), JwtError> {
        if self.skip_audience && !self.audience.is_empty() {
            let message = "cannot be combined with `audience`";
            return Err(JwtError::invalid_config("skip_audience", message));
        }
        if !self.skip_audience && self.audience.trim().is_empty() {
            let message = "is required; to accept tokens made for any service, set `skip_audience`";
            return Err(JwtError::invalid_config("audience", message));
        }
        if self.leeway_secs > MAX_LEEWAY_SECS {
            return Err(JwtError::invalid_config(
                "leeway_secs",
                "must be at most 300",
            ));
        }
        for (setting, ttl) in [
            ("access_ttl_secs", self.access_ttl_secs),
            ("refresh_ttl_secs", self.refresh_ttl_secs),
        ] {
            if ttl == 0 {
                return Err(JwtError::invalid_config(setting, "must be at least 1"));
            }
        }
        Ok(())
    }

    /// The keys in these settings, the one to sign with first.
    pub(super) fn keys(&self) -> Result<JwtKeys, JwtError> {
        if self.key.trim().is_empty() {
            let message = "is required: a random secret of at least 32 bytes, or a PEM key";
            return Err(JwtError::invalid_config("key", message));
        }
        let active = read_key("key", &self.key_id, &self.key)?;
        self.previous_keys
            .iter()
            .try_fold(JwtKeys::new(active), |keys, entry| {
                // The entry may be a bare secret, so no message quotes it.
                let invalid = |message| JwtError::invalid_config("previous_keys", message);
                let (id, key) = entry
                    .split_once(':')
                    .ok_or_else(|| invalid("each entry must be `id:key`"))?;
                keys.with_previous(read_key("previous_keys", id.trim(), key)?)
                    .map_err(|_| invalid("a key ID is used twice"))
            })
    }
}

/// Read a key, and name the setting it came from if it cannot be used.
fn read_key(setting: &'static str, id: &str, text: &str) -> Result<JwtKey, JwtError> {
    JwtKey::from_text(id, text).map_err(|error| match error {
        JwtError::InvalidKey { message, .. } => JwtError::invalid_config(setting, message),
        other => other,
    })
}
