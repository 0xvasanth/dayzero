//! Opening one bucket in S3, or in a store that speaks its protocol.

use aws_sdk_s3::Client;

use crate::clients::providers::aws::{endpoint, load, missing_limits};
use crate::clients::storage::StorageError;
use crate::clients::storage::s3::address::own_address;
use crate::config::{Config, StorageConfig};

/// One bucket in S3 or in a store that speaks its protocol. Clones share connections.
///
/// It implements [`StorageProvider`](crate::storage::StorageProvider), and adds what only S3
/// has.
///
/// ```no_run
/// use dayzero::config::{Config, StorageConfig, StorageKind};
/// use dayzero::storage::{S3, StorageError};
///
/// # async fn example() -> Result<(), StorageError> {
/// let mut section = StorageConfig::new(StorageKind::S3);
/// section.bucket = "reports".into();
/// let reports = S3::connect(&section, &Config::default()).await?;
/// reports.copy("2026/draft.pdf", "archive", "2026/q4.pdf").await?;
/// # Ok(())
/// # }
/// ```
#[derive(Clone)]
pub struct S3 {
    pub(super) client: Client,
    pub(super) bucket: String,
    /// Scheme and host of the store, without the bucket.
    pub(super) endpoint: String,
    pub(super) path_style: bool,
    pub(super) public_base_url: String,
}

impl S3 {
    /// Connect with the settings in `section` and, for what it leaves empty, those
    /// of the shared `aws` section. Without an access key in either, credentials come from the standard AWS
    /// chain: environment, profile, SSO, web identity, container or instance role.
    ///
    /// Nothing is sent to the store yet.
    pub async fn connect(section: &StorageConfig, config: &Config) -> Result<Self, StorageError> {
        let aws = config.aws.with(&section.aws);
        let loaded = load(&aws).await.map_err(|problem| {
            StorageError::InvalidConfig(format!("{problem}, in `aws` or in `storage.aws`"))
        })?;
        let mut builder = aws_sdk_s3::config::Builder::from(&loaded);
        builder.set_endpoint_url(endpoint(&aws));
        let builder = builder.force_path_style(section.path_style);
        let client = Client::from_conf(builder.build());
        Ok(Self::from_client(client, section, config))
    }

    /// Use an SDK client the app built. From the settings, only the bucket and what shapes the
    /// [public address](crate::storage::Storage::public_url) are used. If the client has no
    /// limit on how long an attempt may take, the usual limits are added. Its own limit stays, and
    /// what takes longer, such as a large upload or a copy, gets more time on top.
    pub fn from_client(client: Client, section: &StorageConfig, config: &Config) -> Self {
        let client = match missing_limits(client.config().timeout_config()) {
            Some(limits) => {
                Client::from_conf(client.config().to_builder().timeout_config(limits).build())
            }
            None => client,
        };
        let aws = config.aws.with(&section.aws);
        Self {
            client,
            bucket: section.bucket.clone(),
            endpoint: endpoint(&aws).unwrap_or_else(|| own_address(&aws.region)),
            path_style: section.path_style,
            public_base_url: section.public_base_url.clone(),
        }
    }

    /// The SDK client, for what is not covered here. Each attempt at a request may take 10
    /// seconds, unless the app built it with another limit; large uploads need a longer one.
    pub fn client(&self) -> &Client {
        &self.client
    }

    /// The name of the bucket.
    pub fn bucket(&self) -> &str {
        &self.bucket
    }

    pub(super) fn region(&self) -> &str {
        let region = self.client.config().region();
        region.map_or("us-east-1", |region| region.as_ref())
    }
}
