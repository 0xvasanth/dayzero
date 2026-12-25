//! Accepting a WebSocket: the check of the request, and the answer that opens it.

use std::io;

use futures::future::BoxFuture;
use http::{HeaderValue, Method, StatusCode, header};
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::handshake::derive_accept_key;
use tokio_tungstenite::tungstenite::protocol::{Role, WebSocketConfig};

use super::config::SocketConfig;
use super::connection::{WebSocket, connect};
use super::origin;
use crate::clients::Clients;
use crate::context::RequestId;
use crate::error::ErrorCode;
use crate::runtime::Shutdown;
use crate::server::routes::{Argument, IntoResponse, Io, Request, Response, Upgrade, is_websocket};
use crate::{Error, Result};

/// What is taken in at once. The usual 128 KiB would be held by every open connection.
const READ_BUFFER: usize = 16 * 1024;

/// A request to open a WebSocket, a connection on which both sides can send at any time.
///
/// ```
/// use dayzero::Response;
/// use dayzero::server::routes::sockets::{WebSocket, WebSocketUpgrade};
///
/// async fn echo(upgrade: WebSocketUpgrade) -> Response {
///     upgrade.run(|mut socket: WebSocket| async move {
///         while let Some(message) = socket.receive().await {
///             if socket.send(message).await.is_err() {
///                 break;
///             }
///         }
///     })
/// }
/// ```
///
/// Browsers let every web page open a WebSocket to any app, with the cookies of the person
/// who looks at the page. So a request from a page of another host gets a 403, unless
/// [`allow_origin`](Self::allow_origin) names the page.
pub struct WebSocketUpgrade {
    accept: HeaderValue,
    io: BoxFuture<'static, io::Result<Io>>,
    config: SocketConfig,
    /// The web page that asks, if it is not one of the app's own.
    foreign: Option<String>,
    shutdown: Option<Shutdown>,
}

impl Argument<Request> for WebSocketUpgrade {
    async fn take(request: &mut Request, clients: &Clients) -> Result<Self> {
        let headers = request.headers();
        let invalid = |text| Error::new(ErrorCode::InvalidFormat, text);
        if request.method() != Method::GET || !is_websocket(headers) {
            return Err(invalid("Expected a request that opens a WebSocket"));
        }
        let version = headers.get(header::SEC_WEBSOCKET_VERSION);
        if version.is_none_or(|version| version != "13") {
            return Err(invalid("Expected version 13 of the WebSocket protocol"));
        }
        let key = headers.get(header::SEC_WEBSOCKET_KEY);
        let key = key.ok_or_else(|| invalid("The header `Sec-WebSocket-Key` is missing"))?;
        let accept = HeaderValue::try_from(derive_accept_key(key.as_bytes()));
        let accept = accept.map_err(|_| invalid("The header `Sec-WebSocket-Key` is invalid"))?;
        let foreign = origin::foreign(request);
        let upgrade = request.extensions_mut().remove::<Upgrade>();
        let io = upgrade.and_then(|upgrade| upgrade.take()).ok_or_else(|| {
            tracing::error!("the web server did not offer the connection for a WebSocket");
            Error::new(
                ErrorCode::NotImplemented,
                "WebSockets are not available here",
            )
        })?;
        Ok(Self {
            accept,
            io,
            config: SocketConfig::default(),
            foreign,
            shutdown: clients.try_get(),
        })
    }
}

impl WebSocketUpgrade {
    /// Accept requests from the pages of another host too, such as `https://app.example.com`.
    /// Call it once for each.
    pub fn allow_origin(mut self, origin: &str) -> Self {
        let origin = origin.strip_suffix('/').unwrap_or(origin);
        self.foreign = self
            .foreign
            .filter(|foreign| !foreign.eq_ignore_ascii_case(origin));
        self
    }

    /// Accept requests from every web page. Only right if the connection does not depend on
    /// who is signed in.
    pub fn allow_any_origin(mut self) -> Self {
        self.foreign = None;
        self
    }

    /// Set the largest message a client may send. A larger one ends the connection. 1 MiB
    /// unless set.
    pub fn max_message_bytes(mut self, bytes: usize) -> Self {
        self.config.max_message_bytes = bytes;
        self
    }

    /// Accept the connection, and run `handler` with it. When the handler returns, what it
    /// has sent still goes out, and then the connection is closed.
    ///
    /// When the app stops, the client is told to connect again (code 1001), and the handler
    /// receives nothing more. The stop waits for it as for any request.
    pub fn run<F, Fut>(self, handler: F) -> Response
    where
        F: FnOnce(WebSocket) -> Fut + Send + 'static,
        Fut: Future<Output = ()> + Send + 'static,
    {
        self.open(|opened| async move {
            let (socket, driver) = connect(&opened.config);
            tokio::join!(driver.run(opened, || ()), handler(socket));
        })
    }

    /// Use the limits of `Sockets`, and stop with it.
    pub(super) fn belongs_to(mut self, config: SocketConfig, shutdown: Shutdown) -> Self {
        (self.config, self.shutdown) = (config, Some(shutdown));
        self
    }

    /// Answer that the connection is open, and start `work` on it.
    pub(super) fn open<F, Fut>(self, work: F) -> Response
    where
        F: FnOnce(Opened) -> Fut + Send + 'static,
        Fut: Future<Output = ()> + Send + 'static,
    {
        if let Some(origin) = &self.foreign {
            tracing::warn!(
                origin,
                "a WebSocket from a page of another host was refused"
            );
            let text = "Pages of this origin may not open a WebSocket here";
            return Error::forbidden(text).into_response();
        }
        let (io, config, shutdown) = (self.io, self.config, self.shutdown.clone());
        let id = RequestId::current();
        let task = async move {
            let work = async move {
                match io.await {
                    Ok(io) => work(Opened::new(io, config, shutdown).await).await,
                    Err(error) => tracing::debug!(%error, "a WebSocket could not be opened"),
                }
            };
            match id {
                Some(id) => id.scope(work).await,
                None => work.await,
            }
        };
        match self.shutdown {
            Some(shutdown) => shutdown.spawn("websocket", |_| task),
            None => drop(tokio::spawn(task)),
        }
        let headers = [
            (header::CONNECTION, HeaderValue::from_static("upgrade")),
            (header::UPGRADE, HeaderValue::from_static("websocket")),
            (header::SEC_WEBSOCKET_ACCEPT, self.accept),
        ];
        (StatusCode::SWITCHING_PROTOCOLS, headers, ()).into_response()
    }
}

/// An open connection.
pub(super) struct Opened {
    pub stream: WebSocketStream<Io>,
    pub config: SocketConfig,
    /// Says when the app stops, if anything does.
    pub shutdown: Option<Shutdown>,
}

impl Opened {
    async fn new(io: Io, config: SocketConfig, shutdown: Option<Shutdown>) -> Self {
        let largest = Some(config.max_message_bytes.max(1));
        let limits = WebSocketConfig::default()
            .read_buffer_size(READ_BUFFER)
            .max_message_size(largest)
            .max_frame_size(largest);
        Self {
            stream: WebSocketStream::from_raw_socket(io, Role::Server, Some(limits)).await,
            config,
            shutdown,
        }
    }
}
