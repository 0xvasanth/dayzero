//! Reading large JSON one item at a time, and newline-delimited JSON.
//!
//! [`Json`] reads from anything that implements [`AsyncRead`](tokio::io::AsyncRead):
//! bytes, a file, an upload or a download. Memory use is bounded by one item, not by the
//! document. The results are ordinary [`futures::Stream`]s, as in the `csv` module.
//!
//! ```
//! use dayzero::json::Json;
//! use futures::TryStreamExt;
//! use serde::Deserialize;
//!
//! #[derive(Deserialize)]
//! struct Order { id: u64 }
//!
//! # tokio::runtime::Builder::new_current_thread().build()?.block_on(async {
//! let input = br#"{"version": 2, "orders": [{"id": 7}, {"id": 8}], "count": 2}"#;
//! let mut orders = Json::default().array_in::<Order>(&input[..], "orders");
//! while let Some(order) = orders.try_next().await? {
//!     // Fields before the array are known by now.
//!     assert_eq!(orders.field::<u32>("version")?, Some(2));
//!     println!("{}", order.id);
//! }
//! // Those after it once the stream has ended.
//! assert_eq!(orders.field::<u32>("count")?, Some(2));
//! # Ok::<(), dayzero::json::JsonError>(())
//! # })?;
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! A document that is cut short, followed by something else or not shaped as expected is
//! always an error. The stream never just ends early, so reaching its end means that
//! everything was read. To work in batches, use
//! [`try_chunks`](futures::TryStreamExt::try_chunks).
//!
//! # Newline-delimited JSON
//!
//! ```
//! # use dayzero::json::Json;
//! # use futures::TryStreamExt;
//! # tokio::runtime::Builder::new_current_thread().build()?.block_on(async {
//! let mut writer = Json::default().lines_writer(Vec::new());
//! writer.write(&("a", 1)).await?;
//! writer.write(&("b", 2)).await?;
//! let bytes = writer.finish().await?;
//! assert_eq!(bytes, b"[\"a\",1]\n[\"b\",2]\n");
//!
//! let lines = Json::default().lines::<(String, u32)>(&bytes[..]);
//! assert_eq!(lines.try_collect::<Vec<_>>().await?.len(), 2);
//! # Ok::<(), dayzero::json::JsonError>(())
//! # })?;
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! # From an upload, the storage or a URL
//!
//! All three are streams of bytes. `StreamReader` from the crate `tokio-util`, with its feature
//! `io`, turns one into a reader, so that a large file is never in memory as a whole:
//!
//! ```no_run
//! # #[cfg(feature = "http")]
//! # mod example {
//! use std::io;
//!
//! use dayzero::{http::Http, json, prelude::*};
//! use futures::TryStreamExt;
//! use tokio_util::io::StreamReader;
//!
//! # #[derive(serde::Deserialize)]
//! # struct Order { id: u64 }
//! async fn import(mut form: Upload, files: Storage, http: Http) -> Result<()> {
//!     // The file of a form. A mistake in it is a 400 or 422 for the caller.
//!     let file = form.file("orders").await?.map_err(io::Error::other);
//!     let mut orders = json::Json::default().array::<Order>(StreamReader::new(file));
//!     while let Some(order) = orders.try_next().await? {
//!         println!("{}", order.id);
//!     }
//!
//!     // A file of the app's own. A mistake in it is a 500, and the log says which.
//!     let file = files.read("orders.json").await?.map_err(io::Error::other);
//!     let orders = json::Json::default().array::<Order>(StreamReader::new(file));
//!     let orders: Vec<_> = orders.try_collect().await.map_err(Error::internal)?;
//!
//!     // `send_streaming`, or all of it has to arrive within the time limit of the call.
//!     let answer = http.get("https://example.com/orders.json").send_streaming().await?;
//!     let body = answer.error_for_status()?.stream().map_err(io::Error::other);
//!     let orders = json::Json::default().array::<Order>(StreamReader::new(body));
//! #   let _: Vec<_> = orders.try_collect().await.map_err(Error::internal)?;
//!     Ok(())
//! }
//! # }
//! ```

mod array;
mod error;
mod input;
mod lines;
mod phase;

use std::path::Path;

pub use array::JsonArray;
pub use error::JsonError;
use futures::stream::BoxStream;
pub use lines::JsonLinesWriter;
use serde::de::DeserializeOwned;
use tokio::io::{AsyncRead, AsyncWrite};

/// Items read from newline-delimited JSON. An ordinary stream, so all of
/// [`futures::TryStreamExt`] works.
pub type JsonStream<'a, T> = BoxStream<'a, Result<T, JsonError>>;

/// How to read JSON. `Json::default()` is right for most input.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Json {
    /// Largest item to read, in bytes. 16 MiB by default. For an array in an object, it
    /// also limits the other fields together, since they are kept in memory.
    pub max_item_bytes: usize,
}

impl Default for Json {
    fn default() -> Self {
        Self {
            max_item_bytes: 16 * 1024 * 1024,
        }
    }
}

impl Json {
    /// Read the items of a document that is one array.
    ///
    /// An item that does not fit `T` gives an error, and the stream then goes on with the
    /// next one, so a caller can skip bad items. Any other error ends the stream.
    pub fn array<'a, T: DeserializeOwned>(
        &self,
        reader: impl AsyncRead + Send + 'a,
    ) -> JsonArray<'a, T> {
        JsonArray::new(Box::pin(reader), None, self.max_item_bytes)
    }

    /// Read the items of the array in `field` of a document that is an object. The other
    /// fields are available from [`JsonArray::field`].
    ///
    /// It is an error if the field is missing, not an array or there twice. Errors are
    /// otherwise as in [`array`](Self::array).
    pub fn array_in<'a, T: DeserializeOwned>(
        &self,
        reader: impl AsyncRead + Send + 'a,
        field: impl Into<String>,
    ) -> JsonArray<'a, T> {
        JsonArray::new(Box::pin(reader), Some(field.into()), self.max_item_bytes)
    }

    /// Read newline-delimited JSON: one value on each line, which ends with `\n` or `\r\n`.
    /// Blank lines are skipped.
    ///
    /// A line that is not JSON or does not fit `T` gives an error, and the stream then
    /// goes on with the next line. A failed read or a line that is too long ends it.
    pub fn lines<'a, T>(&self, reader: impl AsyncRead + Send + 'a) -> JsonStream<'a, T>
    where
        T: DeserializeOwned + Send + 'a,
    {
        lines::read(Box::pin(reader), self.max_item_bytes)
    }

    /// Write newline-delimited JSON to `writer`. For bytes in memory, pass `Vec::new()`.
    pub fn lines_writer<W: AsyncWrite + Unpin>(&self, writer: W) -> JsonLinesWriter<W> {
        JsonLinesWriter::new(writer)
    }

    /// Write newline-delimited JSON to a file, replacing it.
    ///
    /// The lines go to a temporary file in the same directory, which takes the place of
    /// `path` in [`finish`](JsonLinesWriter::finish). Readers never see part of a file, and
    /// an unfinished or failed write leaves the old one untouched.
    pub async fn write_lines_file(
        &self,
        path: impl AsRef<Path>,
    ) -> Result<JsonLinesWriter<tokio::fs::File>, JsonError> {
        JsonLinesWriter::create(path.as_ref()).await
    }
}
