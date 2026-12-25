//! The `httpRequest` object of a line.

use serde_json::{Map, Value};

use crate::observability::log::json::fields::{Fields, take_text};

/// The HTTP request a line belongs to.
pub(super) struct Request {
    /// The `httpRequest` object.
    pub(super) http: Fields,
    /// The outcome as recorded on the span, to recognise an event repeating it.
    outcome: [(&'static str, Option<Value>); 2],
}

impl Request {
    /// Moves the HTTP fields out of `fields`, or returns `None` if there is no
    /// request in them. A value of an unexpected type stays where it is.
    pub(super) fn take(fields: &mut Fields) -> Option<Self> {
        let is_text = |key| fields.get(key).is_some_and(Value::is_string);
        if !is_text("path") || !is_text("method") {
            return None;
        }
        let outcome = ["status", "latency_ms"].map(|key| (key, fields.get(key).cloned()));

        let mut http = Map::new();
        if let Some(method) = fields.remove("method") {
            http.insert("requestMethod".into(), method);
        }
        if let Some(Value::String(mut url)) = fields.remove("path") {
            if let Some(query) = take_text(fields, "query") {
                url = format!("{url}?{query}");
            }
            http.insert("requestUrl".into(), url.into());
        }
        if let Some(version) = take_text(fields, "version") {
            http.insert("protocol".into(), version.into());
        }
        if let Some(user_agent) = take_text(fields, "user_agent") {
            http.insert("userAgent".into(), user_agent.into());
        }
        if let Some(status) = fields.get("status").and_then(Value::as_u64) {
            fields.remove("status");
            http.insert("status".into(), status.into());
        }
        if let Some(ms) = fields.get("latency_ms").and_then(Value::as_f64) {
            fields.remove("latency_ms");
            // Cloud Logging expects a duration string such as "0.001500s".
            http.insert("latency".into(), format!("{:.6}s", ms / 1000.0).into());
        }
        // `httpRequest` has no place for the host.
        fields.remove("host");
        // An absent query or header is recorded as an empty string.
        for key in ["query", "user_agent"] {
            if fields.get(key).and_then(Value::as_str) == Some("") {
                fields.remove(key);
            }
        }
        Some(Self { http, outcome })
    }

    /// Drops event fields that only repeat the outcome in `httpRequest`.
    pub(super) fn remove_repeated(&self, fields: &mut Fields) {
        for (key, value) in &self.outcome {
            if value.is_some() && fields.get(*key) == value.as_ref() {
                fields.remove(*key);
            }
        }
    }
}
