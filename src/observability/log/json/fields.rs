//! The fields of spans and events, as JSON.

use serde_json::{Map, Value};
use tracing::field::{Field, Visit};

pub(super) type Fields = Map<String, Value>;

/// Keys the layer sets itself. Fields may not replace them.
const RESERVED: [&str; 4] = ["timestamp", "severity", "target", "message"];

/// Removes and returns a non-empty string. Any other value stays where it is.
pub(super) fn take_text(fields: &mut Fields, key: &str) -> Option<String> {
    let text = fields
        .get(key)?
        .as_str()
        .filter(|text| !text.is_empty())?
        .to_owned();
    fields.remove(key);
    Some(text)
}

/// Collects `tracing` fields into a JSON map.
pub(super) struct JsonVisitor<'a>(pub(super) &'a mut Fields);

impl JsonVisitor<'_> {
    fn insert(&mut self, field: &Field, value: impl Into<Value>) {
        // `r#type = ...` is how a field named `type` is written.
        let name = field.name();
        let name = name.strip_prefix("r#").unwrap_or(name);
        // Instructions for the trace exporter.
        if name.starts_with("otel.") {
            return;
        }
        self.0.insert(name.to_owned(), value.into());
    }
}

impl Visit for JsonVisitor<'_> {
    fn record_str(&mut self, field: &Field, value: &str) {
        self.insert(field, value);
    }
    fn record_bool(&mut self, field: &Field, value: bool) {
        self.insert(field, value);
    }
    fn record_i64(&mut self, field: &Field, value: i64) {
        self.insert(field, value);
    }
    fn record_u64(&mut self, field: &Field, value: u64) {
        self.insert(field, value);
    }
    fn record_f64(&mut self, field: &Field, value: f64) {
        self.insert(field, value);
    }
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        // `%value` arrives here too, and prints as its Display text.
        self.insert(field, format!("{value:?}"));
    }
}

/// Adds `fields` to the line, renaming those that would replace a reserved key.
pub(super) fn add_fields(out: &mut Fields, fields: Fields) {
    for (key, value) in fields {
        let key = if RESERVED.contains(&key.as_str()) {
            format!("field_{key}")
        } else {
            key
        };
        out.insert(key, value);
    }
}

/// The real target of an event. Records from the `log` crate all arrive with the
/// target `log` and carry their own in fields, which are removed here.
pub(super) fn take_log_target(target: &str, fields: &mut Fields) -> String {
    if target == "log"
        && let Some(real) = take_text(fields, "log.target")
    {
        for key in ["log.module_path", "log.file", "log.line"] {
            fields.remove(key);
        }
        return real;
    }
    target.to_owned()
}
