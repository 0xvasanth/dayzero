//! What a handler holds of a WebSocket.

use std::fmt;
use std::sync::Arc;

use tokio::sync::{Notify, mpsc};

use super::config::SocketConfig;
use super::driver::Driver;
use super::message::Message;

/// The connection is closed or closing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("the WebSocket connection is closed")]
pub struct SocketClosed;

/// An open WebSocket. Dropping it closes the connection, after what was sent has gone out.
///
/// Pings go back and forth without the handler, and a client that no longer answers them is
/// disconnected.
pub struct WebSocket {
    pub(super) queue: mpsc::Sender<Message>,
    receiver: mpsc::Receiver<Message>,
}

impl WebSocket {
    /// The next message. `None` when the client is gone or too slow, or when the app stops.
    ///
    /// While the handler is not receiving, the client is made to wait.
    pub async fn receive(&mut self) -> Option<Message> {
        self.receiver.recv().await
    }

    /// Send to the client. Waits while too many messages are on their way to it already.
    pub async fn send(&self, message: impl Into<Message>) -> Result<(), SocketClosed> {
        let sent = self.queue.send(message.into()).await;
        sent.map_err(|_| SocketClosed)
    }
}

impl fmt::Debug for WebSocket {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WebSocket").finish_non_exhaustive()
    }
}

/// The two ends of a connection: one for the handler, and one that serves the client.
pub(super) fn connect(config: &SocketConfig) -> (WebSocket, Driver) {
    let (queue, queued) = mpsc::channel(config.queue_size.max(1));
    let (received, receiver) = mpsc::channel(1);
    let driver = Driver {
        queued,
        received,
        too_slow: Arc::new(Notify::new()),
    };
    (WebSocket { queue, receiver }, driver)
}
