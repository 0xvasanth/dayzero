//! Writing CSV.

use std::path::Path;

use csv_async::{
    AsyncReaderBuilder, AsyncSerializer, AsyncWriterBuilder, ByteRecord, ErrorKind, QuoteStyle,
};
use serde::Serialize;
use tokio::io::AsyncWrite;

use crate::files::csv::sink::Sink;
use crate::files::csv::{BYTE_ORDER_MARK, Csv, CsvError};
use crate::files::file::Output;

/// Writes records as CSV. Call [`finish`](Self::finish) at the end: without it, some
/// records stay in memory and a file is not replaced.
///
/// A record that cannot be written makes this writer fail for good, so that an incomplete
/// file never replaces a good one.
pub struct CsvWriter<W> {
    csv: Csv,
    output: Output<W>,
    serializer: AsyncSerializer<Sink>,
    sink: Sink,
    records: u64,
    failed: bool,
}

impl<W: AsyncWrite + Unpin> CsvWriter<W> {
    pub(super) fn new(csv: &Csv, writer: W) -> Result<Self, CsvError> {
        Self::with_output(csv, Output::new(writer))
    }

    fn with_output(csv: &Csv, output: Output<W>) -> Result<Self, CsvError> {
        csv.check()?;
        let mut format = AsyncWriterBuilder::new();
        if needs_rewrite(csv) {
            // First in the default format. With quotes around every cell, because `rewrite` would
            // drop a byte order mark that begins its input.
            format.quote_style(QuoteStyle::Always);
        } else {
            format
                .delimiter(csv.delimiter)
                .quote(csv.quote)
                .comment(csv.comment);
        }
        let sink = Sink::default();
        let serializer = format
            .has_headers(csv.headers)
            .flexible(csv.flexible)
            .create_serializer(sink.clone());
        Ok(Self {
            csv: csv.clone(),
            output,
            serializer,
            sink,
            records: 0,
            failed: false,
        })
    }

    /// Write one record: a struct, a tuple or a list of cells.
    pub async fn write<T: Serialize + ?Sized>(&mut self, record: &T) -> Result<(), CsvError> {
        if self.failed {
            return Err(CsvError::Failed);
        }
        // Stays set if this fails or the caller stops waiting halfway.
        self.failed = true;
        self.records += 1;
        // The sink is always ready, so this never waits.
        let result = self.serializer.serialize(record).await;
        result.map_err(|error| self.failure(error))?;
        let mut encoded = self.sink.take();
        if needs_rewrite(&self.csv) {
            encoded = self.rewrite(&encoded).await?;
        }
        if self.records == 1 && encoded.starts_with(BYTE_ORDER_MARK) {
            self.quote_first_cell(&mut encoded)?;
        }
        self.output.buffer().extend_from_slice(&encoded);
        let result = self.output.drain().await;
        result.map_err(|error| self.failure(error.into()))?;
        self.failed = false;
        Ok(())
    }

    /// Write several records.
    pub async fn write_all<T: Serialize>(
        &mut self,
        records: impl IntoIterator<Item = T>,
    ) -> Result<(), CsvError> {
        for record in records {
            self.write(&record).await?;
        }
        Ok(())
    }

    /// Write what is left, put a file in its place and return the writer.
    pub async fn finish(self) -> Result<W, CsvError> {
        if self.failed {
            return Err(CsvError::Failed);
        }
        let record = self.records;
        let result = self.output.finish().await;
        result.map_err(|error| CsvError::Io { record, error })
    }

    /// Encode what the serializer wrote again, by our own rules: the record, and the header
    /// row before the first one.
    async fn rewrite(&self, encoded: &[u8]) -> Result<Vec<u8>, CsvError> {
        let mut reader = AsyncReaderBuilder::new()
            .has_headers(false)
            .flexible(true)
            .create_reader(encoded);
        let (mut record, mut output) = (ByteRecord::new(), Vec::new());
        while reader
            .read_byte_record(&mut record)
            .await
            .map_err(|error| self.failure(error))?
        {
            for (index, cell) in record.iter().enumerate() {
                if index > 0 {
                    output.push(self.csv.delimiter);
                }
                let defused = self.csv.escape_formulas && is_formula(cell);
                let cell = [if defused { &b"'"[..] } else { b"" }, cell].concat();
                if !needs_quotes(&self.csv, &cell, index, record.len()) {
                    output.extend_from_slice(&cell);
                } else if self.csv.quoting {
                    output.extend_from_slice(&quoted(&self.csv, &cell));
                } else {
                    return Err(self.quotes_are_off(index));
                }
            }
            output.push(b'\n');
        }
        Ok(output)
    }

    /// Put quotes around a cell that begins the file with a byte order mark, or it would be
    /// taken for the mark of the file and dropped when somebody reads it.
    fn quote_first_cell(&self, encoded: &mut Vec<u8>) -> Result<(), CsvError> {
        if !self.csv.quoting {
            return Err(self.quotes_are_off(0));
        }
        // It has no quotes yet, so nothing in it needs them, and it ends here.
        let is_end = |byte: &u8| *byte == self.csv.delimiter || *byte == b'\n';
        let end = encoded.iter().position(is_end).unwrap_or(encoded.len());
        encoded.insert(end, self.csv.quote);
        encoded.insert(0, self.csv.quote);
        Ok(())
    }

    fn quotes_are_off(&self, index: usize) -> CsvError {
        CsvError::NotWritable {
            record: self.records,
            column: Some((index + 1).to_string()),
            message: "the cell needs quotes, but quoting is off".into(),
        }
    }

    fn failure(&self, error: csv_async::Error) -> CsvError {
        let record = self.records;
        let message = match error.into_kind() {
            ErrorKind::Io(error) => return CsvError::Io { record, error },
            ErrorKind::UnequalLengths {
                expected_len, len, ..
            } => format!("expected {expected_len} cells, found {len}"),
            ErrorKind::Serialize(_) => "the record cannot be written as a row of cells".into(),
            _ => "the record cannot be written".into(),
        };
        CsvError::NotWritable {
            record,
            column: None,
            message,
        }
    }
}

impl CsvWriter<tokio::fs::File> {
    pub(super) async fn create(csv: &Csv, path: &Path) -> Result<Self, CsvError> {
        csv.check()?;
        let output = Output::create(path).await;
        Self::with_output(csv, output.map_err(|error| CsvError::file(path, error))?)
    }
}

/// Whether csv-async cannot write this format. It does not write an escape character that
/// is part of a cell so that it can be read back.
fn needs_rewrite(csv: &Csv) -> bool {
    csv.escape_formulas || !csv.quoting || csv.escape.is_some()
}

fn needs_quotes(csv: &Csv, cell: &[u8], index: usize, cells: usize) -> bool {
    let special = |byte: &u8| {
        let byte = *byte;
        let quotes = csv.quoting && (byte == csv.quote || Some(byte) == csv.escape);
        byte == csv.delimiter || matches!(byte, b'\r' | b'\n') || quotes
    };
    let looks_like_comment = index == 0 && cell.first().is_some_and(|b| csv.comment == Some(*b));
    let blank_line = cells == 1 && cell.is_empty();
    looks_like_comment || blank_line || cell.iter().any(special)
}

fn quoted(csv: &Csv, cell: &[u8]) -> Vec<u8> {
    let escape = csv.escape.unwrap_or(csv.quote);
    let mut quoted = vec![csv.quote];
    for &byte in cell {
        if byte == csv.quote || byte == escape {
            quoted.push(escape);
        }
        quoted.push(byte);
    }
    quoted.push(csv.quote);
    quoted
}

fn is_formula(cell: &[u8]) -> bool {
    // Programs drop the mark if the cell comes to the start of a file.
    let cell = cell.strip_prefix(BYTE_ORDER_MARK).unwrap_or(cell);
    let suspicious = matches!(
        cell.first(),
        Some(b'=' | b'+' | b'-' | b'@' | b'\t' | b'\r' | b'\n')
    );
    // `-5` and `+1.5e3` are harmless, and must stay numbers.
    let is_number = || std::str::from_utf8(cell).is_ok_and(|cell| cell.parse::<f64>().is_ok());
    suspicious && !is_number()
}
