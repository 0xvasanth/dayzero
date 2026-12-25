//! Taking over the bytes of a connection, which a WebSocket needs.

use std::io;
use std::sync::{Arc, Mutex, PoisonError};

use futures::future::{BoxFuture, FutureExt};
use http::{HeaderMap, HeaderName, header};
use tokio::io::{AsyncRead, AsyncWrite};

/// The bytes of a connection, once the client has seen that it changes hands.
pub(crate) type Io = Box<dyn Duplex>;

pub(crate) trait Duplex: AsyncRead + AsyncWrite + Send + Unpin {}

impl<T: AsyncRead + AsyncWrite + Send + Unpin> Duplex for T {}

/// What an adapter adds to a request whose connection can be taken over.
#[derive(Clone)]
pub(crate) struct Upgrade(Arc<Mutex<Option<BoxFuture<'static, io::Result<Io>>>>>);

impl Upgrade {
    /// `io` ends when the answer 101 has been sent.
    // Only the adapters of the web frameworks call it.
    #[cfg_attr(not(any(feature = "axum", feature = "actix")), allow(dead_code))]
    pub fn new(io: impl Future<Output = io::Result<Io>> + Send + 'static) -> Self {
        Self(Arc::new(Mutex::new(Some(io.boxed()))))
    }

    /// The connection. Only the first caller gets it.
    pub fn take(&self) -> Option<BoxFuture<'static, io::Result<Io>>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).take()
    }
}

/// Whether the request asks for a WebSocket. Adapters ask before they do any work.
pub(crate) fn is_websocket(headers: &HeaderMap) -> bool {
    has_token(headers, header::CONNECTION, "upgrade")
        && has_token(headers, header::UPGRADE, "websocket")
}

fn has_token(headers: &HeaderMap, name: HeaderName, token: &str) -> bool {
    let values = headers.get_all(name).into_iter();
    let mut parts = values
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','));
    parts.any(|part| part.trim().eq_ignore_ascii_case(token))
}
