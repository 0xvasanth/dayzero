//! Google Cloud Storage: one bucket, and what only Google has.

use std::time::Duration;

use crate::clients::providers::gcp::{Gcp, GcpError, encode, scopes};
use crate::clients::storage::StorageError;
use crate::clients::storage::gcs::Conditions;
use crate::config::{Config, StorageConfig};

/// The slowest transfer to allow for, in bytes per second.
const MIN_RATE: u64 = 64 * 1024;

/// A client for Cloud Storage.
///
/// It implements [`StorageProvider`](crate::storage::StorageProvider) for the one bucket that
/// the settings, or [`in_bucket`](Self::in_bucket), chose. Its own methods take the bucket on
/// every call and add what only Google has, such as [`Conditions`] and metadata.
/// Every upload and download is compared with its CRC32C checksum.
#[derive(Clone)]
pub struct Gcs {
    pub(super) gcp: Gcp,
    pub(super) conditions: Conditions,
    /// Empty until one is chosen.
    pub(super) bucket: String,
    pub(super) public_base_url: String,
}

impl Gcs {
    /// Use a Google client you have. Choose a bucket with [`in_bucket`](Self::in_bucket), or
    /// name one on every call.
    ///
    /// ```no_run
    /// # use dayzero::gcp::Gcp;
    /// # use dayzero::storage::{Gcs, Storage};
    /// # fn example(gcp: Gcp) {
    /// let files = Storage::new(Gcs::new(&gcp).in_bucket("notes"));
    /// # }
    /// ```
    pub fn new(gcp: &Gcp) -> Self {
        Self {
            gcp: gcp.with_scopes([scopes::STORAGE]),
            conditions: Conditions::default(),
            bucket: String::new(),
            public_base_url: String::new(),
        }
    }

    /// Connect to the bucket in `section` with its settings and, for what it leaves empty, those
    /// of the shared `gcp` section. Nothing is sent yet.
    pub async fn connect(section: &StorageConfig, config: &Config) -> Result<Self, StorageError> {
        let gcp = Gcp::connect(&config.gcp.with(&section.gcp))
            .await
            .map_err(|error| StorageError::InvalidConfig(error.to_string()))?;
        Ok(Self {
            public_base_url: section.public_base_url.clone(),
            ..Self::new(&gcp).in_bucket(&section.bucket)
        })
    }

    /// The same client for the files in this bucket, to use as a
    /// [`Storage`](crate::storage::Storage).
    pub fn in_bucket(&self, bucket: impl Into<String>) -> Self {
        Self {
            bucket: bucket.into(),
            ..self.clone()
        }
    }

    /// A client whose calls act only under these conditions. When one does not hold, the
    /// error is [`is_condition_failed`](GcpError::is_condition_failed).
    ///
    /// ```no_run
    /// # use dayzero::gcp::GcpError;
    /// # use dayzero::storage::{Gcs, gcs::Conditions};
    /// # async fn example(storage: Gcs) -> Result<(), GcpError> {
    /// // Replace a file only if nobody else changed it since we read it.
    /// let info = storage.object_info("app", "state.json").await?;
    /// let unchanged = Conditions { if_generation: Some(info.generation), ..Default::default() };
    /// storage.when(unchanged).put_object("app", "state.json", "{}", "application/json").await?;
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// If the reply to a write is lost, the write is repeated, and its own first success
    /// then makes the condition fail. Look at the object before concluding that somebody
    /// else changed it.
    pub fn when(&self, conditions: Conditions) -> Self {
        Self {
            conditions,
            ..self.clone()
        }
    }

    pub(super) fn no_conditions(&self) -> Result<(), GcpError> {
        if self.conditions == Conditions::default() {
            return Ok(());
        }
        Err(GcpError::InvalidInput(
            "conditions do not apply to listing and signing".into(),
        ))
    }

    /// `api` is `storage`, or `upload/storage` for uploads.
    pub(super) fn bucket_url(&self, api: &str, bucket: &str) -> String {
        let base = &self.gcp.config.storage_url;
        format!("{base}/{api}/v1/b/{}/o", encode(bucket, ""))
    }

    pub(super) fn object_url(&self, bucket: &str, key: &str) -> String {
        format!("{}/{}", self.bucket_url("storage", bucket), encode(key, ""))
    }

    /// Time limit for moving `size` bytes.
    pub(super) fn transfer_time(&self, size: usize) -> Duration {
        let extra = Duration::from_secs(size as u64 / MIN_RATE);
        Duration::from_secs(self.gcp.config.http.timeout_secs).saturating_add(extra)
    }
}

/// Check the names and describe the call for errors.
pub(super) fn operation(verb: &str, bucket: &str, key: &str) -> Result<String, GcpError> {
    check_bucket(bucket)?;
    if matches!(key, "" | "." | "..") || key.len() > 1024 || key.contains(['\r', '\n']) {
        return Err(GcpError::InvalidInput(
            "a key must have 1 to 1024 bytes, no line breaks, and not be . or ..".into(),
        ));
    }
    Ok(format!("{verb} '{bucket}/{key}'"))
}

pub(super) fn check_bucket(bucket: &str) -> Result<(), GcpError> {
    let allowed =
        |byte: u8| byte.is_ascii_lowercase() || byte.is_ascii_digit() || b"-_.".contains(&byte);
    if bucket.len() < 3 || !bucket.bytes().all(allowed) || bucket.contains("..") {
        return Err(GcpError::InvalidInput("not a bucket name".into()));
    }
    Ok(())
}
