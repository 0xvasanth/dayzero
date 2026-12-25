//! Sending to one connection, to a room, or to everyone.

use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use tokio::sync::Semaphore;
use uuid::Uuid;

use super::config::SocketConfig;
use super::connection::{SocketClosed, WebSocket, connect};
use super::handshake::WebSocketUpgrade;
use super::message::Message;
use super::registry::Registry;
use crate::Error;
use crate::error::ErrorCode;
use crate::runtime::Shutdown;
use crate::server::routes::{IntoResponse, Response};

/// The WebSocket connections of this process, and the rooms they are in. Clones share them.
///
/// Anything can send to one connection, a room or everyone. To reach all connections of a
/// user, have each join a room named after them. Sending never waits: every client has a
/// queue of limited length, and [`SlowReceiver`](super::SlowReceiver) says what happens when
/// it is full.
///
/// Rooms exist while someone is in them. Other copies of the app have connections of their
/// own; to reach those, pass messages on, for example through Redis.
///
/// When the app stops, clients are told to reconnect with close code 1001, and new
/// connections are refused. The stop waits for the handlers, as for any task started with
/// [`Shutdown::spawn`].
///
/// ```
/// use dayzero::prelude::*;
/// use dayzero::runtime::Shutdown;
/// use dayzero::server::routes::sockets::{SocketConfig, Sockets, WebSocketUpgrade};
///
/// async fn sockets(shutdown: Shutdown) -> Result<Sockets> {
///     Ok(Sockets::new(SocketConfig::default(), &shutdown))
/// }
///
/// async fn chat(State(sockets): State<Sockets>, upgrade: WebSocketUpgrade) -> Response {
///     let everyone = sockets.clone();
///     sockets.accept(upgrade, |mut socket| async move {
///         socket.join("lobby");
///         while let Some(message) = socket.receive().await {
///             everyone.send_room("lobby", message);
///         }
///         // The connection closes here.
///     })
/// }
///
/// let app = App::new("chat")
///     .provide(sockets)
///     .routes(Routes::new("/chat").get("/", chat, Access::SignedIn));
/// # let _ = app;
/// ```
#[derive(Clone)]
pub struct Sockets {
    config: Arc<SocketConfig>,
    shutdown: Shutdown,
    slots: Arc<Semaphore>,
    registry: Arc<Mutex<Registry>>,
}

impl Sockets {
    /// No connections yet. They close when `shutdown` begins.
    pub fn new(config: SocketConfig, shutdown: &Shutdown) -> Self {
        let slots = config.max_connections.clamp(1, Semaphore::MAX_PERMITS);
        Self {
            config: Arc::new(config),
            shutdown: shutdown.clone(),
            slots: Arc::new(Semaphore::new(slots)),
            registry: Arc::default(),
        }
    }

    /// Accept a connection and run `handler` with it. The connection can be reached until
    /// the handler returns, and is then closed after what is queued has been sent.
    ///
    /// The answer is a 503 when there are too many connections or the app stops.
    pub fn accept<F, Fut>(&self, upgrade: WebSocketUpgrade, handler: F) -> Response
    where
        F: FnOnce(RoomSocket) -> Fut + Send + 'static,
        Fut: Future<Output = ()> + Send + 'static,
    {
        let slot = Arc::clone(&self.slots).try_acquire_owned();
        let (Ok(slot), false) = (slot, self.shutdown.is_triggered()) else {
            tracing::warn!("no more WebSocket connections are accepted");
            let message = "The service is temporarily unavailable";
            return Error::new(ErrorCode::ServiceUnavailable, message).into_response();
        };
        let sockets = self.clone();
        let config = SocketConfig::clone(&self.config);
        let upgrade = upgrade.belongs_to(config, self.shutdown.clone());
        upgrade.open(|opened| async move {
            let _slot = slot;
            let (socket, driver) = connect(&opened.config);
            let too_slow = Arc::clone(&driver.too_slow);
            let id = sockets.registry().add(socket.queue.clone(), too_slow);
            let room_socket = RoomSocket {
                id,
                sockets: sockets.clone(),
                socket,
            };
            // Out of reach from the moment it closes, also while a handler is still busy.
            let ended = || sockets.registry().remove(id);
            // Apart from each other, so that a slow client does not hold up the handler's
            // other work.
            tokio::join!(driver.run(opened, ended), handler(room_socket));
            tracing::debug!(connection = %id, "WebSocket connection ended");
        })
    }

    fn registry(&self) -> MutexGuard<'_, Registry> {
        self.registry.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Send to one connection. Returns whether the message was queued for it.
    pub fn send(&self, id: Uuid, message: impl Into<Message>) -> bool {
        self.send_to(&mut self.registry(), &[id], message.into()) == 1
    }

    /// Send to everyone in a room. Returns how many connections it was queued for.
    pub fn send_room(&self, room: &str, message: impl Into<Message>) -> usize {
        let message = message.into();
        let mut registry = self.registry();
        let ids = registry.members(room);
        self.send_to(&mut registry, &ids, message)
    }

    /// Send to every connection. Returns how many it was queued for.
    pub fn send_all(&self, message: impl Into<Message>) -> usize {
        let message = message.into();
        let mut registry = self.registry();
        let ids = registry.ids();
        self.send_to(&mut registry, &ids, message)
    }

    fn send_to(&self, registry: &mut Registry, ids: &[Uuid], message: Message) -> usize {
        registry.send(ids, &message, self.config.slow_receiver)
    }

    /// The ids of all connections, in no particular order.
    pub fn ids(&self) -> Vec<Uuid> {
        self.registry().ids()
    }
}

impl fmt::Debug for Sockets {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Sockets")
            .field("config", &self.config)
            .finish_non_exhaustive()
    }
}

/// A [`WebSocket`] that can join rooms, given to the handler in [`Sockets::accept`].
/// Dropping it closes the connection.
#[derive(Debug)]
pub struct RoomSocket {
    id: Uuid,
    sockets: Sockets,
    socket: WebSocket,
}

impl RoomSocket {
    /// The id to use with [`Sockets::send`].
    pub fn id(&self) -> Uuid {
        self.id
    }

    /// The next message, see [`WebSocket::receive`].
    pub async fn receive(&mut self) -> Option<Message> {
        self.socket.receive().await
    }

    /// Send to this client. Unlike [`Sockets::send`], this waits while its queue is full.
    pub async fn send(&self, message: impl Into<Message>) -> Result<(), SocketClosed> {
        self.socket.send(message).await
    }

    /// Enter a room, which is created if needed. Returns whether the connection is in it:
    /// `false` when it is in the most rooms allowed, or is closing.
    pub fn join(&self, room: &str) -> bool {
        let max_rooms = self.sockets.config.max_rooms;
        self.sockets.registry().join(self.id, room, max_rooms)
    }

    /// Leave a room.
    pub fn leave(&self, room: &str) {
        self.sockets.registry().leave(self.id, room);
    }
}

impl Drop for RoomSocket {
    fn drop(&mut self) {
        self.sockets.registry().remove(self.id);
    }
}
