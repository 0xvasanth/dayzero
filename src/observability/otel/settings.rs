//! From dayzero's settings to those of OpenTelemetry.

use std::collections::HashMap;

use opentelemetry_sdk::trace::Sampler;
use tracing_subscriber::EnvFilter;

use crate::config::otel::is_share;
use crate::config::redact_url;
use crate::observability::log;
use crate::observability::otel::TelemetryError;
use crate::observability::otel::error::invalid;

const PATH: &str = "/v1/traces";

/// Parts of the exporter, whose own spans and events must not be exported: each export
/// would cause the next.
const EXPORTER_TARGETS: [&str; 7] = [
    "opentelemetry",
    "opentelemetry_sdk",
    "opentelemetry_otlp",
    "reqwest",
    "hyper",
    "hyper_util",
    "rustls",
];

pub(super) fn trace_filter(level: &str) -> Result<EnvFilter, TelemetryError> {
    let filter = log::parse_filter(level).map_err(|reason| invalid("level", reason))?;
    EXPORTER_TARGETS.iter().try_fold(filter, |filter, target| {
        let off = format!("{target}=off").parse();
        let off = off.map_err(|error| invalid("level", format!("{error}")))?;
        Ok(filter.add_directive(off))
    })
}

pub(super) fn sampler(ratio: f64) -> Result<Sampler, TelemetryError> {
    if !is_share(ratio) {
        return Err(invalid(
            "sample_ratio",
            format!("{ratio} is not between 0 and 1"),
        ));
    }
    let root = Sampler::TraceIdRatioBased(ratio);
    Ok(Sampler::ParentBased(Box::new(root)))
}

pub(super) fn headers(text: &str) -> Result<HashMap<String, String>, TelemetryError> {
    let pairs = text
        .split(',')
        .map(str::trim)
        .filter(|pair| !pair.is_empty());
    pairs
        .map(|pair| {
            // The value may be secret, so only its place is named.
            let (name, value) = pair
                .split_once('=')
                .ok_or_else(|| invalid("headers", "each must be written as `name=value`"))?;
            let (name, value) = (name.trim(), value.trim());
            let valid_name = http::header::HeaderName::from_bytes(name.as_bytes()).is_ok();
            if !valid_name || http::header::HeaderValue::from_str(value).is_err() {
                return Err(invalid(
                    "headers",
                    "a name or value has characters not allowed",
                ));
            }
            Ok((name.to_owned(), value.to_owned()))
        })
        .collect()
}

pub(super) fn traces_url(endpoint: &str) -> Result<String, TelemetryError> {
    let shown = redact_url(endpoint);
    let url = reqwest::Url::parse(endpoint)
        .map_err(|error| invalid("endpoint", format!("`{shown}` is not a URL: {error}")))?;
    if !matches!(url.scheme(), "http" | "https") {
        let reason = format!("`{shown}` must start with http:// or https://");
        return Err(invalid("endpoint", reason));
    }
    if !url.username().is_empty() || url.password().is_some() {
        // They would show up in the exporter's error messages.
        return Err(invalid(
            "endpoint",
            "put credentials in `headers`, not in the URL",
        ));
    }
    let endpoint = endpoint.trim_end_matches('/');
    if endpoint.ends_with(PATH) {
        Ok(endpoint.to_owned())
    } else {
        Ok(format!("{endpoint}{PATH}"))
    }
}

pub(super) fn service_name(name: &str) -> String {
    if !name.trim().is_empty() {
        return name.trim().to_owned();
    }
    let program = std::env::current_exe().ok();
    let program = program.as_deref().and_then(|path| path.file_stem());
    program.map_or_else(
        || "unknown".into(),
        |name| name.to_string_lossy().into_owned(),
    )
}
