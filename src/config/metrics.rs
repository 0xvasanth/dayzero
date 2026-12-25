//! The `metrics` section.

use serde::Deserialize;
use serde::de::{Deserializer, Error as _, Unexpected};

/// Settings for metrics.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default)]
pub struct MetricsConfig {
    /// Upper bounds, in seconds, of the buckets for histograms whose name ends in
    /// `_seconds`. Must be ascending. Each adds one series per combination of labels.
    #[serde(deserialize_with = "ascending")]
    pub buckets: Vec<f64>,
}

impl Default for MetricsConfig {
    /// From 5 milliseconds to 10 seconds, the usual choice for web requests.
    fn default() -> Self {
        Self {
            buckets: vec![
                0.005, 0.01, 0.025, 0.05, 0.1, 0.25, 0.5, 1.0, 2.5, 5.0, 10.0,
            ],
        }
    }
}

/// Whether `buckets` can be used as they are.
pub(crate) fn is_ascending(buckets: &[f64]) -> bool {
    !buckets.is_empty()
        && buckets.is_sorted_by(|a, b| a < b)
        && buckets.iter().all(|bucket| bucket.is_finite())
}

fn ascending<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<f64>, D::Error> {
    let buckets = Vec::deserialize(deserializer)?;
    if !is_ascending(&buckets) {
        return Err(D::Error::invalid_value(
            Unexpected::Other("other numbers"),
            &"a list of numbers in ascending order",
        ));
    }
    Ok(buckets)
}

#[cfg(test)]
mod tests {
    use crate::config::{Config, Loader};

    #[test]
    fn values_that_cannot_work_stop_the_start() {
        let load = |name, value| Loader::new("APP").vars([(name, value)]).load::<Config>();
        let config = load("APP_METRICS_BUCKETS", "0.1,1,10").unwrap();
        assert_eq!(config.metrics.buckets, [0.1, 1.0, 10.0]);
        for (name, value) in [
            ("APP_METRICS_BUCKETS", "1,0.1"),
            ("APP_METRICS_BUCKETS", "1,1"),
        ] {
            assert!(load(name, value).is_err(), "{name} {value}");
        }
    }
}
