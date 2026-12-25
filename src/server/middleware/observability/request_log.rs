//! A log line when a request arrives and one when it is answered.

use std::time::Instant;

use http::{HeaderMap, HeaderName, header};
use tracing::field::Empty;
use tracing::{Instrument, Span};

use crate::context::RequestId;
#[cfg(feature = "otel")]
use crate::observability::otel::{IncomingRequest, is_active};
use crate::server::middleware::observability::trace_id::trace_context;
use crate::server::middleware::{HEALTH, Layer, Next, READY};
use crate::server::routes::{MatchedRoute, Request, Response};

/// Log each request when it arrives and when its answer is ready.
///
/// The request is handled inside a span named `http_request`, so every line that is written
/// meanwhile carries the request id, the method, the path and the trace, and the caller once it
/// is known. The route, the status and the duration follow with the answer.
///
/// Query strings are logged only with `log_query`, since they can carry tokens. Paths are
/// logged, so secrets should not be put in them. Health probes are not logged at all.
///
/// `trace_id` comes from `x-cloud-trace-context`, then `traceparent`, then the request id if
/// that is a UUID. When traces are sent, the span continues the trace in `traceparent`, and
/// `trace_id` and `span_id` are those of the sent span.
pub(in crate::server::middleware) fn request_log(log_query: bool) -> Layer {
    Layer::from_fn("request_log", move |request: Request, next| async move {
        if [HEALTH, READY].contains(&request.uri().path()) {
            return next.run(request).await;
        }
        let span = span(&request, log_query);
        log(request, next).instrument(span).await
    })
}

async fn log(request: Request, next: Next) -> Response {
    tracing::info!("request received");
    let method = request.method().clone();
    let route = request.extensions().get::<MatchedRoute>().cloned();
    let start = Instant::now();
    let response = next.run(request).await;
    let status = response.status().as_u16();
    let latency_ms = start.elapsed().as_secs_f64() * 1000.0;

    let span = Span::current();
    let route = route.as_ref().and_then(MatchedRoute::path);
    span.record("route", route)
        .record("status", status)
        .record("latency_ms", latency_ms);
    #[cfg(feature = "otel")]
    if is_active() {
        IncomingRequest::finish(&span, &method, route, status);
    }
    #[cfg(not(feature = "otel"))]
    let _ = method;
    tracing::info!(status, latency_ms, "request completed");
    response
}

/// At error level, so that a filter such as `warn` keeps the span, and with it the request id on
/// the warnings and errors that are still logged. Fields that stay empty are not written.
fn span(request: &Request, log_query: bool) -> Span {
    let headers = request.headers();
    let id = request.extensions().get::<RequestId>();
    let id = id.map(|RequestId(id)| id.as_str());
    #[cfg(feature = "otel")]
    let is_traced = is_active();
    #[cfg(not(feature = "otel"))]
    let is_traced = false;
    let (trace_id, span_id) = match is_traced {
        true => (None, None),
        false => trace_context(headers, id),
    };
    let span = tracing::error_span!(
        "http_request",
        request_id = id,
        method = %request.method(),
        path = request.uri().path(),
        query = request.uri().query().filter(|_| log_query),
        version = ?request.version(),
        host = text(headers, &header::HOST),
        user_agent = text(headers, &header::USER_AGENT),
        trace_id,
        span_id,
        caller = Empty,
        route = Empty,
        status = Empty,
        latency_ms = Empty,
        // Until the route is known.
        otel.name = is_traced.then(|| request.method().as_str()),
        otel.kind = is_traced.then_some("server"),
    );
    #[cfg(feature = "otel")]
    if is_traced && let Some((trace_id, span_id)) = IncomingRequest::new(request).attach(&span) {
        span.record("trace_id", trace_id).record("span_id", span_id);
    }
    span
}

fn text<'a>(headers: &'a HeaderMap, name: &HeaderName) -> Option<&'a str> {
    headers.get(name)?.to_str().ok()
}
