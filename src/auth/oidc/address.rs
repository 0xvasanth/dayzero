//! Which addresses are safe to send users and secrets to.

use url::{Host, Url};

/// Parse a URL that secrets may be sent to: HTTPS, or HTTP to this machine.
pub(super) fn secure_url(text: &str) -> Result<Url, &'static str> {
    let url = Url::parse(text).map_err(|_| "is not a valid URL")?;
    if url.fragment().is_some() {
        return Err("must not have a fragment");
    }
    match url.scheme() {
        "https" => Ok(url),
        "http" if is_loopback(&url) => Ok(url),
        _ => Err("must start with https://, or with http:// for localhost only"),
    }
}

/// Parse an address that users are sent back to: a [`secure_url`], or an app's own scheme with
/// a dot in it. Excludes schemes such as `javascript:`, and plain HTTP over a network.
pub(super) fn parse_redirect_uri(uri: &str) -> Result<Url, &'static str> {
    let url = Url::parse(uri).map_err(|_| "a redirect URI is not a valid URL")?;
    if url.fragment().is_none() && url.scheme().contains('.') {
        return Ok(url);
    }
    secure_url(uri).map_err(|_| {
        "a redirect URI must use HTTPS, HTTP to localhost, or a scheme with a dot, \
         and have no fragment"
    })
}

fn is_loopback(url: &Url) -> bool {
    match url.host() {
        Some(Host::Domain(name)) => name == "localhost",
        Some(Host::Ipv4(ip)) => ip.is_loopback(),
        Some(Host::Ipv6(ip)) => ip.is_loopback(),
        None => false,
    }
}
