//! Reading and writing CSV, one record at a time.
//!
//! [`Csv`] holds the format. Reading gives a [`CsvStream`], an ordinary
//! [`futures::Stream`], from anything that implements [`AsyncRead`](tokio::io::AsyncRead):
//! bytes, a file, an upload or a download. The `json` module works the same way.
//!
//! ```
//! use dayzero::csv::Csv;
//! use futures::TryStreamExt;
//! use serde::{Deserialize, Serialize};
//!
//! #[derive(Debug, PartialEq, Serialize, Deserialize)]
//! struct Product { sku: String, price: f64 }
//!
//! # tokio::runtime::Builder::new_current_thread().build()?.block_on(async {
//! let input = "sku,price\nA-1,9.5\nB-2,12\n";
//! let mut products = Csv::default().read::<Product>(input.as_bytes());
//! while let Some(product) = products.try_next().await? {
//!     println!("{}", product.sku);
//! }
//!
//! let mut writer = Csv::default().writer(Vec::new())?;
//! writer.write(&Product { sku: "C, 3".into(), price: 1.25 }).await?;
//! assert_eq!(writer.finish().await?, b"sku,price\n\"C, 3\",1.25\n");
//! # Ok::<(), dayzero::csv::CsvError>(())
//! # })?;
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! # Batches
//!
//! [`TryStreamExt::try_chunks`](futures::TryStreamExt::try_chunks) groups records. On an
//! error it also hands back the records read before it:
//!
//! ```
//! # use futures::TryStreamExt;
//! # tokio::runtime::Builder::new_current_thread().build()?.block_on(async {
//! let ids = dayzero::csv::Csv::default().read::<(u32,)>(&b"id\n1\n2\n3\n"[..]);
//! let mut batches = ids.try_chunks(2);
//! assert_eq!(batches.try_next().await.unwrap(), Some(vec![(1,), (2,)]));
//! assert_eq!(batches.try_next().await.unwrap(), Some(vec![(3,)]));
//! # });
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! # Raw records
//!
//! Read as `Vec<String>` for the cells in order, or as `HashMap<String, String>` to look
//! them up by header. With `headers: false` the header row is the first record.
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
//! use dayzero::{csv::Csv, http::Http, prelude::*};
//! use futures::TryStreamExt;
//! use tokio_util::io::StreamReader;
//!
//! # #[derive(serde::Deserialize)]
//! # struct Product { sku: String, price: f64 }
//! async fn import(mut form: Upload, files: Storage, http: Http) -> Result<()> {
//!     // The file of a form. A mistake in it is a 422 for the caller.
//!     let file = form.file("products").await?.map_err(io::Error::other);
//!     let mut products = Csv::default().read::<Product>(StreamReader::new(file));
//!     while let Some(product) = products.try_next().await? {
//!         println!("{}", product.sku);
//!     }
//!
//!     // A file of the app's own. A mistake in it is a 500, and the log says which.
//!     let file = files.read("products.csv").await?.map_err(io::Error::other);
//!     let products = Csv::default().read::<Product>(StreamReader::new(file));
//!     let products: Vec<_> = products.try_collect().await.map_err(Error::internal)?;
//!
//!     // `send_streaming`, or all of it has to arrive within the time limit of the call.
//!     let answer = http.get("https://example.com/products.csv").send_streaming().await?;
//!     let body = answer.error_for_status()?.stream().map_err(io::Error::other);
//!     let products = Csv::default().read::<Product>(StreamReader::new(body));
//! #   let _: Vec<_> = products.try_collect().await.map_err(Error::internal)?;
//!     Ok(())
//! }
//! # }
//! ```

mod error;
mod read;
mod sink;
mod write;

use std::path::Path;

pub use error::CsvError;
pub use read::CsvStream;
use serde::de::DeserializeOwned;
use tokio::io::{AsyncRead, AsyncWrite, BufReader};
pub use write::CsvWriter;

/// U+FEFF at the start of a file, which says that the file is UTF-8 and is no part of the data.
const BYTE_ORDER_MARK: &[u8] = "\u{feff}".as_bytes();

/// The format of a CSV file, for reading and writing.
///
/// ```
/// use dayzero::csv::Csv;
///
/// let tabs = Csv { delimiter: b'\t', comment: Some(b'#'), ..Default::default() };
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Csv {
    /// Between cells. A comma by default.
    pub delimiter: u8,
    /// Whether the first row names the columns. On by default. When writing, the names
    /// are the field names of the first record, so writing no records writes no header.
    pub headers: bool,
    /// Allow records with different numbers of cells. Off by default.
    pub flexible: bool,
    /// Whether quotes are special. On by default. When off, writing a cell that would need
    /// quotes is an error.
    pub quoting: bool,
    /// The quote character. `"` by default.
    pub quote: u8,
    /// Written before a quote inside a quoted cell. By default the quote is doubled.
    pub escape: Option<u8>,
    /// Lines starting with this are skipped when reading.
    pub comment: Option<u8>,
    /// When writing, put a `'` before any cell that a spreadsheet would run as a formula.
    /// Off by default. Turn it on for exports of text that users typed and other people
    /// open in Excel or Google Sheets.
    ///
    /// Affects cells starting with `=`, `+`, `-`, `@`, a tab or a line break, also behind a
    /// byte order mark, unless the cell is a plain number. The `'` stays part of the data, so
    /// leave this off for files that programs read back.
    pub escape_formulas: bool,
    /// Largest record to read, in bytes. 16 MiB by default. Without a limit, one missing
    /// closing quote would load the rest of the input into memory.
    pub max_record_bytes: usize,
}

impl Default for Csv {
    fn default() -> Self {
        Self {
            delimiter: b',',
            headers: true,
            flexible: false,
            quoting: true,
            quote: b'"',
            escape: None,
            comment: None,
            escape_formulas: false,
            max_record_bytes: 16 * 1024 * 1024,
        }
    }
}

impl Csv {
    /// Read records from `reader`, which may be `&[u8]`.
    ///
    /// A record that does not fit `T` or has the wrong number of cells gives an error, and
    /// the stream then goes on with the next one, so a caller can skip bad records. A
    /// failed read ends the stream after its error.
    ///
    /// The input must be UTF-8 where `T` holds text. A byte order mark at the start is ignored.
    pub fn read<'a, T>(&self, reader: impl AsyncRead + Send + 'a) -> CsvStream<'a, T>
    where
        T: DeserializeOwned + Send + 'a,
    {
        read::stream(self, Box::pin(reader))
    }

    /// Read records from a file.
    pub async fn read_file<T>(
        &self,
        path: impl AsRef<Path>,
    ) -> Result<CsvStream<'static, T>, CsvError>
    where
        T: DeserializeOwned + Send + 'static,
    {
        let path = path.as_ref();
        let file = tokio::fs::File::open(path)
            .await
            .map_err(|error| CsvError::file(path, error))?;
        Ok(self.read(BufReader::with_capacity(64 * 1024, file)))
    }

    /// Write records to `writer`. For bytes in memory, pass `Vec::new()`.
    ///
    /// No byte order mark is put in front. For a program that wants one, such as Excel, write
    /// `"\u{feff}"` to `writer` first.
    pub fn writer<W: AsyncWrite + Unpin>(&self, writer: W) -> Result<CsvWriter<W>, CsvError> {
        CsvWriter::new(self, writer)
    }

    /// Write records to a file, replacing it.
    ///
    /// The records go to a temporary file in the same directory, which takes the place of
    /// `path` in [`finish`](CsvWriter::finish). Readers never see part of a file, and an
    /// unfinished or failed write leaves the old one untouched.
    pub async fn write_file(
        &self,
        path: impl AsRef<Path>,
    ) -> Result<CsvWriter<tokio::fs::File>, CsvError> {
        CsvWriter::create(self, path.as_ref()).await
    }

    fn check(&self) -> Result<(), CsvError> {
        let mut special = vec![("delimiter", self.delimiter)];
        if self.quoting {
            special.push(("quote", self.quote));
            special.extend(self.escape.map(|escape| ("escape", escape)));
        }
        special.extend(self.comment.map(|comment| ("comment", comment)));
        for (index, (name, byte)) in special.iter().enumerate() {
            if matches!(byte, b'\r' | b'\n') {
                return Err(CsvError::Format(format!("{name} cannot be a line break")));
            }
            if let Some((other, _)) = special[..index].iter().find(|(_, other)| other == byte) {
                return Err(CsvError::Format(format!("{other} and {name} are the same")));
            }
        }
        Ok(())
    }
}
