//! Starts logs, metrics and traces, as the settings say.

use crate::config::Config;
use crate::observability::log::InitError;
use crate::runtime::Shutdown;
use crate::{Error, Result};

/// Start everything that is built in. What is still waiting at the end is sent on `shutdown`.
///
/// Logs and metrics belong to the whole process. Those that the program has already set up stay
/// as they are, so an app can bring its own, and tests can start one app after the other.
pub(crate) fn start(config: &Config, shutdown: &Shutdown) -> Result<()> {
    logs_and_traces(config, shutdown)?;
    #[cfg(feature = "metrics")]
    crate::metrics::Metrics::install_once(&config.metrics)
        .map_err(|error| Error::start(error.to_string()))?;
    #[cfg(not(feature = "metrics"))]
    if config.metrics != crate::config::MetricsConfig::default() {
        tracing::warn!(
            "the settings have a section `metrics`, but dayzero was built without its feature, so \
             nothing is measured: add `metrics`"
        );
    }
    Ok(())
}

#[cfg(feature = "otel")]
fn logs_and_traces(config: &Config, shutdown: &Shutdown) -> Result<()> {
    use crate::observability::otel::{TelemetryError, init};

    match init(&config.log, &config.otel) {
        Ok(traces) => traces.flush_on(shutdown),
        Err(TelemetryError::Log(InitError::AlreadyInitialized(_))) => {
            let endpoint = config.otel.endpoint.as_deref().unwrap_or_default();
            if !endpoint.trim().is_empty() {
                tracing::warn!(
                    "the settings have an `otel.endpoint`, but a log was set up before, so no \
                     traces are sent. If the program does that itself, leave the log to dayzero"
                );
            }
        }
        Err(error) => return Err(Error::start(error.to_string())),
    }
    Ok(())
}

#[cfg(not(feature = "otel"))]
fn logs_and_traces(config: &Config, _: &Shutdown) -> Result<()> {
    match crate::observability::log::init(&config.log) {
        Ok(()) | Err(InitError::AlreadyInitialized(_)) => {}
        Err(error) => return Err(Error::start(error.to_string())),
    }
    if config.otel.endpoint.is_some() {
        tracing::warn!(
            "the settings have an `otel.endpoint`, but dayzero was built without its feature, so no \
             traces are sent: add `otel`"
        );
    }
    Ok(())
}
