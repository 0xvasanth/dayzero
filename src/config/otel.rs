//! The `otel` section.

use std::fmt;

use serde::Deserialize;
use serde::de::{Deserializer, Error as _, Unexpected};

use crate::config::checks::at_least_one;
use crate::config::redact::{redact_secret, redact_url};

/// Settings for traces.
#[derive(Clone, PartialEq, Deserialize)]
#[serde(default)]
pub struct OtelConfig {
    /// Where the collector takes OTLP over HTTP, such as `http://localhost:4318`.
    /// `/v1/traces` is added if it is missing. Without this, there are only logs.
    pub endpoint: Option<String>,
    /// Name of this service in the traces. If blank, the name of the app that `App::new` or
    /// `Config::load` got, or else the name of the program.
    pub service_name: String,
    /// Share of traces to send, from 0 to 1. A request that comes with a trace follows the
    /// decision of its caller, so that no trace is cut in half.
    #[serde(deserialize_with = "share")]
    pub sample_ratio: f64,
    /// Which spans and events to send, such as `info,my_app=debug`. Apart from the level
    /// of the logs.
    pub level: String,
    /// Extra headers for the collector, such as `x-api-key=abc,x-team=core`.
    pub headers: String,
    /// Seconds that sending one batch, or flushing at shutdown, may take. At least 1.
    #[serde(deserialize_with = "at_least_one")]
    pub timeout_secs: u64,
}

impl Default for OtelConfig {
    /// No endpoint, every trace, level `info` and 5 seconds.
    fn default() -> Self {
        Self {
            endpoint: None,
            service_name: String::new(),
            sample_ratio: 1.0,
            level: "info".into(),
            headers: String::new(),
            timeout_secs: 5,
        }
    }
}

impl fmt::Debug for OtelConfig {
    /// Hides the headers, which usually hold a key.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self {
            endpoint,
            service_name,
            sample_ratio,
            level,
            headers,
            timeout_secs,
        } = self;
        f.debug_struct("OtelConfig")
            .field("endpoint", &endpoint.as_deref().map(redact_url))
            .field("service_name", service_name)
            .field("sample_ratio", sample_ratio)
            .field("level", level)
            .field("headers", &redact_secret(headers))
            .field("timeout_secs", timeout_secs)
            .finish()
    }
}

/// Whether `ratio` is a share, which a number that is not a number never is.
pub(crate) fn is_share(ratio: f64) -> bool {
    (0.0..=1.0).contains(&ratio)
}

fn share<'de, D: Deserializer<'de>>(deserializer: D) -> Result<f64, D::Error> {
    let ratio = f64::deserialize(deserializer)?;
    if !is_share(ratio) {
        return Err(D::Error::invalid_value(
            Unexpected::Float(ratio),
            &"a number from 0 to 1",
        ));
    }
    Ok(ratio)
}

#[cfg(test)]
mod tests {
    use crate::config::{Config, Loader};

    #[test]
    fn values_that_cannot_work_stop_the_start() {
        let load = |name, value| Loader::new("APP").vars([(name, value)]).load::<Config>();
        let config = load("APP_OTEL_SAMPLE_RATIO", "0.25").unwrap();
        assert_eq!(config.otel.sample_ratio, 0.25);
        for (name, value) in [
            ("APP_OTEL_SAMPLE_RATIO", "1.1"),
            ("APP_OTEL_SAMPLE_RATIO", "NaN"),
            ("APP_OTEL_TIMEOUT_SECS", "0"),
        ] {
            assert!(load(name, value).is_err(), "{name} {value}");
        }
    }
}
