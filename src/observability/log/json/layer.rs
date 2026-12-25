//! The layer that writes one line per event.

use std::collections::BTreeMap;
use std::io::Write;

use serde_json::Map;
use tracing::{Event, Level, Subscriber};
use tracing_subscriber::Layer;
use tracing_subscriber::fmt::MakeWriter;
use tracing_subscriber::layer::Context;
use tracing_subscriber::registry::LookupSpan;

use crate::observability::log::json::fields::{
    Fields, JsonVisitor, add_fields, take_log_target, take_text,
};
use crate::observability::log::json::request::Request;

/// Writes one JSON object per line, in the shape Google Cloud Logging and AWS
/// CloudWatch read. [`init`](crate::log::init) installs it; use it directly to build
/// your own subscriber.
///
/// - `timestamp`, `severity`, `target` and `message` always describe the event. A
///   field with one of these names is written as `field_timestamp` and so on.
/// - Span and event fields are written at the top level. On a clash the event wins
///   over its spans, and an inner span wins over an outer one.
/// - The outermost span with both `method` and `path` is the HTTP request. Its
///   `method`, `path`, `query`, `version`, `user_agent`, `status` and `latency_ms`
///   become the `httpRequest` object, and its `host` is left out. Without such a
///   span, the event's own fields are used.
/// - `span_id` becomes `logging.googleapis.com/spanId`. `trace_id` becomes
///   `logging.googleapis.com/trace` once a project is set.
pub struct CloudJsonLayer<W = fn() -> std::io::Stdout> {
    make_writer: W,
    project_id: Option<String>,
}

impl Default for CloudJsonLayer {
    /// Writes to stdout.
    fn default() -> Self {
        Self::new(std::io::stdout)
    }
}

impl<W> CloudJsonLayer<W> {
    /// Writes to `make_writer`. Each line is passed on in a single write.
    pub fn new(make_writer: W) -> Self {
        Self {
            make_writer,
            project_id: None,
        }
    }

    /// Sets the Google Cloud project that trace IDs belong to.
    pub fn with_project(mut self, project: impl Into<String>) -> Self {
        self.project_id = Some(project.into());
        self
    }

    /// Moves `trace_id` and `span_id` to the keys Cloud Logging links on.
    fn link_trace(&self, out: &mut Fields) {
        if let Some(project) = &self.project_id
            && let Some(trace_id) = take_text(out, "trace_id")
        {
            out.insert(
                "logging.googleapis.com/trace".into(),
                format!("projects/{project}/traces/{trace_id}").into(),
            );
        }
        if let Some(span_id) = take_text(out, "span_id") {
            out.insert("logging.googleapis.com/spanId".into(), span_id.into());
        }
    }
}

/// A span's fields, kept with the span for its events to inherit.
struct SpanFields(Fields);

impl<S, W> Layer<S> for CloudJsonLayer<W>
where
    S: Subscriber + for<'a> LookupSpan<'a>,
    W: for<'a> MakeWriter<'a> + 'static,
{
    fn on_new_span(
        &self,
        attrs: &tracing::span::Attributes<'_>,
        id: &tracing::span::Id,
        ctx: Context<'_, S>,
    ) {
        let mut fields = Map::new();
        attrs.record(&mut JsonVisitor(&mut fields));
        if let Some(span) = ctx.span(id) {
            // `insert` would panic if a second layer of this type is installed.
            span.extensions_mut().replace(SpanFields(fields));
        }
    }

    fn on_record(
        &self,
        id: &tracing::span::Id,
        values: &tracing::span::Record<'_>,
        ctx: Context<'_, S>,
    ) {
        if let Some(span) = ctx.span(id)
            && let Some(SpanFields(fields)) = span.extensions_mut().get_mut::<SpanFields>()
        {
            values.record(&mut JsonVisitor(fields));
        }
    }

    fn on_event(&self, event: &Event<'_>, ctx: Context<'_, S>) {
        let meta = event.metadata();
        let mut out = Map::new();
        let mut request: Option<Request> = None;

        // Outermost span first, so that inner spans win.
        for span in ctx
            .event_scope(event)
            .into_iter()
            .flat_map(|scope| scope.from_root())
        {
            if let Some(SpanFields(fields)) = span.extensions().get::<SpanFields>() {
                let mut fields = fields.clone();
                if request.is_none() {
                    request = Request::take(&mut fields);
                }
                add_fields(&mut out, fields);
            }
        }

        let mut fields = Map::new();
        event.record(&mut JsonVisitor(&mut fields));
        let message = fields.remove("message");
        let target = take_log_target(meta.target(), &mut fields);
        match &request {
            Some(request) => request.remove_repeated(&mut fields),
            None => request = Request::take(&mut fields),
        }
        add_fields(&mut out, fields);

        self.link_trace(&mut out);
        if let Some(request) = request {
            out.insert("httpRequest".into(), request.http.into());
        }
        out.insert(
            "timestamp".into(),
            jiff::Timestamp::now().to_string().into(),
        );
        out.insert("severity".into(), severity(meta.level()).into());
        out.insert("target".into(), target.into());
        if let Some(message) = message {
            out.insert("message".into(), message);
        }

        // Sorted even if another crate makes `serde_json` keep insertion order.
        let ordered: BTreeMap<_, _> = out.into_iter().collect();
        if let Ok(mut line) = serde_json::to_vec(&ordered) {
            line.push(b'\n');
            // One write, so lines from different threads cannot mix.
            let _ = self.make_writer.make_writer_for(meta).write_all(&line);
        }
    }
}

/// Maps a level to a Cloud Logging severity.
fn severity(level: &Level) -> &'static str {
    match *level {
        Level::TRACE | Level::DEBUG => "DEBUG",
        Level::INFO => "INFO",
        Level::WARN => "WARNING",
        Level::ERROR => "ERROR",
    }
}
