//! The address a request comes from, also behind proxies.

use std::net::{IpAddr, SocketAddr};

use http::HeaderMap;

use crate::Result;
use crate::clients::Clients;
use crate::server::middleware::Layer;
use crate::server::routes::{Argument, Peer, Request};

const FORWARDED_FOR: &str = "x-forwarded-for";

/// The address of the client that sent the request.
///
/// The setting `server.trusted_proxies` says how many of your own proxies and load balancers a
/// request passes before it gets here:
///
/// - With 0, this is the address that connected, and headers are ignored: anyone can send
///   `X-Forwarded-For`.
/// - Otherwise it is the entry that the outermost of those proxies added to `X-Forwarded-For`.
///   Entries before it may be made up by the client and are ignored. If there are fewer entries
///   than proxies, or that entry is not an address, this is the address that connected.
///
/// Too high a number lets clients choose their address. Every proxy has to add the address it
/// was called from, which is the usual behaviour. `None` means that there is no connection, as
/// in a test without a port.
///
/// ```
/// use dayzero::{Access, Routes, server::middleware::ClientIp};
///
/// async fn whoami(ClientIp(address): ClientIp) -> String {
///     address.map_or("nobody knows".into(), |address| address.to_string())
/// }
/// let routes = Routes::new("/whoami").get("/", whoami, Access::Public);
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClientIp(pub Option<IpAddr>);

impl Argument<Request> for ClientIp {
    async fn take(request: &mut Request, _: &Clients) -> Result<Self> {
        Ok(Self(client_ip(request)))
    }
}

/// The address of the client that sent the request, for layers and for functions that get the
/// whole request. See [`ClientIp`].
pub fn client_ip(request: &Request) -> Option<IpAddr> {
    let found = request.extensions().get::<ClientIp>();
    found.map_or_else(|| find(request, 0), |ClientIp(address)| *address)
}

/// Find the address once, for everything further in.
pub(in crate::server::middleware) fn find_client_ip(trusted_proxies: usize) -> Layer {
    Layer::from_fn("client_ip", move |mut request: Request, next| {
        let address = ClientIp(find(&request, trusted_proxies));
        request.extensions_mut().insert(address);
        next.run(request)
    })
}

fn find(request: &Request, trusted_proxies: usize) -> Option<IpAddr> {
    let peer = || request.extensions().get::<Peer>();
    forwarded(request.headers(), trusted_proxies)
        .or_else(|| peer().map(|Peer(address)| address.ip()))
        .map(|address| address.to_canonical())
}

/// The `count`th entry from the right. Several headers count as one list.
fn forwarded(headers: &HeaderMap, count: usize) -> Option<IpAddr> {
    let values = headers.get_all(FORWARDED_FOR).iter().rev();
    let entry = values
        // Not as text: the client can send any byte in front of what a proxy adds.
        .flat_map(|value| value.as_bytes().rsplit(|byte| *byte == b','))
        .nth(count.checked_sub(1)?)?;
    let entry = std::str::from_utf8(entry).ok()?.trim();
    // Some proxies add the port.
    entry
        .parse()
        .or_else(|_| entry.parse::<SocketAddr>().map(|address| address.ip()))
        .ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn from(peer: Option<&str>, headers: &[&str]) -> Request {
        let request = headers
            .iter()
            .fold(http::Request::builder(), |request, value| {
                request.header(FORWARDED_FOR, value.as_bytes())
            });
        let mut request = request.body(Default::default()).unwrap();
        if let Some(peer) = peer {
            request.extensions_mut().insert(Peer(peer.parse().unwrap()));
        }
        request
    }

    #[test]
    fn forwarded_addresses_are_trusted_only_as_far_as_told() {
        let peer = Some("10.0.0.1:5000");
        for (headers, proxies, expected) in [
            (&["6.6.6.6"][..], 0, "10.0.0.1"),
            (&["1.1.1.1"], 1, "1.1.1.1"),
            // The client made up the first entry.
            (&["6.6.6.6, 1.1.1.1"], 1, "1.1.1.1"),
            (&["6.6.6.6, 1.1.1.1, 10.0.0.2"], 2, "1.1.1.1"),
            (&["6.6.6.6", "1.1.1.1 , 10.0.0.2"], 2, "1.1.1.1"),
            (&["1.1.1.1:443"], 1, "1.1.1.1"),
            (&["[2001:db8::1]:443"], 1, "2001:db8::1"),
            (&["2001:db8::1"], 1, "2001:db8::1"),
            (&["::ffff:1.1.1.1"], 1, "1.1.1.1"),
            // Did not come through the proxies, or is not an address.
            (&[], 1, "10.0.0.1"),
            (&["6.6.6.6"], 2, "10.0.0.1"),
            (&["6.6.6.6, unknown"], 1, "10.0.0.1"),
            (&["6.6.6.6,"], 1, "10.0.0.1"),
            (&["6.6.6.6, \u{e9}"], 1, "10.0.0.1"),
            // What a proxy added counts, whatever the client wrote in front of it.
            (&["\u{e9}, 1.1.1.1"], 1, "1.1.1.1"),
            (&["6.6.6.6", "\u{e9}, 1.1.1.1, 10.0.0.2"], 2, "1.1.1.1"),
            (&["\u{e9},\u{e9}", "1.1.1.1", "10.0.0.2"], 2, "1.1.1.1"),
        ] {
            let address = find(&from(peer, headers), proxies).unwrap();
            assert_eq!(
                address.to_string(),
                expected,
                "{headers:?} behind {proxies}"
            );
        }
        assert_eq!(find(&from(None, &["6.6.6.6"]), 0), None);
        // Without the standard layers, no header is trusted.
        let address = client_ip(&from(peer, &["6.6.6.6"])).unwrap();
        assert_eq!(address.to_string(), "10.0.0.1");
    }
}
