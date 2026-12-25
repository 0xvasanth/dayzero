//! Connections that stay open, on which both sides can send at any time (WebSockets).
//!
//! A handler asks for a [`WebSocketUpgrade`] and hands it a function that talks to the
//! client through a [`WebSocket`]. [`Sockets`] adds rooms, and a limit on how many
//! connections there are.

mod config;
mod connection;
mod driver;
mod handshake;
mod message;
mod origin;
mod registry;
mod rooms;

pub use config::{SlowReceiver, SocketConfig};
pub use connection::{SocketClosed, WebSocket};
pub use handshake::WebSocketUpgrade;
pub use message::Message;
pub use rooms::{RoomSocket, Sockets};
