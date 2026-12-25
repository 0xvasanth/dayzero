//! The `storage` section: where files are kept.

use std::collections::BTreeMap;
use std::fmt;

use serde::Deserialize;
use serde::de::{Deserializer, Error as _, Unexpected};

use crate::config::checks::{NAMED_INSIDE, http_url_or_empty, named_sections};
use crate::config::redact::redact_url;
use crate::config::{AwsOverride, GcpOverride};

/// Where files are kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StorageKind {
    /// Amazon S3 or a store that speaks its protocol, with the feature `s3`.
    S3,
    /// Google Cloud Storage, with the feature `gcs`.
    Gcs,
    /// A folder on this machine, for development and tests.
    Disk,
}

/// Settings for files.
///
/// ```yaml
/// storage:
///   provider: s3
///   bucket: notes
///   named:
///     avatars:
///       provider: s3
///       bucket: notes-avatars
/// ```
#[derive(Clone, PartialEq, Eq, Deserialize)]
#[serde(remote = "Self")]
pub struct StorageConfig {
    /// Where the files are kept: `s3`, `gcs` or `disk`.
    pub provider: StorageKind,
    /// The bucket, which has to exist. Needed for `s3` and `gcs`.
    #[serde(default)]
    pub bucket: String,
    /// The folder. Needed for `disk`, and created if it is not there.
    #[serde(default)]
    pub path: String,
    /// Where anyone can read the files, such as the address of a content delivery network. It
    /// starts with `http://` or `https://`. Empty means the provider's own address.
    #[serde(default, deserialize_with = "http_url_or_empty")]
    pub public_base_url: String,
    /// Whether the app refuses to start when the service does not answer. Otherwise it only
    /// logs a warning.
    #[serde(default)]
    pub required: bool,
    /// What is different for `s3` from the shared `aws` section. Its `endpoint` is also the
    /// address of another store that speaks S3, such as MinIO or R2.
    #[serde(default)]
    pub aws: AwsOverride,
    /// What is different for `gcs` from the shared `gcp` section.
    #[serde(default)]
    pub gcp: GcpOverride,
    /// Use addresses like `host/bucket/key` for `s3`. MinIO needs this.
    #[serde(default)]
    pub path_style: bool,
    /// More places for files, each with a name and a whole section of its own. A name has only
    /// small letters, digits and `_`, so that a variable such as
    /// `NOTES_STORAGE_NAMED_AVATARS_BUCKET` reaches it.
    #[serde(default, deserialize_with = "named_sections")]
    pub named: BTreeMap<String, StorageConfig>,
}

impl StorageConfig {
    /// Settings for files in `provider`, with everything else empty.
    pub fn new(provider: StorageKind) -> Self {
        Self {
            provider,
            bucket: String::new(),
            path: String::new(),
            public_base_url: String::new(),
            required: false,
            aws: AwsOverride::default(),
            gcp: GcpOverride::default(),
            path_style: false,
            named: BTreeMap::new(),
        }
    }

    /// What these settings choose that production refuses, if anything, also under `named`.
    /// [`App`](crate::App) checks this itself, for what it uses. An app with its own `main` asks
    /// it here.
    pub fn stand_in(&self) -> Option<&'static str> {
        let mut sections = std::iter::once(self).chain(self.named.values());
        sections.find_map(Self::own_stand_in)
    }

    /// The same for this section alone.
    pub(crate) fn own_stand_in(&self) -> Option<&'static str> {
        (self.provider == StorageKind::Disk).then_some("files on disk")
    }

    /// The setting that the provider needs and that is empty.
    pub(crate) fn missing(&self) -> Option<&'static str> {
        let (name, value) = match self.provider {
            StorageKind::S3 | StorageKind::Gcs => ("bucket", &self.bucket),
            StorageKind::Disk => ("path", &self.path),
        };
        value.trim().is_empty().then_some(name)
    }
}

impl<'de> Deserialize<'de> for StorageConfig {
    /// Reads the fields, then checks that those the provider needs are there.
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        // The function that `remote = "Self"` derives, not this one.
        let section = Self::deserialize(deserializer)?;
        if let Some(name) = section.missing() {
            return Err(D::Error::missing_field(name));
        }
        if section.named.values().any(|named| !named.named.is_empty()) {
            return Err(D::Error::invalid_value(Unexpected::Map, &NAMED_INSIDE));
        }
        Ok(section)
    }
}

impl fmt::Debug for StorageConfig {
    /// Hides any credentials in the address.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self {
            provider,
            bucket,
            path,
            public_base_url,
            required,
            aws,
            gcp,
            path_style,
            named,
        } = self;
        f.debug_struct("StorageConfig")
            .field("provider", provider)
            .field("bucket", bucket)
            .field("path", path)
            .field("public_base_url", &redact_url(public_base_url))
            .field("required", required)
            .field("aws", aws)
            .field("gcp", gcp)
            .field("path_style", path_style)
            .field("named", named)
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{Config, Loader};

    fn load(vars: &[(&str, &str)]) -> Result<StorageConfig, String> {
        let loader = Loader::new("MYAPP").config_dir("does-not-exist");
        let config: Config = loader
            .vars(vars.iter().copied())
            .load()
            .map_err(|error| error.to_string())?;
        Ok(config.storage.unwrap())
    }

    #[test]
    fn a_setting_that_the_provider_needs_is_named() {
        for (provider, needed) in [("s3", "bucket"), ("gcs", "bucket"), ("disk", "path")] {
            let error = load(&[("MYAPP_STORAGE_PROVIDER", provider)]).unwrap_err();
            let expected = format!("missing setting `storage.{needed}`");
            assert!(error.starts_with(&expected), "{error}");
        }
        let error = load(&[("MYAPP_STORAGE_BUCKET", "notes")]).unwrap_err();
        assert!(
            error.starts_with("missing setting `storage.provider`"),
            "{error}"
        );
    }

    #[test]
    fn a_named_section_is_read_and_checked_like_the_main_one() {
        let main = [
            ("MYAPP_STORAGE_PROVIDER", "s3"),
            ("MYAPP_STORAGE_BUCKET", "notes"),
            ("MYAPP_STORAGE_NAMED_AVATARS_PROVIDER", "s3"),
        ];
        let error = load(&main).unwrap_err();
        assert!(
            error.starts_with("missing setting `storage.named.avatars.bucket`"),
            "{error}"
        );

        let more = [
            ("MYAPP_STORAGE_NAMED_AVATARS_BUCKET", "faces"),
            ("MYAPP_STORAGE_NAMED_AVATARS_PATH_STYLE", "true"),
        ];
        let section = load(&[&main[..], &more].concat()).unwrap();
        assert_eq!(section.named["avatars"].bucket, "faces");
        assert!(section.named["avatars"].path_style && !section.path_style);
        assert!(!section.required);
    }

    #[test]
    fn a_name_inside_a_name_is_refused() {
        let inner = r#"{"provider": "s3", "bucket": "a", "named": {"x": INNER}}"#;
        let json = |inside: &str| inner.replace("INNER", inside);
        let one = json(r#"{"provider": "s3", "bucket": "b"}"#);
        assert!(serde_json::from_str::<StorageConfig>(&one).is_ok());
        assert!(serde_json::from_str::<StorageConfig>(&json(&one)).is_err());
    }

    #[test]
    fn files_on_disk_are_a_stand_in_also_under_a_name() {
        let mut section = StorageConfig::new(StorageKind::S3);
        assert_eq!(section.stand_in(), None);
        let disk = StorageConfig::new(StorageKind::Disk);
        assert_eq!(disk.stand_in(), Some("files on disk"));
        section.named.insert("drafts".into(), disk);
        assert_eq!(section.stand_in(), Some("files on disk"));
    }
}
