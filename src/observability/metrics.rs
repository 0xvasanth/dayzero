//! Counting what happens, in the format that Prometheus reads.
//!
//! An [`App`](crate::App) counts its requests and its failed jobs by itself, with every count that
//! the app adds. It does not show them to anybody until it has an address for them, because they
//! name the app's routes and say how much they are used. So the app adds that address, and says who
//! may read it:
//!
//! ```
//! use dayzero::prelude::*;
//! use dayzero::server::middleware::metrics_routes;
//!
//! // `GET /metrics`
//! let app = App::new("notes").routes(metrics_routes(Access::needs("metrics:read")));
//! ```
//!
//! Each copy of the app counts for itself, so let Prometheus read all of them. Jobs that failed are
//! in `jobs_failed_total` of the copy that ran them. If that is one with the command `work`, it takes
//! no other requests, and still answers at this address on its `server.port`, with the same access
//! rule and layers. So does every route of yours that asks for [`State<Metrics>`](Metrics), but none
//! that is written directly in Axum or Actix.

use std::{
    fmt,
    sync::{Mutex, MutexGuard, PoisonError},
    thread,
    time::Duration,
};

use metrics_exporter_prometheus::{Matcher, PrometheusBuilder, PrometheusHandle};

use crate::config::MetricsConfig;
use crate::config::metrics::is_ascending;

/// How often recorded values are folded into their buckets. Until then each one is kept.
const UPKEEP: Duration = Duration::from_secs(5);

/// Why metrics could not be set up.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum MetricsError {
    /// The settings cannot be used. Nothing was installed.
    #[error("invalid metrics settings: {0}")]
    InvalidConfig(String),
    /// This process already has a recorder, from an earlier call or another library.
    #[error("metrics are already set up in this process")]
    AlreadyInitialized,
    /// The thread that keeps memory in check could not start.
    #[error("could not start the metrics thread: {0}")]
    Thread(String),
}

static INSTALLED: Mutex<Option<Metrics>> = Mutex::new(None);

/// A panic in between leaves nothing half done, so a poisoned lock is as good as any.
fn lock() -> MutexGuard<'static, Option<Metrics>> {
    INSTALLED.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The metrics of this process, in Prometheus format. Clones share them.
///
/// Record your own with the macros of the [`metrics`](https://docs.rs/metrics) crate, in
/// the version this crate uses, 0.25. Give labels only values from a small fixed set: each
/// new combination takes memory for as long as the process runs.
///
/// Histograms whose name ends in `_seconds` have buckets. Others are summaries, with
/// quantiles over the last two minutes.
///
/// ```
/// use dayzero::config::MetricsConfig;
/// use dayzero::metrics::Metrics;
///
/// let metrics = Metrics::install(&MetricsConfig::default())?;
/// metrics::counter!("orders_total", "plan" => "free").increment(1);
/// assert!(metrics.render().contains("orders_total{plan=\"free\"} 1"));
/// # Ok::<(), dayzero::metrics::MetricsError>(())
/// ```
#[derive(Clone)]
pub struct Metrics {
    handle: PrometheusHandle,
}

impl Metrics {
    /// Start collecting. [`App`](crate::App) does this by itself, so only an app that keeps its own
    /// `main` calls it: once, at startup, because what is recorded earlier is lost. In front of an
    /// `App` it would take the metrics away from it, and an address for them would stop the start.
    pub fn install(config: &MetricsConfig) -> Result<Self, MetricsError> {
        if !is_ascending(&config.buckets) {
            let message = "buckets must be a list of numbers in ascending order";
            return Err(MetricsError::InvalidConfig(message.into()));
        }
        let recorder = PrometheusBuilder::new()
            .set_buckets_for_metric(Matcher::Suffix("_seconds".into()), &config.buckets)
            .map_err(|error| MetricsError::InvalidConfig(format!("buckets: {error}")))?
            .build_recorder();
        let handle = recorder.handle();
        metrics::set_global_recorder(recorder).map_err(|_| MetricsError::AlreadyInitialized)?;
        Self::from_handle(handle)
    }

    /// The metrics that `App` started, which are the same for every app in this process.
    pub(crate) fn installed() -> Option<Self> {
        lock().clone()
    }

    /// Install them for the first app of this process. One that has set up a recorder of its own
    /// keeps it.
    pub(crate) fn install_once(config: &MetricsConfig) -> Result<(), MetricsError> {
        let mut installed = lock();
        if installed.is_none() {
            *installed = match Self::install(config) {
                Err(MetricsError::AlreadyInitialized) => None,
                other => Some(other?),
            };
        }
        Ok(())
    }

    /// Use a recorder that the app built and installed itself, for what
    /// [`MetricsConfig`] has no setting for.
    pub fn from_handle(handle: PrometheusHandle) -> Result<Self, MetricsError> {
        let upkeep = handle.clone();
        // A thread rather than a task, so that a busy runtime cannot delay it and it
        // works without one. It costs next to nothing and ends with the process.
        thread::Builder::new()
            .name("metrics-upkeep".into())
            .spawn(move || {
                loop {
                    thread::sleep(UPKEEP);
                    upkeep.run_upkeep();
                }
            })
            .map_err(|error| MetricsError::Thread(error.to_string()))?;
        Ok(Self { handle })
    }

    /// The underlying handle.
    pub fn handle(&self) -> &PrometheusHandle {
        &self.handle
    }

    /// All metrics as text.
    pub fn render(&self) -> String {
        self.handle.render()
    }
}

impl fmt::Debug for Metrics {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Metrics").finish_non_exhaustive()
    }
}
