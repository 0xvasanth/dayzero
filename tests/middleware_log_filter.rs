//! Request context under a strict log filter. In its own binary because the filter is
//! part of the global subscriber.

#[path = "support/middleware/mod.rs"]
mod support;

use std::{
    io,
    sync::{Arc, Mutex},
};

use dayzero::prelude::*;
use tracing_subscriber::EnvFilter;

#[derive(Clone, Default)]
struct Logs(Arc<Mutex<Vec<u8>>>);

impl io::Write for Logs {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(data);
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[tokio::test]
async fn warnings_and_errors_keep_the_request_id_under_a_warn_filter() {
    let logs = Logs::default();
    let writer = logs.clone();
    tracing_subscriber::fmt()
        .with_ansi(false)
        .with_env_filter(EnvFilter::new("warn"))
        .with_writer(move || writer.clone())
        .init();

    let handler = async || -> () {
        tracing::warn!("cache unavailable");
        panic!("bug");
    };
    let app = support::app(Routes::default().get("/", handler, Access::Public));
    support::call(&app, "GET", "/", &[("x-request-id", "req-7")]).await;

    let text = String::from_utf8(logs.0.lock().unwrap().clone()).unwrap();
    let lines: Vec<_> = text.lines().collect();
    // Only these two: the received and completed lines are at info level.
    assert_eq!(lines.len(), 2, "{text}");
    for (line, message) in lines
        .iter()
        .zip(["cache unavailable", "request handler panicked"])
    {
        assert!(
            line.contains(message) && line.contains(r#"request_id="req-7""#),
            "{line}"
        );
    }
}
