//! Traces sent to a fake collector. `init` changes the whole process, so each case runs in a
//! child process: this test binary again, limited to one ignored test.
#![cfg(feature = "otel")]

#[path = "support/middleware/mod.rs"]
mod support;

use std::{
    collections::HashMap,
    process::Command,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use bytes::Bytes;
use dayzero::config::{LogConfig, LogFormat, OtelConfig};
use dayzero::otel::{TelemetryError, init, trace_headers};
use dayzero::runtime::{Shutdown, ShutdownTimings};
use dayzero::server::routes::Service;
use dayzero::{Access, Routes};
use http::{HeaderMap, StatusCode};
use hyper_util::rt::TokioIo;
use hyper_util::service::TowerToHyperService;
use opentelemetry_proto::tonic::{
    collector::trace::v1::ExportTraceServiceRequest,
    common::v1::any_value::Value,
    trace::v1::{Span, span::SpanKind, status::StatusCode as SpanStatus},
};
use prost::Message;
use serde_json::Value as Json;
use support::call;
use tokio::net::TcpListener;

const TRACE: &str = "4bf92f3577b34da6a3ce929d0e0e4736";
const PARENT: &str = "00f067aa0ba902b7";

#[derive(Clone, Default)]
struct Collector(Arc<Mutex<Vec<(HeaderMap, ExportTraceServiceRequest)>>>);

impl Collector {
    async fn start() -> (Self, String) {
        let collector = Self::default();
        let received = collector.clone();
        let take = move |headers: HeaderMap, body: Bytes| {
            let request = ExportTraceServiceRequest::decode(body).unwrap();
            received.0.lock().unwrap().push((headers, request));
            std::future::ready(())
        };
        let routes = Routes::default().post("/v1/traces", take, Access::Public);
        let service = TowerToHyperService::new(routes.connect(&Default::default()).unwrap());
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let http = hyper::server::conn::http1::Builder::new();
                tokio::spawn(http.serve_connection(TokioIo::new(stream), service.clone()));
            }
        });
        (collector, url)
    }

    fn spans(&self) -> Vec<Span> {
        let received = self.0.lock().unwrap();
        let resources = received
            .iter()
            .flat_map(|(_, request)| &request.resource_spans);
        let scopes = resources.flat_map(|resource| &resource.scope_spans);
        scopes.flat_map(|scope| scope.spans.clone()).collect()
    }
}

fn attributes(span: &Span) -> HashMap<String, String> {
    let text = |value: &Value| match value {
        Value::StringValue(text) => text.clone(),
        Value::IntValue(number) => number.to_string(),
        other => format!("{other:?}"),
    };
    let pairs = span.attributes.iter().filter_map(|pair| {
        let value = pair.value.as_ref()?.value.as_ref()?;
        Some((pair.key.clone(), text(value)))
    });
    pairs.collect()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn otel(endpoint: String) -> OtelConfig {
    OtelConfig {
        endpoint: Some(endpoint),
        service_name: "shop".into(),
        ..Default::default()
    }
}

fn json_logs(level: &str) -> LogConfig {
    LogConfig {
        level: level.into(),
        format: Some(LogFormat::Json),
        ..Default::default()
    }
}

/// `/orders/{id}` answers with the headers it would send on.
fn app() -> Service {
    let order = async || {
        tracing::info_span!("load order").in_scope(|| tracing::info!("loaded"));
        tracing::warn!("in handler");
        serde_json::to_string(&trace_headers()).unwrap()
    };
    let routes = Routes::default()
        .get("/orders/{id}", order, Access::Public)
        .get("/fails", async || StatusCode::BAD_GATEWAY, Access::Public);
    support::app(routes)
}

/// Run one ignored test of this file in a process of its own and return its output.
fn run(child: &str) -> String {
    let output = Command::new(std::env::current_exe().unwrap())
        .args([child, "--exact", "--ignored", "--nocapture"])
        .env_remove("RUST_LOG")
        .env("NO_COLOR", "1")
        .output()
        .unwrap();
    let text = String::from_utf8(output.stdout).unwrap();
    let errors = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{text}\n{errors}");
    assert!(text.contains("1 passed"), "{child} did not run: {text}");
    text
}

#[tokio::test]
#[ignore = "run by another test in a child process"]
async fn child_export() {
    let (collector, url) = Collector::start().await;
    let config = OtelConfig {
        headers: "x-api-key=k1, x-team = core".into(),
        ..otel(url)
    };
    // The level of the logs does not limit the traces.
    let traces = init(&json_logs("warn"), &config).unwrap();
    let shutdown = Shutdown::new(ShutdownTimings::default());
    traces.flush_on(&shutdown);

    let app = app();
    let parent = format!("00-{TRACE}-{PARENT}-01");
    let headers = [("traceparent", &*parent), ("tracestate", "vendor=1")];
    let reply = call(&app, "GET", "/orders/7?token=hunter2", &headers).await;
    call(&app, "GET", "/fails", &[]).await;
    assert!(
        collector.spans().is_empty(),
        "nothing is sent while handling"
    );
    shutdown.run_cleanup().await;

    let spans = collector.spans();
    let named = |name: &str| {
        let mut found = spans.iter().filter(|span| span.name == name);
        let span = found
            .next()
            .unwrap_or_else(|| panic!("no {name} in {spans:#?}"));
        assert!(found.next().is_none(), "{name} is there twice");
        span.clone()
    };
    let request = named("GET /orders/{id}");
    assert_eq!(hex(&request.trace_id), TRACE);
    assert_eq!(hex(&request.parent_span_id), PARENT);
    assert_eq!(request.kind, SpanKind::Server as i32);
    let details = attributes(&request);
    for (key, value) in [
        ("http.request.method", "GET"),
        ("http.route", "/orders/{id}"),
        ("url.path", "/orders/7"),
        ("http.response.status_code", "200"),
    ] {
        assert_eq!(details.get(key).map(String::as_str), Some(value), "{key}");
    }
    let inner = named("load order");
    assert_eq!(
        (inner.trace_id, inner.parent_span_id),
        (request.trace_id, request.span_id.clone())
    );
    assert_eq!(inner.events[0].name, "loaded");

    let failed = named("GET /fails");
    assert_eq!(failed.status.unwrap().code, SpanStatus::Error as i32);
    assert!(failed.parent_span_id.is_empty());
    assert_ne!(hex(&failed.trace_id), TRACE);
    assert_eq!(
        spans.len(),
        3,
        "the exporter's own requests are not traced: {spans:#?}"
    );
    assert!(!format!("{spans:?}").contains("hunter2"));

    // What the handler would send on continues this span.
    let sent: HashMap<String, String> = serde_json::from_str::<Vec<(String, String)>>(&reply.body)
        .unwrap()
        .into_iter()
        .collect();
    let expected = format!("00-{TRACE}-{}-01", hex(&request.span_id));
    assert_eq!(sent["traceparent"], expected);
    assert_eq!(sent["tracestate"], "vendor=1");

    let received = collector.0.lock().unwrap();
    let (headers, export) = &received[0];
    assert_eq!(
        (&headers["x-api-key"], &headers["x-team"]),
        (&"k1".parse().unwrap(), &"core".parse().unwrap())
    );
    let resource = export.resource_spans[0].resource.clone().unwrap();
    let name = resource
        .attributes
        .iter()
        .find(|pair| pair.key == "service.name")
        .unwrap();
    assert!(format!("{name:?}").contains("shop"));
    println!("\nspan={}", hex(&request.span_id));
}

#[test]
fn spans_reach_the_collector_and_logs_carry_their_ids() {
    let output = run("child_export");
    let span = output
        .lines()
        .find_map(|line| line.strip_prefix("span="))
        .unwrap();
    let logs = output.lines().filter(|line| line.starts_with('{'));
    let logs: Vec<Json> = logs
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let ours: Vec<_> = logs
        .iter()
        .filter(|line| line["message"] == "in handler")
        .collect();
    assert_eq!(ours.len(), 1);
    assert_eq!(ours[0]["trace_id"], TRACE);
    assert_eq!(ours[0]["logging.googleapis.com/spanId"], span);
    assert_eq!(ours[0]["httpRequest"]["requestUrl"], "/orders/7");
    assert!(!output.contains("otel."), "{output}");
    assert!(
        !output.contains("request completed"),
        "the log level still applies"
    );
}

#[tokio::test]
#[ignore = "run by another test in a child process"]
async fn child_sampling() {
    let (collector, url) = Collector::start().await;
    let config = OtelConfig {
        sample_ratio: 0.0,
        ..otel(url)
    };
    let traces = init(&json_logs("error"), &config).unwrap();
    let app = app();
    for _ in 0..50 {
        let reply = call(&app, "GET", "/orders/1", &[]).await;
        assert!(
            reply.body.contains("-00\""),
            "passed on as not sampled: {}",
            reply.body
        );
    }
    for (flag, malformed) in [("01", ""), ("00", ""), ("01", "x")] {
        let parent = format!("00-{TRACE}-{PARENT}{malformed}-{flag}");
        call(&app, "GET", "/orders/2", &[("traceparent", &parent)]).await;
    }
    traces.finish().await;
    let spans = collector.spans();
    let requests: Vec<_> = spans
        .iter()
        .filter(|span| span.name.starts_with("GET"))
        .collect();
    assert_eq!(requests.len(), 1, "only the one its caller sampled");
    assert_eq!(hex(&requests[0].trace_id), TRACE);
    // Later calls do nothing, and do not wait.
    let start = Instant::now();
    traces.finish().await;
    assert!(start.elapsed() < Duration::from_secs(1));
}

#[test]
fn sampling_follows_the_caller_and_then_the_ratio() {
    run("child_sampling");
}

/// Requests go on as usual, and flushing gives up in time.
async fn collector_is_down(url: String) {
    let config = OtelConfig {
        timeout_secs: 1,
        ..otel(url)
    };
    let traces = init(&json_logs("error"), &config).unwrap();
    let app = app();
    let mut slowest = Duration::ZERO;
    let start = Instant::now();
    // Far more than the 2048 spans that may wait, and longer than one export.
    let mut count = 0;
    while count < 10_000 || start.elapsed() < Duration::from_secs(3) {
        let one = Instant::now();
        assert_eq!(call(&app, "GET", "/orders/1", &[]).await.status, 200);
        slowest = slowest.max(one.elapsed());
        count += 1;
    }
    assert!(
        slowest < Duration::from_millis(500),
        "a request took {slowest:?}"
    );
    let start = Instant::now();
    traces.finish().await;
    assert!(
        start.elapsed() < Duration::from_millis(1500),
        "{:?}",
        start.elapsed()
    );
}

#[tokio::test]
#[ignore = "run by another test in a child process"]
async fn child_refused() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    drop(listener);
    collector_is_down(url).await;
}

#[tokio::test]
#[ignore = "run by another test in a child process"]
async fn child_silent() {
    // Accepts connections and never answers.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        let mut held = Vec::new();
        while let Ok((stream, _)) = listener.accept().await {
            held.push(stream);
        }
    });
    collector_is_down(url).await;
}

#[test]
fn a_collector_that_is_down_never_slows_requests_or_shutdown() {
    for child in ["child_refused", "child_silent"] {
        let start = Instant::now();
        let output = run(child);
        assert!(
            start.elapsed() < Duration::from_secs(20),
            "the process did not exit in time"
        );
        assert!(
            output.contains("could not send the last traces"),
            "{child}: {output}"
        );
        let lines = output.lines().filter(|line| line.starts_with('{')).count();
        assert!(lines < 50, "{child} logged {lines} lines");
    }
}

#[tokio::test]
#[ignore = "run by another test in a child process"]
async fn child_no_endpoint() {
    let config = OtelConfig {
        endpoint: Some(" ".into()),
        ..Default::default()
    };
    let traces = init(&json_logs("info"), &config).unwrap();
    assert!(traces.provider().is_none());
    let parent = format!("00-{TRACE}-{PARENT}-01");
    let reply = call(&app(), "GET", "/orders/1", &[("traceparent", &parent)]).await;
    assert_eq!(reply.body, "[]");
    traces.finish().await;
    let again = init(&json_logs("info"), &config);
    assert!(matches!(again, Err(TelemetryError::Log(_))));
}

#[test]
fn without_an_endpoint_there_are_only_logs() {
    let output = run("child_no_endpoint");
    let line = output
        .lines()
        .find(|line| line.contains("in handler"))
        .unwrap();
    let line: Json = serde_json::from_str(line).unwrap();
    // Taken from the header, as without the feature.
    assert_eq!(line["trace_id"], TRACE);
    assert_eq!(line["logging.googleapis.com/spanId"], PARENT);
}

#[test]
fn wrong_settings_are_errors_that_name_them_and_no_secret() {
    let url = || otel("http://localhost:4318".into());
    let cases = [
        (
            "sample_ratio",
            OtelConfig {
                sample_ratio: 1.5,
                ..url()
            },
        ),
        (
            "sample_ratio",
            OtelConfig {
                sample_ratio: f64::NAN,
                ..url()
            },
        ),
        (
            "level",
            OtelConfig {
                level: "inof".into(),
                ..url()
            },
        ),
        (
            "headers",
            OtelConfig {
                headers: "hunter2".into(),
                ..url()
            },
        ),
        (
            "headers",
            OtelConfig {
                headers: "x-key=hunter2\u{7}".into(),
                ..url()
            },
        ),
        (
            "headers",
            OtelConfig {
                headers: "x key=hunter2".into(),
                ..url()
            },
        ),
        ("endpoint", otel("localhost:4318".into())),
        ("endpoint", otel("ftp://localhost".into())),
        ("endpoint", otel("https://me:hunter2@localhost".into())),
        ("endpoint", otel("not a url".into())),
    ];
    for (setting, config) in cases {
        // These fail before anything is installed.
        let error = init(&LogConfig::default(), &config)
            .unwrap_err()
            .to_string();
        assert!(error.contains(&format!("otel.{setting}")), "{error}");
        assert!(!error.contains("hunter2"), "{error}");
        assert!(!format!("{config:?}").contains("hunter2"));
    }
}
