//! Moves messages between a client and the handler, until one of them is done.

use std::future::pending;
use std::pin::pin;
use std::sync::Arc;
use std::time::Duration;

use futures::{SinkExt, StreamExt};
use tokio::sync::{Notify, mpsc};
use tokio::time::{Instant, MissedTickBehavior, interval, timeout};
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::protocol::CloseFrame;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tokio_tungstenite::tungstenite::{self, Message as Frame};

use super::handshake::Opened;
use super::message::Message;
use crate::server::routes::Io;

/// How long to wait for the client to confirm that the connection closes.
const CLOSE_WAIT: Duration = Duration::from_secs(2);

type Stream = WebSocketStream<Io>;

/// Why the connection closes, for the client. `None` if the client is already gone.
type Reason = Option<(CloseCode, &'static str)>;

const TOO_SLOW: Reason = Some((CloseCode::Again, "too slow"));

/// Serves one client.
pub(super) struct Driver {
    pub queued: mpsc::Receiver<Message>,
    pub received: mpsc::Sender<Message>,
    /// Told by a room when the queue is full.
    pub too_slow: Arc<Notify>,
}

impl Driver {
    /// Serve the client until the connection is closed. `ended` runs before the closing
    /// begins, which can take a moment.
    pub async fn run(self, mut opened: Opened, ended: impl FnOnce()) {
        let reason = self.drive(&mut opened).await;
        ended();
        if let Some((code, reason)) = reason {
            let frame = CloseFrame {
                code,
                reason: reason.into(),
            };
            let _ = timeout(CLOSE_WAIT, close(&mut opened.stream, frame)).await;
        }
    }

    async fn drive(mut self, opened: &mut Opened) -> Reason {
        let Opened {
            stream,
            config,
            shutdown,
        } = opened;
        let (limit, ping_every) = (config.send_timeout(), config.ping_every());
        let mut pings = interval(ping_every);
        pings.set_missed_tick_behavior(MissedTickBehavior::Delay);
        let mut stop = pin!(async {
            match shutdown {
                Some(shutdown) => shutdown.triggered().await,
                None => pending().await,
            }
        });
        let mut last_heard = Instant::now();
        let mut place = None;
        loop {
            let frame = tokio::select! {
                () = &mut stop => return Some((CloseCode::Away, "shutting down")),
                () = self.too_slow.notified() => return self.too_slow(),
                message = self.queued.recv() => match message {
                    Some(message) => message.0,
                    // The handler is done, and so is its queue.
                    None => return Some((CloseCode::Normal, "")),
                },
                // The client is only read while the handler has a place for its message,
                // which is what makes a fast client wait.
                permit = self.received.clone().reserve_owned(), if place.is_none() => {
                    let Ok(permit) = permit else {
                        return self.send_rest(stream, limit).await;
                    };
                    place = Some(permit);
                    last_heard = Instant::now();
                    continue;
                }
                frame = stream.next(), if place.is_some() => {
                    last_heard = Instant::now();
                    match frame {
                        Some(Ok(frame @ (Frame::Text(_) | Frame::Binary(_)))) => {
                            if let Some(place) = place.take() {
                                place.send(Message(frame));
                            }
                        }
                        // Pings are answered by the library.
                        Some(Ok(Frame::Ping(_) | Frame::Pong(_) | Frame::Frame(_))) => {}
                        Some(Err(error)) => return broken(&error),
                        Some(Ok(Frame::Close(_))) | None => {
                            // Gives the library a chance to confirm.
                            let _ = timeout(CLOSE_WAIT, stream.flush()).await;
                            return None;
                        }
                    }
                    continue;
                }
                _ = pings.tick() => {
                    if place.is_some() && last_heard.elapsed() >= ping_every * 2 {
                        tracing::debug!("a WebSocket client is silent, disconnecting");
                        return None;
                    }
                    Frame::Ping(Default::default())
                }
            };
            tokio::select! {
                sent = send(stream, frame, limit) => if !sent {
                    return None;
                },
                // Its queue filled up while this message was stuck.
                () = self.too_slow.notified() => return self.too_slow(),
            }
        }
    }

    fn too_slow(&self) -> Reason {
        tracing::warn!("a WebSocket client is too slow, disconnecting");
        TOO_SLOW
    }

    /// The handler has dropped the connection. Send what is still queued.
    async fn send_rest(&mut self, stream: &mut Stream, limit: Duration) -> Reason {
        while let Ok(message) = self.queued.try_recv() {
            if !send(stream, message.0, limit).await {
                return None;
            }
        }
        Some((CloseCode::Normal, ""))
    }
}

/// Tell the client what it did wrong, if it still can hear it.
fn broken(error: &tungstenite::Error) -> Reason {
    tracing::debug!(%error, "a WebSocket failed");
    match error {
        tungstenite::Error::Capacity(_) => Some((CloseCode::Size, "the message is too large")),
        _ => None,
    }
}

async fn send(stream: &mut Stream, frame: Frame, limit: Duration) -> bool {
    matches!(timeout(limit, stream.send(frame)).await, Ok(Ok(())))
}

/// Say why, and wait until the client has confirmed it.
async fn close(stream: &mut Stream, frame: CloseFrame) {
    if stream.close(Some(frame)).await.is_ok() {
        while let Some(Ok(_)) = stream.next().await {}
    }
}
