//! How long an app takes to stop.

use std::time::Duration;

use crate::config::Config;

/// How long each stage of shutdown may take.
///
/// `App` takes them from the section `server` of the settings. An app that keeps its own `main`
/// does the same with `ShutdownTimings::from(&config)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShutdownTimings {
    /// How long to keep accepting requests after readiness turns off.
    pub drain_delay: Duration,
    /// How long in-flight requests and background tasks together may take to finish.
    pub grace_period: Duration,
    /// How long all cleanup hooks together may take.
    pub cleanup_timeout: Duration,
}

impl Default for ShutdownTimings {
    fn default() -> Self {
        Self {
            drain_delay: Duration::from_secs(5),
            grace_period: Duration::from_secs(30),
            cleanup_timeout: Duration::from_secs(5),
        }
    }
}

impl From<&Config> for ShutdownTimings {
    fn from(config: &Config) -> Self {
        let drain_delay = match config.server.drain_secs {
            Some(secs) => Duration::from_secs(secs),
            // No load balancer has to notice.
            None if !config.environment.is_production() => Duration::ZERO,
            None => Self::default().drain_delay,
        };
        Self {
            drain_delay,
            grace_period: Duration::from_secs(config.server.grace_secs),
            cleanup_timeout: Duration::from_secs(config.server.cleanup_secs),
        }
    }
}
