//! Continuing the caller's trace in the span of a request.

use http::{HeaderMap, Method, Request};
use opentelemetry::{
    KeyValue,
    propagation::{Extractor, TextMapPropagator},
    trace::{Status, TraceContextExt},
};
use tracing::Span;
use tracing_opentelemetry::OpenTelemetrySpanExt;

use crate::observability::otel::outgoing::PROPAGATOR;

struct Incoming<'a>(&'a HeaderMap);

impl Extractor for Incoming<'_> {
    fn get(&self, key: &str) -> Option<&str> {
        self.0.get(key)?.to_str().ok()
    }

    fn keys(&self) -> Vec<&str> {
        self.0.keys().map(|name| name.as_str()).collect()
    }
}

/// Describes the span of a request the way OpenTelemetry tools expect.
pub(crate) struct IncomingRequest {
    parent: opentelemetry::Context,
    attributes: [KeyValue; 2],
}

impl IncomingRequest {
    pub(crate) fn new<B>(request: &Request<B>) -> Self {
        // Extracted on its own, so that nothing of this thread's context leaks in.
        let root = opentelemetry::Context::new();
        Self {
            parent: PROPAGATOR.extract_with_context(&root, &Incoming(request.headers())),
            attributes: [
                KeyValue::new("http.request.method", request.method().to_string()),
                KeyValue::new("url.path", request.uri().path().to_owned()),
            ],
        }
    }

    /// Continue the caller's trace in `span`. Returns the trace and span ID.
    pub(crate) fn attach(self, span: &Span) -> Option<(String, String)> {
        span.set_parent(self.parent).ok()?;
        for attribute in self.attributes {
            span.set_attribute(attribute.key, attribute.value);
        }
        let context = span.context();
        let context = context.span().span_context().clone();
        context.is_valid().then(|| {
            (
                context.trace_id().to_string(),
                context.span_id().to_string(),
            )
        })
    }

    /// Record the outcome. The span is named after the method and the route, never the path.
    pub(crate) fn finish(span: &Span, method: &Method, route: Option<&str>, status: u16) {
        if let Some(route) = route {
            span.context()
                .span()
                .update_name(format!("{method} {route}"));
            span.set_attribute("http.route", route.to_owned());
        }
        span.set_attribute("http.response.status_code", i64::from(status));
        if status >= 500 {
            span.set_status(Status::error(""));
        }
    }
}

#[cfg(test)]
mod tests {
    use opentelemetry::trace::TracerProvider;
    use opentelemetry_sdk::trace::SdkTracerProvider;
    use tracing_subscriber::prelude::*;

    use super::*;

    const TRACE: &str = "4bf92f3577b34da6a3ce929d0e0e4736";

    /// The ids of a span for a request with this `traceparent` header.
    fn ids(traceparent: &str) -> (String, String) {
        let provider = SdkTracerProvider::builder().build();
        let layer = tracing_opentelemetry::layer().with_tracer(provider.tracer("test"));
        let subscriber = tracing_subscriber::registry().with(layer);
        tracing::subscriber::with_default(subscriber, || {
            let span = tracing::error_span!("http_request", otel.name = tracing::field::Empty);
            // No web framework has a body like this one.
            let request = Request::get("/orders/7").header("traceparent", traceparent);
            let request = request.body([0u8; 3]).unwrap();
            IncomingRequest::new(&request).attach(&span).unwrap()
        })
    }

    #[test]
    fn a_request_with_any_body_continues_the_trace_of_its_caller() {
        let parent = "00f067aa0ba902b7";
        let (trace, span) = ids(&format!("00-{TRACE}-{parent}-01"));
        assert_eq!(trace, TRACE);
        assert_ne!(span, parent, "the request is a span of its own");
        for broken in ["", "junk", &format!("00-{TRACE}-short-01")] {
            let (trace, _) = ids(broken);
            assert_ne!(trace, TRACE, "{broken}");
        }
    }
}
