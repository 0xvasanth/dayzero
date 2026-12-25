//! Setting up logs and traces together.

use std::time::Duration;

use opentelemetry::trace::TracerProvider;
use opentelemetry_otlp::{Protocol, SpanExporter, WithExportConfig, WithHttpConfig};
use opentelemetry_sdk::{Resource, trace::SdkTracerProvider};
use tracing_subscriber::Layer;

use crate::config::{LogConfig, OtelConfig};
use crate::observability::log;
use crate::observability::otel::error::invalid;
use crate::observability::otel::settings::{
    headers, sampler, service_name, trace_filter, traces_url,
};
use crate::observability::otel::{TelemetryError, Traces, outgoing};

/// Set up logs and traces for the whole process. Use it in place of
/// [`log::init`](crate::log::init), once, at startup.
///
/// Logs are the same as with `log::init`. Spans that exist for the logs, such as the one
/// around each request, are also sent to the collector, and log lines carry the ID of their trace.
///
/// Spans are sent in the background. A collector that is slow or down never delays a
/// request: up to 2048 spans wait, and more are dropped. Failures are logged.
///
/// ```no_run
/// use dayzero::config::{LogConfig, OtelConfig};
/// use dayzero::otel;
/// use dayzero::runtime::{Shutdown, ShutdownTimings};
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let config = OtelConfig {
///     endpoint: Some("http://localhost:4318".into()),
///     service_name: "shop".into(),
///     ..Default::default()
/// };
/// let traces = otel::init(&LogConfig::default(), &config)?;
/// let shutdown = Shutdown::on_signal(ShutdownTimings::default())?;
/// // First, so that it runs last.
/// traces.flush_on(&shutdown);
/// # Ok(())
/// # }
/// ```
pub fn init(log: &LogConfig, otel: &OtelConfig) -> Result<Traces, TelemetryError> {
    let filter = trace_filter(&otel.level)?;
    let sampler = sampler(otel.sample_ratio)?;
    let headers = headers(&otel.headers)?;
    let timeout = Duration::from_secs(otel.timeout_secs.max(1));
    let endpoint = otel
        .endpoint
        .as_deref()
        .map(str::trim)
        .filter(|url| !url.is_empty());
    let Some(endpoint) = endpoint else {
        log::init(log)?;
        return Ok(Traces::new(None, timeout));
    };

    let exporter = SpanExporter::builder()
        .with_http()
        .with_endpoint(traces_url(endpoint)?)
        .with_protocol(Protocol::HttpBinary)
        .with_timeout(timeout)
        .with_headers(headers)
        .build()
        .map_err(|error| invalid("endpoint", error.to_string()))?;
    let resource = Resource::builder()
        .with_service_name(service_name(&otel.service_name))
        .build();
    let provider = SdkTracerProvider::builder()
        .with_batch_exporter(exporter)
        .with_sampler(sampler)
        .with_resource(resource)
        .build();
    let layer = tracing_opentelemetry::layer()
        .with_tracer(provider.tracer("dayzero"))
        .with_location(false)
        .with_threads(false)
        .with_filter(filter);
    log::init_with(log, layer.boxed())?;
    outgoing::activate();
    Ok(Traces::new(Some(provider), timeout))
}
