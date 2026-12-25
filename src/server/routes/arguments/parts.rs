//! The parts of a request as they are.

use std::net::SocketAddr;

use http::{HeaderMap, Method, Uri};

use crate::Result;
use crate::clients::Clients;
use crate::context::RequestId;
use crate::server::routes::{Argument, Request};

/// The address that opened the connection. Behind a proxy that is the proxy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Peer(pub SocketAddr);

macro_rules! parts {
    ($($kind:ty: |$request:ident| $value:expr;)*) => {$(
        impl Argument<Request> for $kind {
            async fn take($request: &mut Request, _: &Clients) -> Result<Self> {
                Ok($value)
            }
        }
    )*};
}

parts! {
    HeaderMap: |request| request.headers().clone();
    Method: |request| request.method().clone();
    Uri: |request| request.uri().clone();
    Option<Peer>: |request| request.extensions().get().copied();
    Option<RequestId>: |request| request.extensions().get().cloned();
}
