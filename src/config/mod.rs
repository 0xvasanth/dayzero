//! The settings: one file per section, and how they are read.
//!
//! ```no_run
//! use dayzero::config::Config;
//!
//! // Reads config/base.yaml, then the file of the environment that NOTES_ENV names, then the
//! // variables that start with NOTES_, and DATABASE_URL, REDIS_URL and PORT.
//! let config = Config::load("notes")?;
//! println!("port {} in {}", config.server.port, config.environment);
//! # Ok::<(), dayzero::config::Error>(())
//! ```
//!
//! ```yaml
//! # config/base.yaml
//! server:
//!   port: 9000
//! database:
//!   url: postgres://localhost/notes
//! ```
//!
//! `NOTES_DATABASE_URL` is the variable for `url` in the section `database`. Passwords and keys
//! belong in variables: in production, one that stands in a file stops the start. A debug build
//! also takes variables from the file `.env` beside `config`. An app can do without the files:
//! [`Loader::without_files`]. See [`Loader`] for every rule, and for sections of your own.

mod app_name;
mod aws;
mod cache;
mod cdn;
pub(crate) mod checks;
pub(crate) mod clickhouse;
mod database;
mod email;
mod encryption;
mod environment;
mod gcp;
mod http;
pub(crate) mod jobs;
pub(crate) mod kafka;
pub(crate) mod loader;
mod log;
pub(crate) mod metrics;
pub(crate) mod otel;
mod own_sections;
mod queue;
pub(crate) mod redact;
mod redis;
mod secrets;
mod server;
mod storage;

pub use aws::{AwsConfig, AwsOverride};
pub use cache::{CacheConfig, CacheKind};
pub use cdn::{CdnConfig, CdnKind};
pub use clickhouse::ClickHouseConfig;
pub use database::DatabaseConfig;
pub use email::{EmailConfig, EmailKind};
pub use encryption::{EncryptionConfig, EncryptionKind};
pub use environment::Environment;
pub use gcp::{GcpConfig, GcpOverride};
pub use http::HttpConfig;
pub use jobs::JobsConfig;
pub use kafka::{KafkaConfig, KafkaSaslMechanism, KafkaSecurity, KafkaStart};
pub use loader::{Error, Loader, Mistake};
pub use log::{LogConfig, LogFormat};
pub use metrics::MetricsConfig;
pub use otel::OtelConfig;
#[doc(hidden)]
pub use own_sections::OwnSections;
pub use queue::{QueueConfig, QueueKind};
pub use redact::redact_url;
pub use redis::RedisConfig;
pub use server::ServerConfig;
pub use storage::{StorageConfig, StorageKind};

use serde::Deserialize;

/// Every section that dayzero knows. A service whose section is missing is left out.
///
/// The features do not change it, so a section whose feature is off is still read and
/// checked.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Config {
    /// Where the app runs, such as `production`.
    #[serde(skip)]
    pub environment: Environment,
    /// The app's own sections. Use [`section`](Self::section) to get one.
    // Public so that `Config { queue, ..Config::default() }` works outside this crate.
    #[doc(hidden)]
    #[serde(skip)]
    pub own: OwnSections,
    /// The web server.
    pub server: ServerConfig,
    /// Logs.
    pub log: LogConfig,
    /// Metrics.
    pub metrics: MetricsConfig,
    /// Traces.
    pub otel: OtelConfig,
    /// The app's database.
    pub database: Option<DatabaseConfig>,
    /// Redis, which the cache, the job queue and the rate limits share.
    pub redis: Option<RedisConfig>,
    /// Values kept for a while.
    pub cache: Option<CacheConfig>,
    /// Where background jobs wait.
    pub queue: Option<QueueConfig>,
    /// How background jobs are run.
    pub jobs: JobsConfig,
    /// Files.
    pub storage: Option<StorageConfig>,
    /// Email.
    pub email: Option<EmailConfig>,
    /// Encryption with a key that its provider keeps.
    pub encryption: Option<EncryptionConfig>,
    /// Content delivery: the caches near the users.
    pub cdn: Option<CdnConfig>,
    /// Kafka, for events that many services read.
    pub kafka: Option<KafkaConfig>,
    /// Analytics.
    pub clickhouse: Option<ClickHouseConfig>,
    /// Calls to other services over HTTP.
    pub http: HttpConfig,
    /// What every AWS service shares.
    pub aws: AwsConfig,
    /// What every Google Cloud service shares.
    pub gcp: GcpConfig,
}

impl Config {
    /// Read the settings of the app with this name, which also starts the names of its
    /// variables: `NOTES_` for `notes`, `MY_NOTES_` for `my-notes`.
    ///
    /// A debug build also reads variables from `.env`, as [`App::new`](crate::App::new) describes.
    ///
    /// Fails with every mistake in the files and variables at once.
    pub fn load(app: &str) -> Result<Self, Error> {
        let mut config = Loader::for_app(app).load_config()?;
        config.fill_in_name(app);
        Ok(config)
    }

    /// A section of the app's own, by the type that [`Loader::section`] was given.
    pub fn section<T: 'static>(&self) -> Option<&T> {
        self.own.get()
    }
}
