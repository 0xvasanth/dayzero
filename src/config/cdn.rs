//! The `cdn` section, for content delivery.

use serde::Deserialize;

use crate::config::{AwsOverride, GcpOverride};

/// Whose caches keep copies of the app's files near the users.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CdnKind {
    /// Amazon CloudFront, with the feature `cloudfront`.
    #[serde(rename = "cloudfront")]
    CloudFront,
    /// Google Cloud CDN, with the feature `gcp-cdn`.
    GcpCdn,
}

/// Settings for content delivery.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct CdnConfig {
    /// Whose caches: `cloudfront` or `gcp-cdn`.
    pub provider: CdnKind,
    /// ID of the CloudFront distribution. `cloudfront` needs it.
    #[serde(default)]
    pub distribution: String,
    /// Name of the Google load balancer, which its API calls a URL map. `gcp-cdn` needs it.
    #[serde(default)]
    pub url_map: String,
    /// Whether the app refuses to start when the provider does not answer. Otherwise it only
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

impl CdnConfig {
    /// The settings for `provider`, with the default for everything else.
    pub fn new(provider: CdnKind) -> Self {
        Self {
            provider,
            distribution: String::new(),
            url_map: String::new(),
            required: false,
            aws: AwsOverride::default(),
            gcp: GcpOverride::default(),
        }
    }
}
