//! Helpers shared by the test files.
#![allow(dead_code)]

use dayzero::config::{
    AwsConfig, DatabaseConfig, Error, JobsConfig, Loader, LogConfig, Mistake, QueueConfig,
    RedisConfig, ServerConfig, StorageConfig,
};
use serde::Deserialize;
use tempfile::TempDir;

/// Every shared section, plus sections and fields only the app knows.
#[derive(Debug, Deserialize)]
pub struct App {
    #[serde(default)]
    pub log: LogConfig,
    #[serde(default)]
    pub server: ServerConfig,
    pub database: DatabaseConfig,
    #[serde(default)]
    pub redis: RedisConfig,
    pub queue: Option<QueueConfig>,
    #[serde(default)]
    pub jobs: JobsConfig,
    #[serde(default)]
    pub aws: AwsConfig,
    pub storage: Option<StorageConfig>,
    #[serde(default)]
    pub jwt: Jwt,
    pub signing_secret: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct Jwt {
    pub signing_key: String,
    pub access_token_expiry_minutes: u32,
    pub audiences: Vec<String>,
}

/// A storage that is complete, for tests of its other settings.
pub const DISK: (&str, &str) = ("MYAPP_STORAGE_PROVIDER", "disk");
pub const FOLDER: (&str, &str) = ("MYAPP_STORAGE_PATH", "files");

pub const DB: (&str, &str) = ("DATABASE_URL", "postgres://u:p@localhost/db");

/// The one mistake in `error`.
pub fn only(error: &Error) -> &Mistake {
    let [mistake] = error.mistakes() else {
        panic!("not one mistake: {error}")
    };
    mistake
}

/// A loader that sees only these variables and no files. Without a name for the environment,
/// the rules of production apply.
pub fn env<const N: usize>(vars: [(&str, &str); N]) -> Loader {
    Loader::new("MYAPP").config_dir("does-not-exist").vars(vars)
}

/// Writes settings files and returns their directory.
pub fn files<const N: usize>(files: [(&str, &str); N]) -> TempDir {
    let dir = tempfile::tempdir().unwrap();
    for (name, text) in files {
        std::fs::write(dir.path().join(name), text).unwrap();
    }
    dir
}
