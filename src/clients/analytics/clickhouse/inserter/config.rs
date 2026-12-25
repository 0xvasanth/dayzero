//! When a batch is sent.

use serde::Deserialize;

use crate::clients::analytics::clickhouse::ClickHouseError;

/// When an [`Inserter`](crate::clickhouse::Inserter) sends its rows. Whichever limit is reached first counts.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct InserterConfig {
    /// Rows in a batch. 10 000 by default, at most 1 000 000.
    pub max_rows: usize,
    /// Bytes in a batch, measured roughly as the rows' size in JSON. 10 MiB by default, at
    /// most 1 GiB. No more than twice this much waits in memory at any time.
    pub max_bytes: usize,
    /// Milliseconds a row may wait for its batch to fill. 1000 by default.
    pub max_delay_ms: u64,
    /// Seconds to store what is left when closing. 3 by default. On shutdown, all inserters of
    /// a client together take at most three quarters of the time that is left for cleanup when
    /// the first one closes, so that time remains to save what failed.
    pub close_timeout_secs: u64,
}

impl Default for InserterConfig {
    fn default() -> Self {
        Self {
            max_rows: 10_000,
            max_bytes: 10 * 1024 * 1024,
            max_delay_ms: 1000,
            close_timeout_secs: 3,
        }
    }
}

impl InserterConfig {
    pub(super) fn check(&self) -> Result<(), ClickHouseError> {
        for (name, value, most) in [
            ("max_rows", self.max_rows as u64, 1_000_000),
            ("max_bytes", self.max_bytes as u64, 1 << 30),
            ("max_delay_ms", self.max_delay_ms, 86_400_000),
            ("close_timeout_secs", self.close_timeout_secs, 86_400),
        ] {
            if !(1..=most).contains(&value) {
                let message = format!("{name} must be from 1 to {most}");
                return Err(ClickHouseError::InvalidConfig(message));
            }
        }
        Ok(())
    }
}
