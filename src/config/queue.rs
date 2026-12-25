//! The `queue` section: where background jobs wait.

use serde::Deserialize;

use crate::config::checks::{name_or_empty, yes};
use crate::config::{AwsOverride, RedisConfig};

/// Where background jobs wait until they run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum QueueKind {
    /// Redis, with the feature `redis`.
    Redis,
    /// Amazon SQS, with the feature `sqs`.
    Sqs,
    /// Inside the program, for tests and first steps. Its jobs are gone when the program ends,
    /// and no other copy of the app sees them.
    Memory,
}

/// Settings for the queue of background jobs.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct QueueConfig {
    /// Where the jobs wait: `redis`, `sqs` or `memory`.
    pub provider: QueueKind,
    /// Starts the name of every queue, so that apps can share one Redis or AWS account. Letters,
    /// digits, `-` and `_`. Empty means the name of the app.
    #[serde(default, deserialize_with = "name_or_empty")]
    pub key_prefix: String,
    /// Whether the app refuses to start when the queue does not answer. Otherwise it only logs a
    /// warning.
    #[serde(default = "yes")]
    pub required: bool,
    /// A Redis for the jobs alone, instead of the one in the shared `redis` section.
    #[serde(default)]
    pub redis: Option<RedisConfig>,
    /// What is different for the jobs from the shared `aws` section.
    #[serde(default)]
    pub aws: AwsOverride,
}

impl QueueConfig {
    /// The settings of a queue in `provider`, with the default for everything else.
    pub fn new(provider: QueueKind) -> Self {
        Self {
            provider,
            key_prefix: String::new(),
            required: true,
            redis: None,
            aws: AwsOverride::default(),
        }
    }

    /// What these settings choose that production refuses, if anything. [`App`](crate::App) asks
    /// this at the start. An app with its own `main` asks it itself.
    pub fn stand_in(&self) -> Option<&'static str> {
        match self.provider {
            QueueKind::Memory => Some("a queue in memory"),
            QueueKind::Redis | QueueKind::Sqs => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(json: &str) -> Result<QueueConfig, serde_json::Error> {
        serde_json::from_str(json)
    }

    #[test]
    fn only_the_provider_has_to_be_named() {
        let read_back = read(r#"{"provider": "sqs"}"#).unwrap();
        assert_eq!(read_back, QueueConfig::new(QueueKind::Sqs));

        let error = read(r#"{"key_prefix": "notes"}"#).unwrap_err().to_string();
        assert!(error.contains("missing field `provider`"), "{error}");
    }

    /// Braces would break the way Redis Cluster places the keys of one job, and SQS allows
    /// nothing else in a name.
    #[test]
    fn a_key_prefix_that_no_provider_takes_is_refused() {
        for good in ["", "notes", "My_app-2"] {
            let json = format!(r#"{{"provider": "redis", "key_prefix": "{good}"}}"#);
            assert_eq!(read(&json).unwrap().key_prefix, good);
        }
        for bad in [" ", "my app", "a:b", "{a}", "ä"] {
            let json = format!(r#"{{"provider": "redis", "key_prefix": "{bad}"}}"#);
            assert!(read(&json).is_err(), "{bad:?} was accepted");
        }
    }

    #[test]
    fn only_memory_is_a_stand_in() {
        let stand_in = |provider| QueueConfig::new(provider).stand_in();
        assert_eq!(stand_in(QueueKind::Memory), Some("a queue in memory"));
        assert_eq!(stand_in(QueueKind::Redis), None);
        assert_eq!(stand_in(QueueKind::Sqs), None);
    }
}
