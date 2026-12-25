//! The JSON layer and work spans, captured in memory.

use std::io::Write;
use std::sync::{Arc, Mutex};

use dayzero::log::{CloudJsonLayer, instrument_work};
use serde_json::Value;
use tracing::subscriber::DefaultGuard;
use tracing_subscriber::fmt::MakeWriter;
use tracing_subscriber::prelude::*;

/// Keeps each `write` call separate, so a test can see how lines were written.
#[derive(Clone, Default)]
struct Writes(Arc<Mutex<Vec<Vec<u8>>>>);

impl Write for Writes {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().push(bytes.to_vec());
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> MakeWriter<'a> for Writes {
    type Writer = Writes;
    fn make_writer(&'a self) -> Writes {
        self.clone()
    }
}

impl Writes {
    fn text(&self) -> String {
        String::from_utf8(self.0.lock().unwrap().concat()).unwrap()
    }

    /// The only line whose message is `message`.
    fn line(&self, message: &str) -> Value {
        let text = self.text();
        let mut found = text
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).expect("each line is JSON"))
            .filter(|line| line["message"] == message);
        let line = found
            .next()
            .unwrap_or_else(|| panic!("no `{message}` in:\n{text}"));
        assert!(found.next().is_none(), "`{message}` logged twice:\n{text}");
        line
    }
}

/// Captures this thread's logs as JSON until the guard is dropped.
fn capture(project: Option<&str>) -> (Writes, DefaultGuard) {
    let writes = Writes::default();
    let mut layer = CloudJsonLayer::new(writes.clone());
    if let Some(project) = project {
        layer = layer.with_project(project);
    }
    let guard = tracing_subscriber::registry().with(layer).set_default();
    (writes, guard)
}

#[tokio::test]
async fn work_logs_inherit_the_work_fields_in_pretty_output() {
    let writes = Writes::default();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(writes.clone())
        .with_ansi(false)
        .finish();
    let _guard = tracing::subscriber::set_default(subscriber);

    let output = instrument_work("run.execute", "run-42", async {
        tracing::info!("doing the work");
        7
    })
    .await;

    assert_eq!(output, 7);
    let text = writes.text();
    for message in ["work started", "doing the work", "work completed"] {
        let line = text
            .lines()
            .find(|line| line.contains(message))
            .expect(message);
        assert!(
            line.contains("kind=run.execute") && line.contains("id=run-42"),
            "{line}"
        );
    }
}

#[tokio::test]
async fn work_logs_are_flat_json() {
    let (writes, _guard) = capture(None);

    instrument_work("run.execute", "run-7", async {
        tracing::info!(target: "demo", attempt = 2, "processing item");
    })
    .await;

    let line = writes.line("processing item");
    assert_eq!(line["severity"], "INFO");
    assert_eq!(line["target"], "demo");
    assert_eq!(line["kind"], "run.execute");
    assert_eq!(line["id"], "run-7");
    assert_eq!(line["attempt"], 2);
    assert!(line.get("httpRequest").is_none());
    let timestamp: jiff::Timestamp = line["timestamp"].as_str().unwrap().parse().unwrap();
    assert!(timestamp.duration_until(jiff::Timestamp::now()).as_secs() < 60);

    assert!(writes.line("work completed")["latency_ms"].is_f64());
}

#[tokio::test]
async fn work_fields_survive_a_filter_that_hides_info() {
    let writes = Writes::default();
    let _guard = tracing_subscriber::registry()
        .with(tracing_subscriber::EnvFilter::new("warn"))
        .with(CloudJsonLayer::new(writes.clone()))
        .set_default();

    instrument_work("run.execute", "run-9", async { tracing::warn!("slow") }).await;

    assert_eq!(writes.line("slow")["id"], "run-9");
    assert_eq!(writes.text().lines().count(), 1);
}

#[test]
fn levels_map_to_cloud_severities() {
    let (writes, _guard) = capture(None);
    tracing::trace!("t");
    tracing::debug!("d");
    tracing::warn!("w");
    tracing::error!("e");

    for (message, severity) in [
        ("t", "DEBUG"),
        ("d", "DEBUG"),
        ("w", "WARNING"),
        ("e", "ERROR"),
    ] {
        assert_eq!(writes.line(message)["severity"], severity);
    }
}

#[test]
fn span_fields_cannot_replace_the_event_description() {
    let (writes, _guard) = capture(None);
    tracing::info_span!(
        "job",
        timestamp = "never",
        severity = "CRITICAL",
        target = "users/7",
        message = "from the span",
    )
    .in_scope(|| {
        tracing::warn!(target: "app", "from the event");
        tracing::warn!(target: "app", count = 1);
    });

    let line = writes.line("from the event");
    assert_eq!(line["severity"], "WARNING");
    assert_eq!(line["target"], "app");
    assert!(
        line["timestamp"]
            .as_str()
            .unwrap()
            .parse::<jiff::Timestamp>()
            .is_ok()
    );
    // Nothing is lost: the clashing fields are kept under another name.
    assert_eq!(line["field_timestamp"], "never");
    assert_eq!(line["field_severity"], "CRITICAL");
    assert_eq!(line["field_target"], "users/7");
    assert_eq!(line["field_message"], "from the span");

    // An event without a message must not borrow the span's.
    let text = writes.text();
    let bare: Value = serde_json::from_str(text.lines().nth(1).unwrap()).unwrap();
    assert_eq!(bare["count"], 1);
    assert!(bare.get("message").is_none());
}

#[test]
fn event_fields_cannot_replace_the_event_description() {
    let (writes, _guard) = capture(None);
    tracing::error!(target: "app", severity = "low", target = "db", timestamp = 5, "failed");

    let line = writes.line("failed");
    assert_eq!(line["severity"], "ERROR");
    assert_eq!(line["target"], "app");
    assert_eq!(line["field_severity"], "low");
    assert_eq!(line["field_target"], "db");
    assert_eq!(line["field_timestamp"], 5);
}

#[test]
fn inner_scopes_win_and_late_fields_are_included() {
    let (writes, _guard) = capture(None);
    let outer = tracing::info_span!("outer", step = "outer", tenant = "t1");
    let _outer = outer.enter();
    let inner = tracing::info_span!("inner", step = "inner", rows = tracing::field::Empty);
    let _inner = inner.enter();

    tracing::info!("before");
    inner.record("rows", 3);
    tracing::info!(r#type = "import", "after");
    tracing::info!(step = "event", "override");

    let before = writes.line("before");
    assert_eq!(
        (&before["step"], &before["tenant"]),
        (&"inner".into(), &"t1".into())
    );
    assert!(before.get("rows").is_none());
    let after = writes.line("after");
    assert_eq!(
        (&after["rows"], &after["type"]),
        (&3.into(), &"import".into())
    );
    assert_eq!(writes.line("override")["step"], "event");
}

#[test]
fn each_line_is_one_write_even_with_newlines_in_a_field() {
    let (writes, _guard) = capture(None);
    tracing::info!(sql = "select 1\nfrom t", "first\nsecond");
    tracing::info!("next");

    let calls = writes.0.lock().unwrap().clone();
    assert_eq!(calls.len(), 2);
    for call in calls {
        assert_eq!(call.iter().filter(|byte| **byte == b'\n').count(), 1);
        assert_eq!(call.last(), Some(&b'\n'));
        serde_json::from_slice::<Value>(&call).unwrap();
    }
}

#[test]
fn request_span_becomes_http_request_and_trace() {
    let (writes, _guard) = capture(Some("demo-project"));
    tracing::info_span!(
        "http_request",
        request_id = "rid-1",
        method = "GET",
        path = "/api/x",
        query = "limit=5",
        version = "HTTP/1.1",
        host = "example.com",
        user_agent = "curl/8",
        trace_id = "0123456789abcdef0123456789abcdef",
        span_id = "00f067aa0ba902b7",
        status = 200u64,
        latency_ms = 1.5f64,
    )
    .in_scope(|| tracing::info!(status = 200u64, latency_ms = 1.5f64, "request completed"));

    let mut line = writes.line("request completed");
    let line = line.as_object_mut().unwrap();
    for key in ["timestamp", "target"] {
        assert!(line.remove(key).is_some());
    }
    assert_eq!(
        Value::from(line.clone()),
        serde_json::json!({
            "severity": "INFO",
            "message": "request completed",
            "request_id": "rid-1",
            "httpRequest": {
                "requestMethod": "GET",
                "requestUrl": "/api/x?limit=5",
                "protocol": "HTTP/1.1",
                "userAgent": "curl/8",
                "status": 200,
                "latency": "0.001500s",
            },
            "logging.googleapis.com/trace":
                "projects/demo-project/traces/0123456789abcdef0123456789abcdef",
            "logging.googleapis.com/spanId": "00f067aa0ba902b7",
        })
    );
}

/// A handler's own fields share names with the request's. They describe something
/// else, so they must neither change `httpRequest` nor disappear.
#[test]
fn fields_logged_during_a_request_stay_separate_from_it() {
    let (writes, _guard) = capture(None);
    tracing::info_span!(
        "http_request",
        method = "GET",
        path = "/orders",
        query = "",
        status = 200
    )
    .in_scope(|| {
        tracing::info!(status = "pending", path = "/tmp/report", "saved");
        tracing::info!(
            method = "POST",
            path = "/charge",
            status = 402,
            "called upstream"
        );
        tracing::info_span!("work", latency_ms = 9.5).in_scope(|| tracing::info!("nested"));
    });

    let request = serde_json::json!(
        {"requestMethod": "GET", "requestUrl": "/orders", "status": 200}
    );
    let saved = writes.line("saved");
    assert_eq!(saved["httpRequest"], request);
    assert_eq!(
        (&saved["status"], &saved["path"]),
        (&"pending".into(), &"/tmp/report".into())
    );

    let upstream = writes.line("called upstream");
    assert_eq!(upstream["httpRequest"], request);
    assert_eq!(
        (&upstream["method"], &upstream["status"]),
        (&"POST".into(), &402.into())
    );

    let nested = writes.line("nested");
    assert_eq!(nested["httpRequest"], request);
    assert_eq!(nested["latency_ms"], 9.5);
}

#[test]
fn values_that_do_not_fit_a_cloud_field_are_kept() {
    let (writes, _guard) = capture(Some("demo-project"));
    tracing::info!(
        method = "GET",
        path = "/x",
        status = "teapot",
        trace_id = 12,
        "odd"
    );
    tracing::info!(method = 3, path = "/x", trace_id = "", "not http");

    let odd = writes.line("odd");
    assert_eq!(odd["httpRequest"]["requestUrl"], "/x");
    assert_eq!(odd["status"], "teapot");
    assert_eq!(odd["trace_id"], 12);

    let other = writes.line("not http");
    assert!(other.get("httpRequest").is_none());
    assert_eq!(
        (&other["method"], &other["path"]),
        (&3.into(), &"/x".into())
    );
    assert!(other.get("logging.googleapis.com/trace").is_none());
}

#[test]
fn trace_id_stays_flat_without_a_project() {
    let (writes, _guard) = capture(None);
    tracing::info!(trace_id = "abc", "hello");
    assert_eq!(writes.line("hello")["trace_id"], "abc");
}
