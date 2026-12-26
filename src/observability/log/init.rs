//! Setting up the log for the whole process.

use std::io::{IsTerminal, stdout};

use crate::config::{LogConfig, LogFormat};
use tracing::{Subscriber, level_filters::LevelFilter};
use tracing_subscriber::prelude::*;
use tracing_subscriber::registry::LookupSpan;
use tracing_subscriber::util::TryInitError;
use tracing_subscriber::{EnvFilter, Layer, fmt};

use crate::observability::log::CloudJsonLayer;

const ENV_VAR: &str = "RUST_LOG";
const SETTING: &str = "log.level";
/// Set to anything, it switches colours off: <https://no-color.org>.
const NO_COLOR: &str = "NO_COLOR";

/// Why logging could not be set up.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum InitError {
    /// The level or filter could not be used. Nothing was installed.
    #[error("invalid log filter `{filter}` in {origin}: {reason}")]
    InvalidFilter {
        /// Where the filter came from: `RUST_LOG` or `log.level`.
        origin: &'static str,
        /// The rejected filter.
        filter: String,
        /// What is wrong with it.
        reason: String,
    },
    /// This process already has a logger, from an earlier call or another library.
    #[error("logging is already set up in this process")]
    AlreadyInitialized(#[source] TryInitError),
}

/// Sets up logging to stdout for the whole process. Call it once, at startup.
///
/// The filter is `config.level`, unless `RUST_LOG` is set and not empty.
/// The pretty format has colours in a terminal, unless `NO_COLOR` is set.
///
/// An empty `config.format` counts as pretty here, because this function does not know the
/// environment. In a [`Config`](crate::config::Config) that was loaded it is filled in, and
/// [`LogFormat::usual_in`] does the same for settings of your own.
///
/// In `config.level`, a word on its own must be a level. To filter one target,
/// write `my_app=debug`. `RUST_LOG` also accepts a bare target name, as usual.
pub fn init(config: &LogConfig) -> Result<(), InitError> {
    install(filter(&config.level)?, config)
}

/// Like [`init`], for an app that only has to say why it does not start. That can be the filter,
/// so none is read, and errors are logged.
pub(crate) fn init_for_errors(config: &LogConfig) -> Result<(), InitError> {
    install(EnvFilter::new("error"), config)
}

fn install(filter: EnvFilter, config: &LogConfig) -> Result<(), InitError> {
    let registry = tracing_subscriber::registry().with(filter);
    let installed = registry.with(output(config)).try_init();
    installed.map_err(InitError::AlreadyInitialized)
}

/// For tests: `cargo test` shows the logs only of a test that failed. The first call counts for
/// the whole process.
pub(crate) fn init_in_test(config: &LogConfig) -> Result<(), InitError> {
    let registry = tracing_subscriber::registry().with(filter(&config.level)?);
    let output = fmt::layer().with_test_writer().with_ansi(has_colours());
    registry.with(output).try_init().ok();
    Ok(())
}

type BoxedLayer<S> = Box<dyn Layer<S> + Send + Sync>;

/// Like [`init`], with a layer for traces that is not subject to the level of the logs.
#[cfg(feature = "otel")]
pub(crate) fn init_with(
    config: &LogConfig,
    traces: BoxedLayer<tracing_subscriber::Registry>,
) -> Result<(), InitError> {
    let logs = output(config).with_filter(filter(&config.level)?);
    let registry = tracing_subscriber::registry().with(traces).with(logs);
    registry.try_init().map_err(InitError::AlreadyInitialized)
}

/// The layer that writes the configured format.
fn output<S>(config: &LogConfig) -> BoxedLayer<S>
where
    S: Subscriber + for<'a> LookupSpan<'a> + Send + Sync,
{
    match config.format.unwrap_or(LogFormat::Pretty) {
        LogFormat::Pretty => fmt::layer().with_ansi(has_colours()).boxed(),
        LogFormat::Json => {
            let mut layer = CloudJsonLayer::default();
            if let Some(project) = config.gcp_project.as_deref().filter(|p| !p.is_empty()) {
                layer = layer.with_project(project);
            }
            layer.boxed()
        }
    }
}

/// Colours are for a person at a terminal. In a file they would only be codes between the words.
fn has_colours() -> bool {
    let is_unwanted = std::env::var_os(NO_COLOR).is_some_and(|value| !value.is_empty());
    stdout().is_terminal() && !is_unwanted
}

/// The filter to use: `RUST_LOG` if it is set and not blank, else `level`.
fn filter(level: &str) -> Result<EnvFilter, InitError> {
    if let Some(value) = std::env::var_os(ENV_VAR) {
        let Some(value) = value.to_str() else {
            let filter = value.to_string_lossy().into_owned();
            return Err(invalid(ENV_VAR, &filter, "it is not valid UTF-8"));
        };
        if !value.trim().is_empty() {
            return parse(value).map_err(|reason| invalid(ENV_VAR, value, reason));
        }
    }

    parse_setting(level).map_err(|reason| invalid(SETTING, level, reason))
}

/// Parse a filter from the settings, or say what is wrong with it.
pub(crate) fn parse_setting(level: &str) -> Result<EnvFilter, String> {
    // A misspelled level parses as the name of a target, which would silence
    // everything else without a word.
    let typo = parts(level)
        .find(|part| !part.contains(['=', '[']) && part.parse::<LevelFilter>().is_err());
    if let Some(part) = typo {
        return Err(format!(
            "`{part}` is not a level; use error, warn, info, debug, trace or off, \
             or `{part}=debug` for a target"
        ));
    }
    parse(level)
}

fn parse(filter: &str) -> Result<EnvFilter, String> {
    // Spaces after commas would otherwise become part of the target name.
    let cleaned = parts(filter).collect::<Vec<_>>().join(",");
    if cleaned.is_empty() {
        return Err("it is empty".into());
    }
    EnvFilter::try_new(cleaned).map_err(|error| error.to_string())
}

fn parts(filter: &str) -> impl Iterator<Item = &str> {
    filter
        .split(',')
        .map(str::trim)
        .filter(|part| !part.is_empty())
}

fn invalid(origin: &'static str, filter: &str, reason: impl Into<String>) -> InitError {
    InitError::InvalidFilter {
        origin,
        filter: filter.into(),
        reason: reason.into(),
    }
}
