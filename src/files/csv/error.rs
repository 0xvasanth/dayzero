//! What can go wrong with a CSV file.

use std::{io, path::Path};

use crate::Error;
use crate::error::ErrorCode;

/// Errors from reading or writing CSV. They name the record and column but never quote a
/// cell, since it may be private.
///
/// Records count from 1, without the header row.
///
/// With `?`, a file that is wrong becomes a 422 with the text of the error. That fits a file that
/// the caller sent. A file of the app's own is not the caller's mistake, so read it with
/// `.map_err(Error::internal)?`, which logs the text and answers with a 500.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum CsvError {
    /// The settings in [`Csv`](crate::files::csv::Csv) contradict each other.
    #[error("invalid csv format: {0}")]
    Format(String),
    /// A file could not be opened or created.
    #[error("cannot open {path}: {error}")]
    File {
        /// The file.
        path: String,
        /// What went wrong.
        error: io::Error,
    },
    /// Reading or writing failed.
    #[error("csv input or output failed at record {record}: {error}")]
    Io {
        /// The record being read or written.
        record: u64,
        /// What went wrong.
        error: io::Error,
    },
    /// One record is wrong.
    #[error("csv record {record}{}: {message}", place(column.as_deref()))]
    Record {
        /// The record.
        record: u64,
        /// The column's name, or its number from 1 when it has no name.
        column: Option<String>,
        /// What is wrong.
        message: String,
    },
    /// A record of the app's own does not fit into CSV, such as a map, whose cells have no order.
    #[error("csv record {record}{}: {message}", place(column.as_deref()))]
    NotWritable {
        /// The record.
        record: u64,
        /// The column's number from 1, if only one cell is the problem.
        column: Option<String>,
        /// What is wrong.
        message: String,
    },
    /// A record is larger than `max_record_bytes`. This is often a missing closing quote.
    #[error("csv record {record} is larger than {limit} bytes")]
    TooLarge {
        /// The record.
        record: u64,
        /// The limit.
        limit: usize,
    },
    /// An earlier write failed, so the output is incomplete.
    #[error("an earlier csv write failed")]
    Failed,
}

fn place(column: Option<&str>) -> String {
    column.map_or_else(String::new, |column| format!(", column `{column}`"))
}

impl CsvError {
    pub(super) fn file(path: &Path, error: io::Error) -> Self {
        let path = path.display().to_string();
        Self::File { path, error }
    }
}

impl From<CsvError> for Error {
    fn from(error: CsvError) -> Self {
        match error {
            CsvError::Record { .. } | CsvError::TooLarge { .. } => {
                Self::new(ErrorCode::ValidationError, error.to_string())
            }
            // What the reader said itself, such as that an upload is over its limit.
            CsvError::Io { record, error } => error
                .downcast()
                .unwrap_or_else(|error| Self::internal(CsvError::Io { record, error })),
            CsvError::Format(_)
            | CsvError::File { .. }
            | CsvError::NotWritable { .. }
            | CsvError::Failed => Self::internal(error),
        }
    }
}
