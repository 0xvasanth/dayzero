//! The layers that every app has.

use std::time::Duration;

use crate::config::ServerConfig;
use crate::server::middleware::{Layer, error, observability, security, traffic};

/// The layers around everything, in the order in which they are added: the last one runs first.
/// The layers of the app belong before them in the list, so that they run inside.
///
/// Seen by a request, the order is this, and each place has a reason:
///
/// 1. The request id. Whatever is logged or answered further in can name it.
/// 2. The security headers. They are also on answers that other layers give.
/// 3. The log, and 4. the metrics. They see the final status, also of a panic, of a request
///    that took too long, and of a caller who was refused.
/// 5. Panics. Everything that can panic is further in, also the layers of the app. A panic is
///    an ordinary 500 for the four above.
/// 6. The client's address and 7. the limit on bodies. They only leave a note on the request,
///    and a layer of the app can already read it.
/// 8. The time limit. It covers the layers of the app and the question who is calling.
fn standard_layers(config: &ServerConfig) -> Vec<Layer> {
    vec![
        traffic::time_limit(Duration::from_secs(config.time_limit_secs)),
        security::body_limit(config.body_limit_bytes),
        security::find_client_ip(config.trusted_proxies),
        error::panics(),
        #[cfg(feature = "metrics")]
        observability::http_metrics(),
        observability::request_log(config.log_query),
        security::security_headers(config),
        observability::request_id(),
    ]
}

/// `own` with the standard layers around them.
pub(crate) fn inside_the_standard_layers(mut own: Vec<Layer>, config: &ServerConfig) -> Vec<Layer> {
    if !own.is_empty() {
        // Inside of them too, so that a layer such as CORS sees the 500 of a handler that panics.
        own.insert(0, error::panics());
    }
    own.extend(standard_layers(config));
    own
}

#[cfg(test)]
mod tests {
    use http::{HeaderValue, Method, StatusCode};
    use http_body_util::BodyExt;
    use tower_http::compression::CompressionLayer;
    use tower_http::cors::CorsLayer;

    use super::*;
    use crate::clients::Clients;
    use crate::context::{Caller, RequestId};
    use crate::server::middleware::{IntoLayer, Next, Per, RateLimit, rate_limit};
    use crate::server::routes::{Access, Body, Request, Response, Routes, Token};

    async fn slow_lookup(token: Token) -> crate::Result<Option<Caller>> {
        if token.0.as_deref() == Some("slow") {
            std::future::pending::<()>().await;
        }
        Ok(token.0.map(Caller::new))
    }

    fn request(method: Method, path: &str, headers: &[(&str, &str)]) -> Request {
        let request = http::Request::builder().method(method).uri(path);
        let request = headers
            .iter()
            .fold(request, |r, (name, value)| r.header(*name, *value));
        request.body(Body::default()).unwrap()
    }

    /// The answer of an app with `layer` around all of it.
    async fn answer<Kind>(layer: impl IntoLayer<Kind>, request: Request) -> Response {
        let routes = Routes::new("/notes")
            .get("/", async || "text ".repeat(1000), Access::Public)
            .post("/", async || "created", Access::needs("notes:write"));
        let mut clients = Clients::default();
        clients.caller(slow_lookup);
        let service = routes
            .connect_with(&clients, &[layer.into_layer()])
            .unwrap();
        service.handle(request).await
    }

    fn cors() -> CorsLayer {
        CorsLayer::new()
            .allow_origin(HeaderValue::from_static("https://app.test"))
            .allow_methods([Method::POST])
    }

    #[tokio::test]
    async fn a_preflight_needs_no_permission_and_a_refusal_can_be_read() {
        let origin = ("origin", "https://app.test");
        let ask = [origin, ("access-control-request-method", "POST")];
        let preflight = answer(cors(), request(Method::OPTIONS, "/notes", &ask)).await;
        assert_eq!(preflight.status(), StatusCode::OK);
        assert_eq!(preflight.headers()["access-control-allow-methods"], "POST");
        assert_eq!(preflight.headers()["access-control-allow-origin"], origin.1);
        assert!(preflight.headers().contains_key("x-request-id"));

        let refused = answer(cors(), request(Method::POST, "/notes", &[origin])).await;
        assert_eq!(refused.status(), StatusCode::UNAUTHORIZED);
        assert_eq!(refused.headers()["access-control-allow-origin"], origin.1);
    }

    #[tokio::test]
    async fn answers_are_compressed_and_keep_their_length_right() {
        let wants = [("accept-encoding", "gzip")];
        let response = answer(
            CompressionLayer::new(),
            request(Method::GET, "/notes", &wants),
        )
        .await;
        assert_eq!(response.headers()["content-encoding"], "gzip");
        assert!(!response.headers().contains_key("content-length"));
        let body = response.into_body().collect().await.unwrap().to_bytes();
        assert!(
            body.starts_with(&[0x1f, 0x8b]) && body.len() < 1000,
            "{}",
            body.len()
        );

        let plain = answer(CompressionLayer::new(), request(Method::GET, "/notes", &[])).await;
        assert_eq!(plain.headers()["content-length"], "5000");
    }

    #[tokio::test]
    async fn a_layer_of_the_app_that_panics_is_a_500_with_every_header() {
        async fn broken(_: Request, _: Next) -> Response {
            panic!("expected")
        }
        let id = [("x-request-id", "req-1")];
        let response = answer(broken, request(Method::GET, "/notes", &id)).await;
        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(response.headers()["x-request-id"], "req-1");
        assert_eq!(response.headers()["x-frame-options"], "DENY");
        let body = response.into_body().collect().await.unwrap().to_bytes();
        let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(body["error"]["request_id"], "req-1");
    }

    #[tokio::test]
    async fn a_layer_of_the_app_knows_the_request_id() {
        async fn echo(_: Request, _: Next) -> String {
            RequestId::current().map_or("none".into(), |RequestId(id)| id)
        }
        let id = [("x-request-id", "req-1")];
        let response = answer(echo, request(Method::GET, "/missing", &id)).await;
        let body = response.into_body().collect().await.unwrap().to_bytes();
        assert_eq!(body, "req-1");
    }

    #[tokio::test(start_paused = true)]
    async fn the_question_who_is_calling_has_a_time_limit_too() {
        let slow = [("authorization", "Bearer slow")];
        let start = tokio::time::Instant::now();
        let response = answer(cors(), request(Method::POST, "/notes", &slow)).await;
        assert_eq!(response.status(), StatusCode::GATEWAY_TIMEOUT);
        assert_eq!(start.elapsed(), Duration::from_secs(30));
    }

    #[tokio::test]
    async fn a_limit_around_the_app_covers_callers_who_are_refused() {
        let limit = RateLimit {
            requests: 1,
            ..Default::default()
        };
        // Each address of the app, and each caller, has the same limit.
        let layer = rate_limit("all", limit, Per::caller());
        let post = || request(Method::POST, "/notes", &[("authorization", "Bearer ann")]);
        assert_eq!(
            answer(layer.clone(), post()).await.status(),
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            answer(layer.clone(), post()).await.status(),
            StatusCode::TOO_MANY_REQUESTS
        );
        let bob = [("authorization", "Bearer bob")];
        let response = answer(layer, request(Method::POST, "/notes", &bob)).await;
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
    }
}
