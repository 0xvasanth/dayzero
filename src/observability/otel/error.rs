//! Why traces could not be set up.

use crate::observability::log::InitError;

/// Why logs and traces could not be set up. Nothing was installed.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum TelemetryError {
    /// A trace setting cannot be used.
    #[error("invalid setting otel.{setting}: {reason}")]
    InvalidConfig {
        /// The setting's name in [`OtelConfig`](crate::config::OtelConfig).
        setting: &'static str,
        /// What is wrong with it.
        reason: String,
    },
    /// The logs could not be set up.
    #[error(transparent)]
    Log(#[from] InitError),
}

pub(super) fn invalid(setting: &'static str, reason: impl Into<String>) -> TelemetryError {
    TelemetryError::InvalidConfig {
        setting,
        reason: reason.into(),
    }
}
