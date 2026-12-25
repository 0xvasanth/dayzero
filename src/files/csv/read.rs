//! Reading CSV.

use std::{
    io, mem,
    pin::Pin,
    task::{Context, Poll, ready},
};

use csv_async::{AsyncReader, AsyncReaderBuilder, ByteRecord, DeserializeErrorKind, ErrorKind};
use futures::{StreamExt, stream, stream::BoxStream};
use serde::de::DeserializeOwned;
use tokio::io::{AsyncRead, ReadBuf};

use crate::files::csv::{BYTE_ORDER_MARK, Csv, CsvError};
use crate::files::decode;

/// Records read from CSV. An ordinary stream, so all of [`futures::TryStreamExt`] works.
pub type CsvStream<'a, T> = BoxStream<'a, Result<T, CsvError>>;

type Source<'a> = Pin<Box<dyn AsyncRead + Send + 'a>>;

pub(super) fn stream<'a, T>(csv: &Csv, source: Source<'a>) -> CsvStream<'a, T>
where
    T: DeserializeOwned + Send + 'a,
{
    if let Err(error) = csv.check() {
        return stream::iter([Err(error)]).boxed();
    }
    let input = Limited {
        source,
        limit: csv.max_record_bytes,
        read: 0,
        start: Some(Vec::new()),
    };
    let reader = AsyncReaderBuilder::new()
        .delimiter(csv.delimiter)
        .has_headers(csv.headers)
        .flexible(csv.flexible)
        .quoting(csv.quoting)
        .quote(csv.quote)
        .double_quote(csv.escape.is_none())
        .escape(csv.escape)
        .comment(csv.comment)
        .create_reader(input);
    let records = Records {
        reader,
        headers: None,
        record: ByteRecord::new(),
        number: 0,
        ended: false,
    };
    stream::unfold(records, |mut records| async move {
        let next = records.next().await?;
        Some((next, records))
    })
    .boxed()
}

struct Records<'a> {
    reader: AsyncReader<Limited<'a>>,
    headers: Option<ByteRecord>,
    record: ByteRecord,
    /// Of the record being read.
    number: u64,
    ended: bool,
}

impl Records<'_> {
    async fn next<T: DeserializeOwned>(&mut self) -> Option<Result<T, CsvError>> {
        if self.ended {
            return None;
        }
        if self.reader.has_headers() && self.headers.is_none() {
            match self.reader.byte_headers().await {
                Ok(headers) => self.headers = Some(headers.clone()),
                Err(error) => return Some(Err(self.failure(error))),
            }
        }
        self.number += 1;
        self.reader.get_mut().read = 0;
        match self.reader.read_byte_record(&mut self.record).await {
            Ok(true) => {
                let record = self.record.deserialize(self.headers.as_ref());
                Some(record.map_err(|error| self.failure(error)))
            }
            Ok(false) => {
                self.ended = true;
                None
            }
            Err(error) => Some(Err(self.failure(error))),
        }
    }

    fn failure(&mut self, error: csv_async::Error) -> CsvError {
        let record = self.number;
        let (field, message) = match error.into_kind() {
            ErrorKind::UnequalLengths {
                expected_len, len, ..
            } => (None, format!("expected {expected_len} cells, found {len}")),
            ErrorKind::Deserialize { err, .. } => (err.field(), describe(err.kind())),
            ErrorKind::Io(error) => {
                self.ended = true;
                if error.get_ref().is_some_and(|inner| inner.is::<OverLimit>()) {
                    let limit = self.reader.get_ref().limit;
                    return CsvError::TooLarge { record, limit };
                }
                return CsvError::Io { record, error };
            }
            // Byte records do not produce the others.
            other => {
                self.ended = true;
                let error = io::Error::other(format!("{other:?}"));
                return CsvError::Io { record, error };
            }
        };
        CsvError::Record {
            record,
            column: field.map(|field| self.column(field)),
            message,
        }
    }

    fn column(&self, field: u64) -> String {
        let headers = self.headers.as_ref();
        let name = usize::try_from(field)
            .ok()
            .and_then(|field| headers?.get(field))
            .filter(|name| !name.is_empty());
        match name {
            Some(name) => String::from_utf8_lossy(name).into_owned(),
            None => (field + 1).to_string(),
        }
    }
}

fn describe(error: &DeserializeErrorKind) -> String {
    match error {
        DeserializeErrorKind::Message(message) => decode::reason(message),
        // These describe the fault without quoting the cell.
        other => other.to_string(),
    }
}

#[derive(Debug, thiserror::Error)]
#[error("record too large")]
struct OverLimit;

/// Stops a record from growing without bound.
struct Limited<'a> {
    source: Source<'a>,
    limit: usize,
    /// Bytes read since the current record began. Data is read ahead only until a record
    /// is complete, so these all belong to it, except for the end of the last read.
    read: usize,
    /// The first bytes, until there are enough to recognise and drop a byte order mark. The
    /// parser only does so if the mark arrives together with what follows. Otherwise it
    /// becomes part of the first column's name, or looks like the end of the input.
    start: Option<Vec<u8>>,
}

impl Limited<'_> {
    /// Collect the first three bytes, or fewer if the input ends.
    fn poll_start(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<Vec<u8>>> {
        let start = self.start.get_or_insert_default();
        loop {
            let mut bytes = [0; 3];
            let mut buffer = ReadBuf::new(&mut bytes[start.len()..]);
            if buffer.capacity() > 0 {
                ready!(self.source.as_mut().poll_read(cx, &mut buffer))?;
            }
            if buffer.filled().is_empty() {
                return Poll::Ready(Ok(mem::take(start)));
            }
            start.extend_from_slice(buffer.filled());
        }
    }
}

impl AsyncRead for Limited<'_> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        if self.read > self.limit {
            return Poll::Ready(Err(io::Error::other(OverLimit)));
        }
        // The reader's buffer always has room for three bytes; if not, they are read as is.
        if self.start.is_some() && buffer.remaining() >= 3 {
            let start = ready!(self.poll_start(cx))?;
            self.start = None;
            if start == BYTE_ORDER_MARK {
                // An empty line, which the parser skips. If what follows the mark came first, the
                // parser would drop another one from it.
                buffer.put_slice(b"\n");
                return Poll::Ready(Ok(()));
            }
            if !start.is_empty() {
                self.read += start.len();
                buffer.put_slice(&start);
                return Poll::Ready(Ok(()));
            }
        }
        let before = buffer.filled().len();
        let result = self.source.as_mut().poll_read(cx, buffer);
        self.read += buffer.filled().len() - before;
        result
    }
}
