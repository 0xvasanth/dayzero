//! JSON Lines: one value on each line.

use std::{io, path::Path, pin::Pin};

use futures::{StreamExt, stream};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::ser::{Formatter, Serializer};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, BufReader};

use crate::error::is_json;
use crate::files::file::Output;
use crate::files::json::error::describe;
use crate::files::json::{JsonError, JsonStream};

type Source<'a> = Pin<Box<dyn AsyncRead + Send + 'a>>;

pub(super) fn read<'a, T>(source: Source<'a>, limit: usize) -> JsonStream<'a, T>
where
    T: DeserializeOwned + Send + 'a,
{
    let lines = Lines {
        reader: BufReader::new(source),
        line: Vec::new(),
        number: 0,
        limit,
        ended: false,
    };
    stream::unfold(lines, |mut lines| async move {
        let next = lines.next().await?;
        Some((next, lines))
    })
    .boxed()
}

struct Lines<'a> {
    reader: BufReader<Source<'a>>,
    line: Vec<u8>,
    number: u64,
    limit: usize,
    ended: bool,
}

impl Lines<'_> {
    async fn next<T: DeserializeOwned>(&mut self) -> Option<Result<T, JsonError>> {
        while !self.ended {
            self.line.clear();
            self.number += 1;
            let item = self.number;
            // Room for a line of exactly the limit and its line break.
            let most = (self.limit as u64).saturating_add(2);
            let mut reader = (&mut self.reader).take(most);
            match reader.read_until(b'\n', &mut self.line).await {
                Ok(0) => break,
                Ok(_) => {}
                Err(error) => {
                    self.ended = true;
                    return Some(Err(JsonError::Io { item, error }));
                }
            }
            let line = self.line.trim_ascii();
            if line.len() > self.limit || !self.line.ends_with(b"\n") && reader.limit() == 0 {
                self.ended = true;
                let limit = self.limit;
                return Some(Err(JsonError::TooLarge { item, limit }));
            }
            if !line.is_empty() {
                let value = serde_json::from_slice(line);
                let failure = |error: serde_json::Error| JsonError::Item {
                    item,
                    message: describe(&error),
                    is_json: is_json(line),
                };
                return Some(value.map_err(failure));
            }
        }
        self.ended = true;
        None
    }
}

/// Writes one JSON value per line. Call [`finish`](Self::finish) at the end: without it,
/// some lines stay in memory and a file is not replaced.
///
/// An item that cannot be written makes this writer fail for good, so that an incomplete
/// file never replaces a good one.
pub struct JsonLinesWriter<W> {
    output: Output<W>,
    items: u64,
    failed: bool,
}

impl<W: AsyncWrite + Unpin> JsonLinesWriter<W> {
    pub(super) fn new(writer: W) -> Self {
        Self::with_output(Output::new(writer))
    }

    fn with_output(output: Output<W>) -> Self {
        Self {
            output,
            items: 0,
            failed: false,
        }
    }

    /// Write one item, which is always one line.
    ///
    /// A line break inside a text is escaped, and one between the values of a
    /// `serde_json::value::RawValue` becomes a space. U+2028 stays as it is, although some programs
    /// take it for a line break. NaN and infinity become `null`, because JSON has no such numbers.
    pub async fn write<T: Serialize + ?Sized>(&mut self, item: &T) -> Result<(), JsonError> {
        if self.failed {
            return Err(JsonError::Failed);
        }
        // Stays set if this fails or the caller stops waiting halfway.
        self.failed = true;
        self.items += 1;
        let number = self.items;
        let mut serializer = Serializer::with_formatter(self.output.buffer(), OneLine);
        item.serialize(&mut serializer)
            .map_err(|_| JsonError::NotWritable { item: number })?;
        self.output.buffer().push(b'\n');
        let result = self.output.drain().await;
        result.map_err(|error| self.failure(error))?;
        self.failed = false;
        Ok(())
    }

    /// Write several items.
    pub async fn write_all<T: Serialize>(
        &mut self,
        items: impl IntoIterator<Item = T>,
    ) -> Result<(), JsonError> {
        for item in items {
            self.write(&item).await?;
        }
        Ok(())
    }

    /// Write what is left, put a file in its place and return the writer.
    pub async fn finish(self) -> Result<W, JsonError> {
        if self.failed {
            return Err(JsonError::Failed);
        }
        let item = self.items;
        let result = self.output.finish().await;
        result.map_err(|error| JsonError::Io { item, error })
    }

    fn failure(&self, error: io::Error) -> JsonError {
        let item = self.items;
        JsonError::Io { item, error }
    }
}

impl JsonLinesWriter<tokio::fs::File> {
    pub(super) async fn create(path: &Path) -> Result<Self, JsonError> {
        match Output::create(path).await {
            Ok(output) => Ok(Self::with_output(output)),
            Err(error) => Err(JsonError::File {
                path: path.display().to_string(),
                error,
            }),
        }
    }
}

/// Writes as `serde_json` does without white space, also what comes as finished JSON.
struct OneLine;

impl Formatter for OneLine {
    /// Only a `RawValue` comes here, with the text of whoever wrote it. Its line breaks are all
    /// between two values, because JSON does not allow one in a text, so a space means the same.
    fn write_raw_fragment<W>(&mut self, writer: &mut W, fragment: &str) -> io::Result<()>
    where
        W: io::Write + ?Sized,
    {
        let one_line = fragment.replace(['\r', '\n'], " ");
        writer.write_all(one_line.as_bytes())
    }
}
