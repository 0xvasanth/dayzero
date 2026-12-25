//! Events that are sent to a page while it is open.

use std::fmt;
use std::time::Duration;

use bytes::Bytes;
use futures::stream::{self, BoxStream};
use futures::{Stream, StreamExt};
use http::header;
use serde::Serialize;
use tokio::time::timeout;

use crate::Result;
use crate::clients::Clients;
use crate::runtime::Shutdown;
use crate::server::routes::answers::unusable;
use crate::server::routes::{Body, BoxError, IntoResponse, Response};

/// Shorter than the minute after which many proxies close a quiet connection.
const KEEP_ALIVE: Duration = Duration::from_secs(15);

/// Live events, which a page receives with `EventSource` (server-sent events).
///
/// ```
/// use dayzero::server::routes::{Event, Sse};
/// use futures::{StreamExt, stream};
///
/// async fn progress() -> Sse {
///     Sse::new(stream::iter([10, 50, 100]).map(|percent| Event::text(percent.to_string())))
/// }
/// ```
///
/// While nothing happens, a comment every 15 seconds keeps the connection open. The answer
/// ends with the stream, or when the app stops. The browser then connects again by itself.
#[must_use = "return it from the handler"]
pub struct Sse {
    events: BoxStream<'static, Event>,
    keep_alive: Duration,
}

/// One event of [`Sse`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Event {
    name: Option<String>,
    id: Option<String>,
    data: String,
}

impl Sse {
    /// Send these events as they come.
    pub fn new(events: impl Stream<Item = Event> + Send + 'static) -> Self {
        Self {
            events: events.boxed(),
            keep_alive: KEEP_ALIVE,
        }
    }

    /// Send a comment when there was no event for this long.
    pub fn keep_alive(mut self, every: Duration) -> Self {
        self.keep_alive = every;
        self
    }
}

impl Event {
    /// An event with this text, which may have several lines.
    pub fn text(text: impl Into<String>) -> Self {
        Self {
            name: None,
            id: None,
            data: text.into(),
        }
    }

    /// An event with this value as JSON.
    pub fn json(value: &impl Serialize) -> Result<Self> {
        let text = serde_json::to_string(value);
        let text = text.map_err(|error| crate::Error::from_service("events", &error, false))?;
        Ok(Self::text(text))
    }

    /// Give it a name, so that the page can listen for this kind of event only.
    pub fn name(mut self, name: impl Into<String>) -> Self {
        self.name = Some(name.into());
        self
    }

    /// Give it an id. After a break, the browser sends the last one in `Last-Event-ID`.
    pub fn id(mut self, id: impl Into<String>) -> Self {
        self.id = Some(id.into());
        self
    }

    fn write(&self) -> Bytes {
        let mut out = String::with_capacity(self.data.len() + 16);
        let mut line = |field: &str, value: &str| {
            out.extend([field, ": ", value, "\n"]);
        };
        for (field, value) in [("event", &self.name), ("id", &self.id)] {
            if let Some(value) = value {
                // A line break would start another field.
                line(field, &value.replace(['\r', '\n', '\0'], " "));
            }
        }
        let data = self.data.replace("\r\n", "\n");
        for part in data.split(['\r', '\n']) {
            line("data", part);
        }
        out.push('\n');
        out.into()
    }
}

/// Marks an answer that does not end by itself.
#[derive(Clone)]
struct Endless;

impl IntoResponse for Sse {
    fn into_response(self) -> Response {
        let every = self.keep_alive;
        if every.is_zero() {
            return unusable("`Sse::keep_alive` needs a time longer than 0");
        }
        let chunks = stream::unfold(self.events, move |mut events| async move {
            let chunk = match timeout(every, events.next()).await {
                Ok(event) => event?.write(),
                Err(_) => Bytes::from_static(b":\n\n"),
            };
            Some((Ok::<_, BoxError>(chunk), events))
        });
        let mut response = Response::new(Body::from_stream(chunks));
        response.extensions_mut().insert(Endless);
        let headers = [
            (header::CONTENT_TYPE, "text/event-stream"),
            (header::CACHE_CONTROL, "no-cache"),
        ];
        (headers, response).into_response()
    }
}

/// End live events when the app stops, because the stop waits for every open answer.
pub(in crate::server::routes) fn end_at_stop(
    mut response: Response,
    clients: &Clients,
) -> Response {
    if response.extensions_mut().remove::<Endless>().is_none() {
        return response;
    }
    match clients.try_get::<Shutdown>() {
        Some(shutdown) => response.map(|body| {
            let chunks = body.into_stream().take_until(shutdown.triggered());
            Body::from_stream(chunks)
        }),
        None => response,
    }
}

impl fmt::Debug for Sse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Sse")
            .field("keep_alive", &self.keep_alive)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_event_is_written_so_that_no_text_can_become_a_field() {
        let write = |event: Event| String::from_utf8(event.write().to_vec()).unwrap();
        assert_eq!(write(Event::text("hi")), "data: hi\n\n");
        assert_eq!(write(Event::text("")), "data: \n\n");
        let event = Event::text("a\nid: 9\r\nb\rc")
            .name("note\ndata: x")
            .id("7");
        assert_eq!(
            write(event),
            "event: note data: x\nid: 7\ndata: a\ndata: id: 9\ndata: b\ndata: c\n\n"
        );
        let json = Event::json(&serde_json::json!({ "a": 1 })).unwrap();
        assert_eq!(write(json), "data: {\"a\":1}\n\n");
    }
}
