//! Headers that tell browsers to be careful.

use std::collections::BTreeMap;
use std::sync::Arc;

use http::{HeaderMap, HeaderName, HeaderValue, StatusCode, header};

use crate::config::ServerConfig;
use crate::server::middleware::Layer;

const CSP: &str = "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; \
                   img-src 'self' data: https:; font-src 'self'; connect-src 'self'; \
                   frame-ancestors 'none'";
const PERMISSIONS: &str = "accelerometer=(), camera=(), geolocation=(), gyroscope=(), \
                           magnetometer=(), microphone=(), payment=(), usb=()";

/// Add security headers to every answer: a same-origin content security policy, no framing, no
/// guessing of content types, a limited referrer and no device permissions. A header that is
/// already there is kept, so one route can have its own policy.
///
/// A 401 also says how to sign in, which HTTP asks for, whoever gave that answer.
pub(in crate::server::middleware) fn security_headers(config: &ServerConfig) -> Layer {
    let mut headers = defaults(config.hsts);
    change(&mut headers, &config.headers);
    let headers = Arc::new(headers);
    Layer::from_fn("security_headers", move |request, next| {
        let headers = Arc::clone(&headers);
        async move {
            let mut response = next.run(request).await;
            if response.status() == StatusCode::UNAUTHORIZED {
                let challenge = response.headers_mut().entry(header::WWW_AUTHENTICATE);
                challenge.or_insert(HeaderValue::from_static("Bearer"));
            }
            for (name, value) in headers.iter() {
                let header = response.headers_mut().entry(name);
                header.or_insert_with(|| value.clone());
            }
            response
        }
    })
}

fn defaults(hsts: bool) -> HeaderMap {
    let mut headers = HeaderMap::new();
    let mut add = |name, value| headers.insert(name, HeaderValue::from_static(value));
    add(header::CONTENT_SECURITY_POLICY, CSP);
    add(header::X_CONTENT_TYPE_OPTIONS, "nosniff");
    add(header::X_FRAME_OPTIONS, "DENY");
    add(header::REFERRER_POLICY, "strict-origin-when-cross-origin");
    add(HeaderName::from_static("permissions-policy"), PERMISSIONS);
    if hsts {
        let year = "max-age=31536000; includeSubDomains";
        add(header::STRICT_TRANSPORT_SECURITY, year);
    }
    headers
}

/// The settings have checked both, so what cannot be a header only comes from code.
fn change(headers: &mut HeaderMap, own: &BTreeMap<String, String>) {
    for (name, value) in own {
        let Ok(name) = HeaderName::try_from(name.replace('_', "-")) else {
            continue;
        };
        match HeaderValue::from_str(value) {
            Ok(value) if !value.is_empty() => headers.insert(name, value),
            _ => headers.remove(name),
        };
    }
}
