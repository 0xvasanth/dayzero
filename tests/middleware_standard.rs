//! The layers that every app has, and their order.

#[path = "support/middleware/mod.rs"]
mod support;

use std::{cell::RefCell, io, sync::Once};

use dayzero::config::ServerConfig;
use dayzero::context::RequestId;
use dayzero::prelude::*;
use dayzero::server::middleware::{IdempotencyConfig, Per, RateLimit, idempotency, rate_limit};
use dayzero::server::routes::Service;
use http::{HeaderValue, StatusCode, header};
use support::{Reply, app, app_with, call, request, send};

thread_local! {
    static LOGS: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
}

/// The log lines written on this thread, which is also where each test's requests run.
///
/// One global subscriber writes to a buffer per thread. A subscriber per test would be
/// unreliable: tracing caches whether a log statement is enabled for the whole process,
/// so a test without a subscriber can switch it off for the others.
struct Logs;

impl Logs {
    /// Must run before anything is logged; `send` takes care of that.
    fn install() {
        static INSTALL: Once = Once::new();
        INSTALL.call_once(|| {
            tracing_subscriber::fmt()
                .with_ansi(false)
                .with_writer(|| Self)
                .init();
        });
    }

    fn text(&self) -> String {
        LOGS.with_borrow(|logs| String::from_utf8(logs.clone()).unwrap())
    }

    fn line(&self, containing: &str) -> String {
        let text = self.text();
        let mut lines = text.lines().filter(|line| line.contains(containing));
        let line = lines
            .next()
            .unwrap_or_else(|| panic!("no {containing:?} in:\n{text}"));
        assert!(
            lines.next().is_none(),
            "{containing:?} logged twice in:\n{text}"
        );
        line.to_owned()
    }
}

impl io::Write for Logs {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        LOGS.with_borrow_mut(|logs| logs.extend_from_slice(data));
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn routes() -> Routes {
    async fn own_policy() -> Response {
        let mut response = Response::default();
        let policy = HeaderValue::from_static("sandbox");
        let headers = response.headers_mut();
        headers.insert(header::CONTENT_SECURITY_POLICY, policy);
        response
    }
    async fn log() -> StatusCode {
        tracing::info!("inside handler");
        StatusCode::ACCEPTED
    }
    Routes::default()
        .get(
            "/id",
            async |id: Option<RequestId>| id.unwrap().0,
            Access::Public,
        )
        .get(
            "/current",
            async || RequestId::current().unwrap().0,
            Access::Public,
        )
        .get("/items/{id}", log, Access::Public)
        .get(
            "/panic",
            async || -> () { panic!("secret {}", "detail") },
            Access::Public,
        )
        .get("/own-policy", own_policy, Access::Public)
        .get("/admin", async || "secret", Access::needs("admin"))
        .get("/health", log, Access::Public)
        .get("/health/ready", log, Access::Public)
}

fn standard(server: ServerConfig) -> Service {
    Logs::install();
    let mut clients = Clients::default();
    clients.caller(async |token: Token| Ok(token.0.map(Caller::new)));
    app_with(server, clients, routes())
}

async fn fetch(uri: &str, headers: &[(&str, &str)]) -> Reply {
    call(&standard(ServerConfig::default()), "GET", uri, headers).await
}

#[tokio::test]
async fn sane_incoming_request_id_is_kept() {
    let longest = "a".repeat(128);
    for id in [
        "67e55044-10b1-426f-9247-bb680e5fe0c8",
        "req_1.B",
        "x",
        &longest,
    ] {
        for uri in ["/id", "/current"] {
            let reply = fetch(uri, &[("x-request-id", id)]).await;
            assert_eq!(reply.body, id);
            assert_eq!(reply.header("x-request-id"), id);
        }
    }
    assert_eq!(RequestId::current(), None, "it ends with the request");
}

#[tokio::test]
async fn unusable_request_id_is_replaced() {
    let too_long = "a".repeat(129);
    let bad: [&[u8]; 6] = [
        b"",
        too_long.as_bytes(),
        b"two words",
        b"a\tb",
        b"id\"injected=1",
        "é".as_bytes(),
    ];
    let mut generated = Vec::new();
    for id in bad {
        let mut request = request("GET", "/id", &[], "");
        let id = HeaderValue::from_bytes(id).unwrap();
        request.headers_mut().insert("x-request-id", id);
        let reply = send(&standard(ServerConfig::default()), request).await;
        assert!(
            uuid::Uuid::parse_str(&reply.body).is_ok(),
            "{:?}",
            reply.body
        );
        assert_eq!(reply.header("x-request-id"), reply.body);
        generated.push(reply.body);
    }
    generated.push(fetch("/id", &[]).await.body);
    generated.sort();
    generated.dedup();
    assert_eq!(
        generated.len(),
        bad.len() + 1,
        "every generated ID is unique"
    );
}

#[tokio::test]
async fn logs_carry_request_context_but_no_query() {
    let headers = [
        ("x-request-id", "req-1"),
        ("host", "api.test"),
        ("user-agent", "tester"),
        (
            "traceparent",
            "00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01",
        ),
    ];
    fetch("/items/7?token=hunter2", &headers).await;

    for message in ["request received", "inside handler", "request completed"] {
        let line = Logs.line(message);
        for field in [
            r#"request_id="req-1""#,
            "method=GET",
            r#"path="/items/7""#,
            r#"host="api.test""#,
            r#"user_agent="tester""#,
            r#"trace_id="4bf92f3577b34da6a3ce929d0e0e4736""#,
            r#"span_id="00f067aa0ba902b7""#,
        ] {
            assert!(line.contains(field), "{field} missing from {line}");
        }
    }
    let completed = Logs.line("request completed");
    for field in ["status=202", "latency_ms=", r#"route="/items/{id}""#] {
        assert!(
            completed.contains(field),
            "{field} missing from {completed}"
        );
    }
    assert!(!Logs.text().contains("hunter2"), "{}", Logs.text());
}

#[tokio::test]
async fn query_is_logged_only_on_request() {
    let server = ServerConfig {
        log_query: true,
        ..Default::default()
    };
    call(&standard(server), "GET", "/id?page=2", &[]).await;
    assert!(Logs.line("request completed").contains(r#"query="page=2""#));
}

#[tokio::test]
async fn health_probes_are_not_logged() {
    for probe in ["/health", "/health/ready"] {
        let reply = fetch(probe, &[]).await;
        assert_eq!(reply.status, 202);
        assert!(reply.headers.contains_key("x-request-id"));
    }
    assert!(
        !Logs.text().contains("request completed"),
        "{}",
        Logs.text()
    );
    fetch("/health/other", &[]).await;
    assert!(Logs.line("request completed").contains("status=404"));
}

#[tokio::test]
async fn panic_becomes_a_structured_error_and_keeps_every_other_layer() {
    let server = ServerConfig {
        hsts: true,
        ..Default::default()
    };
    let reply = call(
        &standard(server),
        "GET",
        "/panic",
        &[("x-request-id", "req-9")],
    )
    .await;

    assert_eq!(reply.refusal(), (500, "INTERNAL_SERVER_ERROR".into()));
    assert_eq!(reply.error()["request_id"], "req-9");
    assert!(!reply.body.contains("secret"), "{}", reply.body);

    assert_eq!(reply.header("x-request-id"), "req-9");
    assert_eq!(reply.header("x-frame-options"), "DENY");
    assert!(reply.headers.contains_key("strict-transport-security"));

    let panicked = Logs.line("request handler panicked");
    assert!(
        panicked.contains("secret detail") && panicked.contains("req-9"),
        "{panicked}"
    );
    assert!(Logs.line("request completed").contains("status=500"));
}

#[tokio::test]
async fn a_panic_with_any_value_is_caught() {
    let routes = Routes::default();
    let routes = routes.get(
        "/",
        async || -> () { std::panic::panic_any(7) },
        Access::Public,
    );
    assert_eq!(call(&app(routes), "GET", "/", &[]).await.status, 500);
}

#[tokio::test]
async fn a_refused_caller_is_logged_and_named() {
    let id = ("x-request-id", "req-3");
    let reply = fetch("/admin", &[id]).await;
    assert_eq!(reply.refusal(), (401, "UNAUTHORIZED".into()));
    assert_eq!(reply.error()["request_id"], "req-3");
    assert_eq!(reply.header("www-authenticate"), "Bearer");
    assert_eq!(reply.header("x-frame-options"), "DENY");
    let line = Logs.line("request completed");
    assert!(
        line.contains("status=401") && line.contains("req-3"),
        "{line}"
    );
    assert!(!line.contains("caller="), "nobody: {line}");

    LOGS.with_borrow_mut(Vec::clear);
    let reply = fetch("/admin", &[("authorization", "Bearer ann")]).await;
    assert_eq!(reply.refusal(), (403, "FORBIDDEN".into()));
    let line = Logs.line("request completed");
    for field in ["status=403", r#"caller="ann""#, r#"route="/admin""#] {
        assert!(line.contains(field), "{field} missing from {line}");
    }
}

#[tokio::test]
async fn unmatched_routes_get_every_header_and_hsts_follows_the_settings() {
    for hsts in [false, true] {
        let server = ServerConfig {
            hsts,
            ..Default::default()
        };
        let reply = call(&standard(server), "GET", "/missing", &[]).await;
        assert_eq!(reply.status, StatusCode::NOT_FOUND);
        for name in [
            "x-request-id",
            "content-security-policy",
            "x-content-type-options",
            "x-frame-options",
            "referrer-policy",
            "permissions-policy",
        ] {
            assert!(reply.headers.contains_key(name), "{name}");
        }
        assert_eq!(
            reply.headers.contains_key("strict-transport-security"),
            hsts
        );
    }
}

#[tokio::test]
async fn handler_and_settings_can_change_security_headers() {
    let reply = fetch("/own-policy", &[]).await;
    let policies = reply.headers.get_all("content-security-policy");
    assert_eq!(policies.iter().collect::<Vec<_>>(), ["sandbox"]);

    let headers = [
        ("X_FRAME_OPTIONS", "SAMEORIGIN"),
        ("x-extra", "1"),
        ("content-security-policy", ""),
    ];
    let headers = headers.map(|(name, value)| (name.to_owned(), value.to_owned()));
    let server = ServerConfig {
        headers: headers.into(),
        ..Default::default()
    };
    let reply = call(&standard(server), "GET", "/id", &[]).await;
    assert_eq!(reply.header("x-frame-options"), "SAMEORIGIN");
    assert_eq!(reply.header("x-extra"), "1");
    assert!(!reply.headers.contains_key("content-security-policy"));
}

#[test]
fn without_redis_each_layer_says_so_once_at_start() {
    Logs::install();
    let routes = routes()
        .layer(rate_limit("all", RateLimit::default(), Per::client()))
        .layer(idempotency(IdempotencyConfig::default(), Per::client()));
    let mut clients = Clients::default();
    clients.caller(async |token: Token| Ok(token.0.map(Caller::new)));
    routes.connect(&clients).unwrap();
    let text = Logs.text();
    assert_eq!(text.matches("there is no Redis").count(), 2, "{text}");
}
