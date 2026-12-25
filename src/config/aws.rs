//! The `aws` section, which every AWS service shares.

use std::fmt;

use serde::Deserialize;

use crate::config::checks::http_url_or_empty;
use crate::config::redact::{redact_secret, redact_url};

/// Settings that every AWS service uses, unless its own section has others.
#[derive(Clone, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct AwsConfig {
    /// Region name, `us-east-1` unless set. `AWS_REGION` is not read.
    pub region: String,
    /// Endpoint of a local stand-in. Starts with `http://` or `https://`. Empty means the real
    /// service. `AWS_ENDPOINT_URL` is not read, so name a stand-in here, or in the variable of
    /// the app, such as `NOTES_AWS_ENDPOINT`.
    #[serde(deserialize_with = "http_url_or_empty")]
    pub endpoint: String,
    /// Access key. Empty means the standard AWS credential chain.
    pub access_key: String,
    /// Secret key.
    pub secret_key: String,
}

impl Default for AwsConfig {
    fn default() -> Self {
        Self {
            region: "us-east-1".into(),
            endpoint: String::new(),
            access_key: String::new(),
            secret_key: String::new(),
        }
    }
}

impl fmt::Debug for AwsConfig {
    /// Hides both keys and any credentials in the URL. An empty key stays visibly empty.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self {
            region,
            endpoint,
            access_key,
            secret_key,
        } = self;
        f.debug_struct("AwsConfig")
            .field("region", region)
            .field("endpoint", &redact_url(endpoint))
            .field("access_key", &redact_secret(access_key))
            .field("secret_key", &redact_secret(secret_key))
            .finish()
    }
}

/// What one AWS service sets differently from the shared `aws` section. An empty setting
/// keeps the shared value.
///
/// ```yaml
/// aws:
///   region: eu-central-1
/// email:
///   provider: ses
///   aws:
///     region: eu-west-1
/// ```
#[derive(Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct AwsOverride {
    /// Region name.
    pub region: String,
    /// Endpoint of a local stand-in. Starts with `http://` or `https://`.
    #[serde(deserialize_with = "http_url_or_empty")]
    pub endpoint: String,
    /// Access key.
    pub access_key: String,
    /// Secret key.
    pub secret_key: String,
}

impl AwsConfig {
    /// These settings with what `other` sets. The two keys belong together, so they are
    /// replaced together.
    pub fn with(&self, other: &AwsOverride) -> Self {
        let mut merged = self.clone();
        if !other.region.is_empty() {
            merged.region.clone_from(&other.region);
        }
        if !other.endpoint.is_empty() {
            merged.endpoint.clone_from(&other.endpoint);
        }
        if !other.access_key.is_empty() || !other.secret_key.is_empty() {
            merged.access_key.clone_from(&other.access_key);
            merged.secret_key.clone_from(&other.secret_key);
        }
        merged
    }
}

impl fmt::Debug for AwsOverride {
    /// Hides both keys and any credentials in the URL. An empty key stays visibly empty.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self {
            region,
            endpoint,
            access_key,
            secret_key,
        } = self;
        f.debug_struct("AwsOverride")
            .field("region", region)
            .field("endpoint", &redact_url(endpoint))
            .field("access_key", &redact_secret(access_key))
            .field("secret_key", &redact_secret(secret_key))
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shared() -> AwsConfig {
        AwsConfig {
            region: "eu-central-1".into(),
            endpoint: "http://127.0.0.1:5000".into(),
            access_key: "shared-id".into(),
            secret_key: "shared-secret".into(),
        }
    }

    /// Losing the endpoint would send test emails to real people.
    #[test]
    fn another_region_keeps_the_shared_endpoint_and_keys() {
        assert_eq!(shared().with(&AwsOverride::default()), shared());
        let other = AwsOverride {
            region: "eu-west-1".into(),
            ..AwsOverride::default()
        };
        let expected = AwsConfig {
            region: "eu-west-1".into(),
            ..shared()
        };
        assert_eq!(shared().with(&other), expected);
    }

    /// With the shared secret beside it, half a pair would look complete.
    #[test]
    fn half_a_pair_of_keys_is_not_completed_with_the_shared_one() {
        let half = AwsOverride {
            access_key: "own-id".into(),
            ..AwsOverride::default()
        };
        let merged = shared().with(&half);
        assert_eq!((&*merged.access_key, &*merged.secret_key), ("own-id", ""));
        assert!(!format!("{half:?}").contains("own-id"));
    }
}
