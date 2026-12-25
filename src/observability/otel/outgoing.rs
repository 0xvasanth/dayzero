//! Passing the trace on to other services.

use std::sync::{
    LazyLock,
    atomic::{AtomicBool, Ordering},
};

use opentelemetry::propagation::{Injector, TextMapPropagator};
use opentelemetry_sdk::propagation::TraceContextPropagator;
use tracing_opentelemetry::OpenTelemetrySpanExt;

pub(super) static PROPAGATOR: LazyLock<TraceContextPropagator> =
    LazyLock::new(TraceContextPropagator::new);
static ACTIVE: AtomicBool = AtomicBool::new(false);

pub(super) fn activate() {
    ACTIVE.store(true, Ordering::Relaxed);
}

/// Whether spans are being exported.
pub(crate) fn is_active() -> bool {
    ACTIVE.load(Ordering::Relaxed)
}

struct Headers(Vec<(String, String)>);

impl Injector for Headers {
    fn set(&mut self, key: &str, value: String) {
        // An empty `tracestate` says nothing.
        if !value.is_empty() {
            self.0.push((key.to_owned(), value));
        }
    }
}

/// The `traceparent` and `tracestate` headers that continue the current trace in another
/// service. Add them to outgoing requests and messages. Empty without a trace.
///
/// ```
/// for (name, value) in dayzero::otel::trace_headers() {
///     // request = request.header(name, value);
/// }
/// ```
pub fn trace_headers() -> Vec<(String, String)> {
    let mut headers = Headers(Vec::new());
    if is_active() {
        let context = tracing::Span::current().context();
        PROPAGATOR.inject_context(&context, &mut headers);
    }
    headers.0
}
