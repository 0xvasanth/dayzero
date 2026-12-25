//! Which web pages may open a WebSocket.

use http::{Uri, header, uri::Authority};

use crate::server::routes::Request;

/// The web page that asks for a WebSocket, if it comes from another host than the app.
///
/// `None` is a page of the app itself, or a client that is no browser and so sends no
/// `Origin`.
pub(super) fn foreign(request: &Request) -> Option<String> {
    let origin = request.headers().get(header::ORIGIN)?;
    let host = request.headers().get(header::HOST);
    let host = host.and_then(|host| host.to_str().ok()?.parse::<Authority>().ok());
    let host = host.or_else(|| request.uri().authority().cloned());
    let origin = String::from_utf8_lossy(origin.as_bytes()).into_owned();
    match host.is_some_and(|host| is_from(&origin, &host)) {
        true => None,
        false => Some(origin),
    }
}

/// Whether a page at `origin` was served by `host`. A port is left out where it is the usual
/// one, and a proxy in front may have taken care of TLS, so the scheme says what is usual.
fn is_from(origin: &str, host: &Authority) -> bool {
    let Ok(origin) = origin.parse::<Uri>() else {
        return false;
    };
    let usual = match origin.scheme_str() {
        Some("https") => 443,
        Some("http") => 80,
        _ => return false,
    };
    let Some(page) = origin.authority() else {
        return false;
    };
    page.host().eq_ignore_ascii_case(host.host())
        && page.port_u16().unwrap_or(usual) == host.port_u16().unwrap_or(usual)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::routes::Body;

    fn is_foreign(origin: &str, host: &str) -> bool {
        let request = http::Request::builder()
            .header(header::HOST, host)
            .header(header::ORIGIN, origin)
            .body(Body::default());
        foreign(&request.unwrap()).is_some()
    }

    #[test]
    fn only_pages_of_the_same_host_and_port_are_the_apps_own() {
        for (origin, host) in [
            ("https://notes.example", "notes.example"),
            ("https://notes.example", "notes.example:443"),
            ("http://Notes.example:80", "notes.example"),
            ("http://localhost:8080", "localhost:8080"),
            ("http://[::1]:8080", "[::1]:8080"),
        ] {
            assert!(!is_foreign(origin, host), "{origin} at {host}");
        }
        for (origin, host) in [
            ("https://evil.example", "notes.example"),
            ("https://notes.example.evil.example", "notes.example"),
            ("https://notes.example@evil.example", "notes.example"),
            ("https://sub.notes.example", "notes.example"),
            ("http://localhost:3000", "localhost:8080"),
            ("http://notes.example", "notes.example:443"),
            ("null", "notes.example"),
            ("null", "null"),
            ("", "notes.example"),
            ("notes.example", "notes.example"),
            ("file://notes.example", "notes.example"),
        ] {
            assert!(is_foreign(origin, host), "{origin} at {host}");
        }
    }

    #[test]
    fn a_client_without_an_origin_is_no_foreign_page() {
        assert_eq!(foreign(&Request::default()), None);
    }
}
