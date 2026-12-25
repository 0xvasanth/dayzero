//! Which requests belong together.

use std::fmt;
use std::net::{IpAddr, Ipv6Addr};
use std::sync::Arc;

use sha2::{Digest, Sha256};

use crate::Result;
use crate::clients::Clients;
use crate::server::middleware::client_ip;
use crate::server::routes::{Needs, Request, who_is_calling};
use crate::types::hex::to_hex;

/// The text for requests without a key. It is not a hash, so no key can pose as none.
const UNKNOWN: &str = "unknown";

type Key = Arc<dyn Fn(&Request) -> Option<String> + Send + Sync>;

/// Which requests belong together: those of one client address, of one caller, or whatever a
/// function of the app says.
///
/// [`rate_limit`](crate::server::middleware::rate_limit) counts them together, and
/// [`idempotency`](crate::server::middleware::idempotency) looks for a repeat only among them.
///
/// ```
/// use dayzero::server::middleware::Per;
///
/// let partner = Per::key(|request| {
///     let key = request.headers().get("x-api-key")?;
///     Some(key.to_str().ok()?.to_owned())
/// });
/// ```
#[derive(Clone)]
pub struct Per(Kind);

#[derive(Clone)]
enum Kind {
    Client,
    Caller,
    Key(Key),
}

impl Per {
    /// Requests from one address, see [`ClientIp`](crate::server::middleware::ClientIp).
    ///
    /// An IPv6 client usually owns a whole /64 network and can use any address in it, so those
    /// belong together.
    pub fn client() -> Self {
        Self(Kind::Client)
    }

    /// Requests of one [`Caller`](crate::Caller), in one customer account. Those of nobody, or
    /// with a wrong token, belong together by their address.
    ///
    /// Around the whole app, this asks who is calling before the limit is checked.
    pub fn caller() -> Self {
        Self(Kind::Caller)
    }

    /// Requests for which `key` returns the same text. All those without one belong together.
    /// The text may be secret, such as an API key: only its hash is kept.
    pub fn key(key: impl Fn(&Request) -> Option<String> + Send + Sync + 'static) -> Self {
        Self(Kind::Key(Arc::new(key)))
    }

    /// What the app has to bring for this.
    pub(super) fn needs(&self) -> Needs {
        let mut needs = Needs::default();
        if matches!(self.0, Kind::Caller) {
            needs.caller();
        }
        needs
    }

    /// The same text for all requests that belong together, safe to keep in a store. An error is
    /// one of the app's own function that says who is calling.
    pub(super) async fn of(&self, request: &mut Request, clients: &Clients) -> Result<String> {
        Ok(match &self.0 {
            Kind::Key(key) => match key(request) {
                Some(key) => digest(&[b"key", key.as_bytes()]),
                None => UNKNOWN.to_owned(),
            },
            Kind::Client => of_client(request),
            Kind::Caller => match who_is_calling(request, clients).await? {
                Some(caller) => {
                    let tenant = caller.tenant_id().unwrap_or_default();
                    digest(&[b"caller", tenant.as_bytes(), caller.id().as_bytes()])
                }
                None => of_client(request),
            },
        })
    }
}

impl fmt::Debug for Per {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self.0 {
            Kind::Client => "Per::client",
            Kind::Caller => "Per::caller",
            Kind::Key(_) => "Per::key",
        })
    }
}

/// The text for all requests from one address, also of a caller who is not known.
pub(super) fn of_client(request: &Request) -> String {
    let address = match client_ip(request) {
        Some(IpAddr::V4(address)) => address.to_string(),
        Some(IpAddr::V6(address)) => {
            let network = u128::from(address) & !u128::from(u64::MAX);
            format!("{}/64", Ipv6Addr::from(network))
        }
        None => return UNKNOWN.to_owned(),
    };
    digest(&[b"client", address.as_bytes()])
}

/// A hash of all parts, as hex. Keys are hashed so that API keys and the like do not end up in a
/// store, and so that a long one takes no more room.
pub(super) fn digest(parts: &[&[u8]]) -> String {
    let mut hash = Sha256::new();
    for part in parts {
        // With the length, so that text cannot move from one part to the next.
        hash.update((part.len() as u64).to_be_bytes());
        hash.update(part);
    }
    to_hex(&hash.finalize())
}

#[cfg(test)]
mod tests {
    use std::net::SocketAddr;

    use super::*;
    use crate::Caller;
    use crate::server::routes::{Peer, Token};

    async fn of(per: &Per, address: &str, token: &str) -> String {
        let mut clients = Clients::default();
        clients.caller(async |token: Token| match token.0.as_deref() {
            Some("wrong") => Err(crate::Error::unauthorized("The token is not valid")),
            Some("ann in b") => Ok(Some(Caller::new("ann").tenant("b"))),
            token => Ok(token.map(Caller::new)),
        });
        let mut request = http::Request::builder();
        if !token.is_empty() {
            request = request.header("authorization", format!("Bearer {token}"));
        }
        let mut request: Request = request.body(Default::default()).unwrap();
        if !address.is_empty() {
            let address = SocketAddr::new(address.parse().unwrap(), 5000);
            request.extensions_mut().insert(Peer(address));
        }
        let key = per.of(&mut request, &clients).await;
        key.unwrap_or_else(|_| of_client(&request))
    }

    #[tokio::test]
    async fn addresses_of_one_ipv6_network_belong_together() {
        let key = async |address| of(&Per::client(), address, "").await;
        assert_eq!(
            key("2001:db8:1:2::1").await,
            key("2001:db8:1:2:ffff::9").await
        );
        assert_ne!(key("2001:db8:1:2::1").await, key("2001:db8:1:3::1").await);
        assert_ne!(key("1.1.1.1").await, key("1.1.1.2").await);
        assert_eq!(key("").await, "unknown");
    }

    #[tokio::test]
    async fn a_caller_is_the_same_from_everywhere_and_nobody_is_an_address() {
        let key = async |address, token| of(&Per::caller(), address, token).await;
        assert_eq!(key("1.1.1.1", "ann").await, key("1.1.1.2", "ann").await);
        assert_ne!(key("1.1.1.1", "ann").await, key("1.1.1.1", "bob").await);
        assert_ne!(
            key("1.1.1.1", "ann").await,
            key("1.1.1.1", "ann in b").await
        );
        let nobody = key("1.1.1.1", "").await;
        assert_eq!(key("1.1.1.1", "wrong").await, nobody);
        assert_ne!(key("1.1.1.2", "").await, nobody);
        // Nobody can take the place of an address by calling themselves like one.
        assert_ne!(key("1.1.1.2", "1.1.1.1").await, nobody);
    }

    #[test]
    fn parts_of_a_key_cannot_move() {
        assert_ne!(digest(&[b"ab", b"c"]), digest(&[b"a", b"bc"]));
    }
}
