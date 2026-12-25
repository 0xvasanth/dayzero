//! The trace that a request belongs to, as its headers say it.

use http::HeaderMap;

/// The trace ID and parent span ID to correlate logs with.
///
/// The span ID only comes from `traceparent`: the one in `x-cloud-trace-context` is
/// decimal, while log correlation expects hex.
pub(super) fn trace_context(
    headers: &HeaderMap,
    request_id: Option<&str>,
) -> (Option<String>, Option<String>) {
    let header = |name| headers.get(name).and_then(|value| value.to_str().ok());

    // TRACE_ID/SPAN_ID;o=OPTIONS, where everything after the trace ID is optional.
    let cloud = header("x-cloud-trace-context")
        .and_then(|value| value.split(['/', ';']).next())
        .filter(|trace| is_hex_id(trace, 32));
    if let Some(trace) = cloud {
        return (Some(trace.to_owned()), None);
    }

    // VERSION-TRACE_ID-PARENT_ID-FLAGS
    if let Some(value) = header("traceparent") {
        let mut parts = value.split('-').skip(1);
        if let (Some(trace), Some(parent), Some(_)) = (parts.next(), parts.next(), parts.next())
            && is_hex_id(trace, 32)
            && is_hex_id(parent, 16)
        {
            return (Some(trace.to_owned()), Some(parent.to_owned()));
        }
    }

    let derived = request_id
        .map(|id| id.replace('-', ""))
        .filter(|id| is_hex_id(id, 32));
    (derived, None)
}

fn is_hex_id(value: &str, length: usize) -> bool {
    value.len() == length
        && value.bytes().all(|byte| byte.is_ascii_hexdigit())
        && value.bytes().any(|byte| byte != b'0')
}

#[cfg(test)]
mod tests {
    use http::HeaderName;

    use super::*;

    const TRACE: &str = "4bf92f3577b34da6a3ce929d0e0e4736";
    const PARENT: &str = "00f067aa0ba902b7";
    const UUID: &str = "67e55044-10b1-426f-9247-bb680e5fe0c8";

    fn resolve(headers: &[(&'static str, &str)], id: &str) -> (Option<String>, Option<String>) {
        let headers = headers
            .iter()
            .map(|(name, value)| (HeaderName::from_static(name), value.parse().unwrap()))
            .collect();
        trace_context(&headers, Some(id))
    }

    #[test]
    fn cloud_header_wins_and_never_gives_a_span() {
        let w3c = format!("00-{}-{PARENT}-01", "a".repeat(32));
        for suffix in ["/123;o=1", "/123", ";o=1", ""] {
            let cloud = format!("{TRACE}{suffix}");
            let headers = [
                ("x-cloud-trace-context", cloud.as_str()),
                ("traceparent", &w3c),
            ];
            assert_eq!(
                resolve(&headers, UUID),
                (Some(TRACE.into()), None),
                "{cloud}"
            );
        }
    }

    #[test]
    fn malformed_cloud_header_falls_back_to_traceparent() {
        let w3c = format!("00-{TRACE}-{PARENT}-01");
        let headers = [
            ("x-cloud-trace-context", "junk/1"),
            ("traceparent", w3c.as_str()),
        ];
        assert_eq!(
            resolve(&headers, UUID),
            (Some(TRACE.into()), Some(PARENT.into()))
        );
    }

    #[test]
    fn malformed_traceparent_falls_back_to_the_request_id() {
        let derived = Some("67e5504410b1426f9247bb680e5fe0c8".to_owned());
        for value in [
            String::new(),
            format!("00-{TRACE}"),
            format!("00-{TRACE}-{PARENT}"),
            format!("00-{TRACE}-short-01"),
            format!("00-{}-{PARENT}-01", "0".repeat(32)),
            format!("00-{}-{PARENT}-01", "z".repeat(32)),
        ] {
            let headers = [("traceparent", value.as_str())];
            assert_eq!(
                resolve(&headers, UUID),
                (derived.clone(), None),
                "{value:?}"
            );
        }
    }

    #[test]
    fn request_id_that_is_not_a_uuid_gives_no_trace() {
        assert_eq!(resolve(&[], "order-42"), (None, None));
    }
}
