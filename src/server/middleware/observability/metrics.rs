//! How many requests there are, how long they take, and the address where Prometheus reads it.

use std::time::Instant;

use http::{HeaderValue, Method, header};

use crate::metrics::Metrics;
use crate::server::middleware::Layer;
use crate::server::routes::{Access, IntoResponse, MatchedRoute, Request, Response, Routes, State};

/// `GET /metrics`, for Prometheus.
///
/// It names your routes and shows how much they are used, so choose who may read it. An
/// [`App`](crate::App) takes it like any other routes, and has the [`Metrics`] already. An app that
/// keeps its own `main` adds them to its clients.
///
/// ```
/// use dayzero::{Access, App, server::middleware::metrics_routes};
///
/// let routes = metrics_routes(Access::needs("metrics:read"));
/// assert_eq!(routes.table()[0].to_string(), "GET /metrics needs metrics:read");
/// let app = App::new("notes").routes(routes);
/// ```
pub fn metrics_routes(access: Access) -> Routes {
    Routes::default().get("/metrics", show, access)
}

async fn show(State(metrics): State<Metrics>) -> Response {
    let mut response = metrics.render().into_response();
    let kind = HeaderValue::from_static("text/plain; version=0.0.4");
    response.headers_mut().insert(header::CONTENT_TYPE, kind);
    response
}

/// Record every request:
///
/// - `http_requests_total`, with `method`, `route` and `status`
/// - `http_request_duration_seconds`, a histogram with `method` and `route`, up to when the
///   answer begins
/// - `http_requests_in_flight`, a gauge
///
/// `route` is the address as registered, such as `/orders/{id}`, never the path itself.
/// Requests that match no route are all counted as `unmatched`, and unusual methods as `other`,
/// so clients cannot create new series. `status` is `cancelled` when the client disconnected
/// before there was an answer.
///
/// An [`App`](crate::App) counts from its start on. Without one, nothing is counted until
/// [`Metrics::install`] is called.
pub(in crate::server::middleware) fn http_metrics() -> Layer {
    Layer::from_fn("http_metrics", |request: Request, next| {
        let mut record = Record {
            method: method(request.method()),
            route: request.extensions().get().cloned().unwrap_or_default(),
            start: Instant::now(),
            status: None,
        };
        metrics::gauge!("http_requests_in_flight").increment(1.0);
        async move {
            let response = next.run(request).await;
            record.answered(response.status().as_u16());
            response
        }
    })
}

/// Recorded when dropped, which also happens when the client disconnects.
struct Record {
    method: &'static str,
    route: MatchedRoute,
    start: Instant,
    status: Option<u16>,
}

impl Record {
    /// A method, so that the request takes the whole record with it and not one field.
    fn answered(&mut self, status: u16) {
        self.status = Some(status);
    }
}

impl Drop for Record {
    fn drop(&mut self) {
        let method = self.method;
        let route = self.route.path().unwrap_or("unmatched").to_owned();
        let status = self.status;
        let status = status.map_or_else(|| "cancelled".to_owned(), |status| status.to_string());
        metrics::gauge!("http_requests_in_flight").decrement(1.0);
        metrics::histogram!(
            "http_request_duration_seconds",
            "method" => method, "route" => route.clone()
        )
        .record(self.start.elapsed().as_secs_f64());
        metrics::counter!(
            "http_requests_total",
            "method" => method, "route" => route, "status" => status
        )
        .increment(1);
    }
}

/// Clients can send any word as the method.
fn method(method: &Method) -> &'static str {
    match *method {
        Method::GET => "GET",
        Method::HEAD => "HEAD",
        Method::POST => "POST",
        Method::PUT => "PUT",
        Method::PATCH => "PATCH",
        Method::DELETE => "DELETE",
        Method::OPTIONS => "OPTIONS",
        _ => "other",
    }
}
