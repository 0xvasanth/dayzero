//! What can go wrong with a JSON file.

use std::io;

use crate::Error;
use crate::error::ErrorCode;
use crate::files::decode;

/// Errors from reading or writing JSON. They say where the fault is but never quote a
/// value, since it may be private.
///
/// Items count from 1. For newline-delimited JSON, `item` is the line number.
///
/// With `?`, a document that is wrong becomes an answer with the text of the error: a 400 if it is
/// no JSON, and a 422 if something in it does not fit. The first mistake counts. That suits a
/// document that the caller sent.
/// A file of the app's own is not the caller's mistake, so read it with
/// `.map_err(Error::internal)?`, which logs the text and answers with a 500.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum JsonError {
    /// A file could not be created.
    #[error("cannot open {path}: {error}")]
    File {
        /// The file.
        path: String,
        /// What went wrong.
        error: io::Error,
    },
    /// Reading or writing failed.
    #[error("json input or output failed at item {item}: {error}")]
    Io {
        /// The item being read or written.
        item: u64,
        /// What went wrong.
        error: io::Error,
    },
    /// The input is not JSON.
    #[error("invalid json near byte {offset}: {message}")]
    Syntax {
        /// Bytes before the fault, or before the item that has it.
        offset: u64,
        /// What is wrong.
        message: String,
    },
    /// The input ends in the middle of the document.
    #[error("the json is cut short after {length} bytes")]
    Truncated {
        /// Bytes received.
        length: u64,
    },
    /// Something follows the end of the document.
    #[error("unexpected data after the end of the json, at byte {offset}")]
    TrailingData {
        /// Where it starts.
        offset: u64,
    },
    /// There is no array where one was asked for.
    #[error("expected an array {}", place(field.as_deref()))]
    NotAnArray {
        /// The field, or `None` for the document itself.
        field: Option<String>,
    },
    /// The document has no field with the asked name, or is not an object.
    #[error("the json has no field `{0}`")]
    MissingField(String),
    /// The array's field is there twice.
    #[error("the json has the field `{0}` twice")]
    RepeatedField(String),
    /// One item is wrong.
    #[error("json item {item}: {message}")]
    Item {
        /// The item.
        item: u64,
        /// What is wrong.
        message: String,
        /// Whether it is JSON, and only does not fit the type.
        is_json: bool,
    },
    /// An item of the app's own does not fit into JSON, such as a map whose keys are lists.
    #[error("json item {item}: the item cannot be written as json")]
    NotWritable {
        /// The item.
        item: u64,
    },
    /// Another field does not have the asked type.
    #[error("json field `{name}`: {message}")]
    Field {
        /// The field.
        name: String,
        /// What is wrong.
        message: String,
    },
    /// An item, or the other fields together, are larger than `max_item_bytes`.
    #[error("json item {item} or the fields before it are larger than {limit} bytes")]
    TooLarge {
        /// The item being read.
        item: u64,
        /// The limit.
        limit: usize,
    },
    /// An earlier write failed, so the output is incomplete.
    #[error("an earlier json write failed")]
    Failed,
}

fn place(field: Option<&str>) -> String {
    match field {
        Some(field) => format!("in field `{field}`"),
        None => "as the whole document".into(),
    }
}

impl From<JsonError> for Error {
    fn from(error: JsonError) -> Self {
        match error {
            JsonError::Syntax { .. }
            | JsonError::Truncated { .. }
            | JsonError::TrailingData { .. }
            | JsonError::Item { is_json: false, .. } => {
                Self::new(ErrorCode::InvalidFormat, error.to_string())
            }
            JsonError::NotAnArray { .. }
            | JsonError::MissingField(_)
            | JsonError::RepeatedField(_)
            | JsonError::Item { .. }
            | JsonError::Field { .. }
            | JsonError::TooLarge { .. } => {
                Self::new(ErrorCode::ValidationError, error.to_string())
            }
            // What the reader said itself, such as that an upload is over its limit.
            JsonError::Io { item, error } => error
                .downcast()
                .unwrap_or_else(|error| Self::internal(JsonError::Io { item, error })),
            JsonError::File { .. } | JsonError::NotWritable { .. } | JsonError::Failed => {
                Self::internal(error)
            }
        }
    }
}

/// Describe a fault without quoting the value.
pub(super) fn describe(error: &serde_json::Error) -> String {
    let text = error.to_string();
    // serde_json appends the place, which counts within the item.
    let text = text.rfind(" at line ").map_or(&*text, |end| &text[..end]);
    let text = if error.is_data() {
        decode::reason(text)
    } else {
        text.to_owned()
    };
    match (error.line(), error.column()) {
        (0, _) | (_, 0) => text,
        (1, column) => format!("{text} (column {column})"),
        (line, column) => format!("{text} (line {line}, column {column})"),
    }
}
