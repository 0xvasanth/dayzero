//! What is known about a file without reading it.

use jiff::Timestamp;

/// What is known about a file without reading it.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct FileInfo {
    /// The key it is stored under.
    pub key: String,
    /// Size in bytes.
    pub size: u64,
    /// Content type. A listing leaves it out.
    pub content_type: Option<String>,
    /// When it was last written.
    pub last_modified: Option<Timestamp>,
}

impl FileInfo {
    /// A file with this key and size, of which nothing else is known yet.
    pub fn new(key: impl Into<String>, size: u64) -> Self {
        Self {
            key: key.into(),
            size,
            content_type: None,
            last_modified: None,
        }
    }
}

/// One page of a listing.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct FilePage {
    /// The files, ordered by the bytes of their keys.
    pub files: Vec<FileInfo>,
    /// Pass this to get the next page. `None` on the last page.
    pub next: Option<String>,
}

impl FilePage {
    /// A page with these files.
    pub fn new(files: Vec<FileInfo>, next: Option<String>) -> Self {
        Self { files, next }
    }
}
