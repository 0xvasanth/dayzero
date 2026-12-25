//! The `jobs` section: how background jobs are run, wherever they wait.

use serde::Deserialize;

use crate::config::checks::at_least_one;

/// SQS lends nobody a job for more than 12 hours, and refuses a request that asks for more.
pub(crate) const LONGEST_SQS_LEASE_SECS: u64 = 12 * 60 * 60;

/// Settings for running background jobs.
///
/// With the defaults, a job that keeps failing is tried 13 times in about an hour.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct JobsConfig {
    /// How many jobs of one name run at the same time in this copy of the app. At least 1.
    #[serde(deserialize_with = "at_least_one")]
    pub concurrency: usize,
    /// How often a job is tried before it moves to the failed jobs. At least 1.
    #[serde(deserialize_with = "at_least_one")]
    pub tries: u32,
    /// Seconds to wait before the second try. Every further pause is twice as long.
    pub first_pause_secs: u64,
    /// The longest pause between two tries, in seconds, the first one included. 0 means no pause.
    pub longest_pause_secs: u64,
    /// Seconds until another copy of the app may start the job of one that died. A program that
    /// is alive keeps renewing this, so a long job is left alone. At least 1, and at most 43200,
    /// which is 12 hours, if the jobs wait in SQS.
    #[serde(deserialize_with = "at_least_one")]
    pub lease_secs: u64,
}

impl Default for JobsConfig {
    fn default() -> Self {
        Self {
            concurrency: 10,
            tries: 13,
            first_pause_secs: 5,
            longest_pause_secs: 15 * 60,
            // Leaves another copy 15 seconds to notice, so that a job starts again within a
            // minute.
            lease_secs: 45,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What the documentation promises.
    #[test]
    fn the_defaults_cover_about_an_hour() {
        let config = JobsConfig::default();
        let pauses = (1..config.tries).map(|failures| {
            let doubled = config.first_pause_secs * 2_u64.pow(failures - 1);
            doubled.min(config.longest_pause_secs)
        });
        // Each pause is cut by a random amount of up to half, so a quarter on average.
        let minutes = pauses.sum::<u64>() * 3 / 4 / 60;
        assert!((55..=65).contains(&minutes), "{minutes} minutes");
        assert!(
            config.lease_secs <= 45,
            "too long to start again in a minute"
        );
    }
}
