//! The `gcp` section, which every Google Cloud service shares.

use std::fmt;

use serde::Deserialize;

use crate::config::HttpConfig;
use crate::config::checks::http_url_or_empty;
use crate::config::redact::{redact_secret, redact_url};

/// Settings that every Google Cloud service uses, unless its own section has others.
///
/// Credentials are the first of `credentials_json`, `credentials_file` and the metadata
/// server. Nothing is read from `GOOGLE_APPLICATION_CREDENTIALS` or from gcloud.
#[derive(Clone, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct GcpConfig {
    /// Project that Cloud CDN belongs to. Empty means the project of the key.
    pub project: String,
    /// A service account key, as the JSON text that Google provides.
    pub credentials_json: String,
    /// Path of a service account key file.
    pub credentials_file: String,
    /// The service account that signs URLs when there is no key. Empty means the one the
    /// metadata server reports. It needs the role `Service Account Token Creator` on
    /// itself.
    pub signer_email: String,
    /// Where the metadata server is.
    #[serde(deserialize_with = "http_url_or_empty")]
    pub metadata_url: String,
    /// Where Cloud Storage is.
    #[serde(deserialize_with = "http_url_or_empty")]
    pub storage_url: String,
    /// Where Cloud KMS is.
    #[serde(deserialize_with = "http_url_or_empty")]
    pub kms_url: String,
    /// Where the Compute Engine API is.
    #[serde(deserialize_with = "http_url_or_empty")]
    pub compute_url: String,
    /// Where the IAM Credentials API is.
    #[serde(deserialize_with = "http_url_or_empty")]
    pub iam_url: String,
    /// Other places that tokens may be sent to. `https://*.googleapis.com` and the URLs
    /// above are always allowed.
    pub trusted_urls: Vec<String>,
    /// Time limits, retries and the largest reply.
    pub http: HttpConfig,
}

impl Default for GcpConfig {
    fn default() -> Self {
        Self {
            project: String::new(),
            credentials_json: String::new(),
            credentials_file: String::new(),
            signer_email: String::new(),
            metadata_url: "http://metadata.google.internal".into(),
            storage_url: "https://storage.googleapis.com".into(),
            kms_url: "https://cloudkms.googleapis.com".into(),
            compute_url: "https://compute.googleapis.com".into(),
            iam_url: "https://iamcredentials.googleapis.com".into(),
            trusted_urls: Vec::new(),
            http: HttpConfig::default(),
        }
    }
}

impl fmt::Debug for GcpConfig {
    /// Hides the key and any credentials in the URLs. An empty key stays visibly empty.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self {
            project,
            credentials_json,
            credentials_file,
            signer_email,
            metadata_url,
            storage_url,
            kms_url,
            compute_url,
            iam_url,
            trusted_urls,
            http,
        } = self;
        let trusted_urls: Vec<_> = trusted_urls.iter().map(|url| redact_url(url)).collect();
        f.debug_struct("GcpConfig")
            .field("project", project)
            .field("credentials_json", &redact_secret(credentials_json))
            .field("credentials_file", credentials_file)
            .field("signer_email", signer_email)
            .field("metadata_url", &redact_url(metadata_url))
            .field("storage_url", &redact_url(storage_url))
            .field("kms_url", &redact_url(kms_url))
            .field("compute_url", &redact_url(compute_url))
            .field("iam_url", &redact_url(iam_url))
            .field("trusted_urls", &trusted_urls)
            .field("http", http)
            .finish()
    }
}

/// What one Google Cloud service sets differently from the shared `gcp` section. An empty
/// setting keeps the shared value.
#[derive(Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct GcpOverride {
    /// Project that Cloud CDN belongs to. Only the section `cdn` uses it.
    pub project: String,
    /// A service account key, as the JSON text that Google provides.
    pub credentials_json: String,
    /// Path of a service account key file.
    pub credentials_file: String,
}

impl GcpConfig {
    /// These settings with what `other` sets. A key replaces the shared one, whether that
    /// is a text or a file.
    pub fn with(&self, other: &GcpOverride) -> Self {
        let mut merged = self.clone();
        if !other.project.is_empty() {
            merged.project.clone_from(&other.project);
        }
        if !other.credentials_json.is_empty() || !other.credentials_file.is_empty() {
            merged.credentials_json.clone_from(&other.credentials_json);
            merged.credentials_file.clone_from(&other.credentials_file);
        }
        merged
    }
}

impl fmt::Debug for GcpOverride {
    /// Hides the key. An empty key stays visibly empty.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self {
            project,
            credentials_json,
            credentials_file,
        } = self;
        f.debug_struct("GcpOverride")
            .field("project", project)
            .field("credentials_json", &redact_secret(credentials_json))
            .field("credentials_file", credentials_file)
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_service_with_its_own_key_never_uses_the_shared_one() {
        let shared = GcpConfig {
            project: "shared".into(),
            credentials_json: "{s3cret}".into(),
            kms_url: "http://127.0.0.1:9".into(),
            ..GcpConfig::default()
        };
        assert_eq!(shared.with(&GcpOverride::default()), shared);

        // A text wins over a file, so the shared text has to go.
        let own = GcpOverride {
            credentials_file: "/etc/kms.json".into(),
            ..GcpOverride::default()
        };
        let merged = shared.with(&own);
        assert_eq!(merged.credentials_json, "");
        assert_eq!(merged.credentials_file, "/etc/kms.json");
        assert_eq!(
            (&*merged.project, &*merged.kms_url),
            ("shared", "http://127.0.0.1:9")
        );
    }

    #[test]
    fn debug_hides_the_key() {
        let own = GcpOverride {
            credentials_json: "{s3cret}".into(),
            ..GcpOverride::default()
        };
        let shared = GcpConfig::default().with(&own);
        let text = format!("{own:?} {shared:?} {:?}", GcpConfig::default());
        assert!(!text.contains("s3cret"), "{text}");
        assert!(text.contains(r#"credentials_json: "***""#), "{text}");
        assert!(text.contains(r#"credentials_json: """#), "{text}");
    }
}
