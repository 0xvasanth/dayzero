//! What travels over a WebSocket.

use std::fmt;

use bytes::Bytes;
use serde::Serialize;
use serde::de::DeserializeOwned;
use tokio_tungstenite::tungstenite;

use crate::error::unusable_json;
use crate::{Error, Result};

/// One message on a WebSocket: text or bytes. Cloning it does not copy the content.
///
/// ```
/// use dayzero::server::routes::sockets::Message;
///
/// let message = Message::from("hello");
/// assert_eq!(message.as_text(), Some("hello"));
/// ```
#[derive(Clone, PartialEq, Eq)]
pub struct Message(pub(super) tungstenite::Message);

impl Message {
    /// `value` as JSON text.
    pub fn json(value: &impl Serialize) -> Result<Self> {
        let text = serde_json::to_string(value);
        let text = text.map_err(|error| Error::from_service("websocket", &error, false))?;
        Ok(text.into())
    }

    /// Read the message as JSON.
    pub fn read_json<T: DeserializeOwned>(&self) -> Result<T> {
        let text = self.as_bytes();
        serde_json::from_slice(text).map_err(|error| unusable_json(text, &error))
    }

    /// The text, or `None` if the message is bytes.
    pub fn as_text(&self) -> Option<&str> {
        match &self.0 {
            tungstenite::Message::Text(text) => Some(text.as_str()),
            _ => None,
        }
    }

    /// The content, whether it is text or bytes.
    pub fn as_bytes(&self) -> &[u8] {
        match &self.0 {
            tungstenite::Message::Text(text) => text.as_str().as_bytes(),
            tungstenite::Message::Binary(bytes) => bytes,
            _ => &[],
        }
    }
}

impl From<&str> for Message {
    fn from(text: &str) -> Self {
        Self(tungstenite::Message::text(text))
    }
}

impl From<String> for Message {
    fn from(text: String) -> Self {
        Self(tungstenite::Message::text(text))
    }
}

impl From<Bytes> for Message {
    fn from(bytes: Bytes) -> Self {
        Self(tungstenite::Message::binary(bytes))
    }
}

impl From<Vec<u8>> for Message {
    fn from(bytes: Vec<u8>) -> Self {
        Self(tungstenite::Message::binary(bytes))
    }
}

/// Only its size, because the content belongs to somebody.
impl fmt::Debug for Message {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let kind = self.as_text().map_or("bytes", |_| "text");
        write!(f, "Message({kind}, {} bytes)", self.as_bytes().len())
    }
}
