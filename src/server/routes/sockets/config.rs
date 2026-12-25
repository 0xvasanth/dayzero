//! Limits for WebSockets.

use std::time::Duration;

use serde::Deserialize;

/// What to do when a client reads more slowly than messages are sent to it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SlowReceiver {
    /// Close its connection with code 1013, "try again later". It can then reconnect and
    /// fetch the current state, instead of missing messages without knowing.
    #[default]
    Disconnect,
    /// Leave out the message, for that client only. For updates that the next one replaces.
    Skip,
}

/// Limits for WebSockets. A 0 counts as 1, except in `max_rooms`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SocketConfig {
    /// Most connections of one [`Sockets`](super::Sockets) at once. More get a 503.
    pub max_connections: usize,
    /// Messages that may wait for one client.
    pub queue_size: usize,
    /// What happens when a room sends to a client whose queue is full.
    pub slow_receiver: SlowReceiver,
    /// Largest message a client may send, in bytes. A larger one ends the connection.
    pub max_message_bytes: usize,
    /// Most rooms one connection may be in.
    pub max_rooms: usize,
    /// Seconds between pings. A client that is silent for two of them is disconnected.
    pub ping_secs: u64,
    /// Seconds that sending one message may take before the client is disconnected.
    pub send_timeout_secs: u64,
}

impl Default for SocketConfig {
    /// 10,000 connections with 64 waiting messages each, 100 rooms and 1 MiB per message,
    /// a ping every 30 seconds and 10 seconds to send.
    fn default() -> Self {
        Self {
            max_connections: 10_000,
            queue_size: 64,
            slow_receiver: SlowReceiver::default(),
            max_message_bytes: 1024 * 1024,
            max_rooms: 100,
            ping_secs: 30,
            send_timeout_secs: 10,
        }
    }
}

impl SocketConfig {
    pub(super) fn ping_every(&self) -> Duration {
        Duration::from_secs(self.ping_secs.max(1))
    }

    pub(super) fn send_timeout(&self) -> Duration {
        Duration::from_secs(self.send_timeout_secs.max(1))
    }
}
