//! Files, wherever they are kept.
//!
//! A handler asks for [`Storage`], and the settings say whether that is [`S3`], [`Gcs`] or, for
//! development and tests, [`Disk`]. All three give the same answers. An app can also bring a
//! [`StorageProvider`] of its own.
//!
//! What only one provider can do is on its own type, which [`Storage::provider`] returns.
#![cfg_attr(
    not(all(feature = "s3", feature = "gcs")),
    allow(rustdoc::broken_intra_doc_links)
)]

mod client;
mod content;
mod disk;
mod error;
mod file_info;
#[cfg(feature = "gcs")]
pub mod gcs;
mod input;
#[cfg(feature = "s3")]
mod s3;

pub use client::Storage;
pub use content::Content;
pub(crate) use content::TEXT;
pub use disk::Disk;
pub use error::StorageError;
pub use file_info::{FileInfo, FilePage};
#[cfg(feature = "gcs")]
pub use gcs::client::Gcs;
#[cfg(feature = "s3")]
pub use s3::S3;

use std::{any::Any, time::Duration};

use async_trait::async_trait;

/// A service that keeps files, each under a key, in one bucket.
///
/// Handlers use [`Storage`], which checks keys, content types and times before it calls the
/// provider, so a provider need not.
///
/// # What a provider promises
///
/// 1. Any key works, also one with spaces, other alphabets or `//`. `a` and `a/b` are two files
///    that do not disturb each other, and so are `a` and `A`.
/// 2. A file appears, or replaces the one before, only once it is complete.
/// 3. A file that is not there is [`StorageError::NotFound`], except for
///    [`delete`](Self::delete), which then succeeds.
/// 4. A bucket that is not there is [`StorageError::MissingBucket`]. Only
///    [`info`](Self::info) may take it for a missing file, because S3 does not tell the two
///    apart there.
/// 5. Every call to the service has a time limit.
///
/// An app can bring its own. The trait needs `#[async_trait]`, from the crate `async-trait` in the
/// `Cargo.toml` of the app, and [`App::provide`](crate::App::provide) takes the [`Storage`] around
/// it. [`EmailProvider`](crate::email::EmailProvider) has an example.
#[async_trait]
pub trait StorageProvider: Any + Send + Sync {
    /// Store a file, replacing the one that is there. If `content` returns an error, that is
    /// the error of this call, and nothing changes.
    async fn put(&self, key: &str, content: Content) -> Result<(), StorageError>;

    /// Read a file. The content has its type, and its length if the service tells it.
    async fn read(&self, key: &str) -> Result<Content, StorageError>;

    /// Look up a file without reading it.
    async fn info(&self, key: &str) -> Result<FileInfo, StorageError>;

    /// Delete a file, if it is there.
    async fn delete(&self, key: &str) -> Result<(), StorageError>;

    /// List the files whose keys start with `prefix`, ordered by the bytes of their keys.
    /// `limit` is from 1 to 1000, and `cursor` is the [`next`](FilePage::next) of the page
    /// before.
    async fn list(
        &self,
        prefix: &str,
        cursor: Option<&str>,
        limit: u16,
    ) -> Result<FilePage, StorageError>;

    /// A signed address to read the file. [`StorageError::Unsupported`] if there is no such
    /// thing.
    async fn download_url(&self, key: &str, valid_for: Duration) -> Result<String, StorageError>;

    /// A signed address that takes the file with an HTTP `PUT`.
    async fn upload_url(
        &self,
        key: &str,
        content_type: &str,
        valid_for: Duration,
    ) -> Result<String, StorageError>;

    /// The lasting address of a file that everyone may read.
    fn public_url(&self, key: &str) -> Result<String, StorageError>;

    /// Check that the bucket exists and that the credentials reach it.
    async fn check(&self) -> Result<(), StorageError>;
}
