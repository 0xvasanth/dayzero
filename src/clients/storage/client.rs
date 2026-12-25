//! The client that a handler asks for, whichever provider the settings name.

use std::any::Any;
use std::fmt;
use std::marker::PhantomData;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;

use crate::clients::storage::{
    Content, Disk, FileInfo, FilePage, StorageError, StorageProvider, input,
};
use crate::clients::{Main, Name};
use crate::config::{Config, StorageConfig, StorageKind};
use crate::runtime::HealthCheck;

/// Keeps files in the place that the settings name. Clones share one connection.
///
/// `Storage` is the one in the `storage` section, and `Storage<Avatars>` the one under
/// `storage.named.avatars`.
///
/// ```
/// use dayzero::storage::{Content, Storage};
///
/// # #[tokio::main(flavor = "current_thread")]
/// # async fn main() -> dayzero::Result<()> {
/// let files = Storage::temporary();
/// files.put("notes/1.txt", "Buy milk").await?;
/// files.put("logo.png", Content::from(vec![1, 2, 3]).with_type("image/png")).await?;
///
/// assert_eq!(files.get("notes/1.txt", 1024).await?, "Buy milk");
/// assert_eq!(files.info("logo.png").await?.size, 3);
/// # Ok(())
/// # }
/// ```
pub struct Storage<N = Main> {
    provider: Arc<dyn StorageProvider>,
    name: PhantomData<fn(N)>,
}

impl Storage {
    /// Use a provider of your own.
    pub fn new(provider: impl StorageProvider) -> Self {
        Self {
            provider: Arc::new(provider),
            name: PhantomData,
        }
    }

    /// Connect to the provider that `section` names, with what it shares with other services
    /// from `config`. Nothing is sent yet; [`check`](Self::check) finds out whether it works.
    #[allow(unused_variables)] // Without a provider's feature, nothing reads the shared sections.
    pub async fn connect(section: &StorageConfig, config: &Config) -> Result<Self, StorageError> {
        if let Some(name) = section.missing() {
            return Err(StorageError::InvalidConfig(format!("`{name}` is empty")));
        }
        match section.provider {
            #[cfg(feature = "s3")]
            StorageKind::S3 => Ok(Self::new(super::S3::connect(section, config).await?)),
            #[cfg(not(feature = "s3"))]
            StorageKind::S3 => Err(missing_feature("s3")),
            #[cfg(feature = "gcs")]
            StorageKind::Gcs => Ok(Self::new(super::Gcs::connect(section, config).await?)),
            #[cfg(not(feature = "gcs"))]
            StorageKind::Gcs => Err(missing_feature("gcs")),
            StorageKind::Disk => Ok(Self::new(Disk::connect(section)?)),
        }
    }

    /// Files in a new folder under the system's temporary folder, for tests. The folder is
    /// deleted when the last clone is dropped.
    pub fn temporary() -> Self {
        Self::new(Disk::temporary())
    }

    /// The same storage under the name `N`, for what stands under `storage.named`.
    pub fn named<N: Name>(self) -> Storage<N> {
        Storage {
            provider: self.provider,
            name: PhantomData,
        }
    }
}

impl<N: Name> Storage<N> {
    /// Store a file, replacing the one that is there. It appears only once it is complete, and
    /// if anything goes wrong the old one stays.
    ///
    /// A key has 1 to 1024 bytes. It is usually a path such as `pictures/42.png`, without a `/`
    /// at the start and without `.` or `..` as a part.
    pub async fn put(&self, key: &str, content: impl Into<Content>) -> Result<(), StorageError> {
        input::check_key(key)?;
        let content = content.into();
        input::check_type(content.content_type())?;
        self.provider.put(key, content.checked()).await
    }

    /// Read a whole file into memory, if it has at most `max_bytes`. With `?`, a file that is not
    /// there is a 500, and [`read`](Self::read) shows how to make it a 404.
    pub async fn get(&self, key: &str, max_bytes: usize) -> Result<Bytes, StorageError> {
        let content = self.read(key).await?.collect(max_bytes).await?;
        content.ok_or_else(|| StorageError::TooLarge {
            key: key.into(),
            max_bytes,
        })
    }

    /// Read a file of any size piece by piece. The [`Content`] is a stream, and also knows the
    /// type and the length. It is complete only when the stream ends without an error.
    ///
    /// With `?`, a file that is not there is a 500. When the caller picks the file, say 404:
    ///
    /// ```
    /// # use dayzero::{Error, storage::*};
    /// # async fn show(files: Storage) -> dayzero::Result<Content> {
    /// Ok(match files.read("pictures/42.png").await {
    ///     Err(StorageError::NotFound(_)) => return Err(Error::not_found("picture")),
    ///     read => read?,
    /// })
    /// # }
    /// ```
    pub async fn read(&self, key: &str) -> Result<Content, StorageError> {
        input::check_key(key)?;
        self.provider.read(key).await
    }

    /// Look up the size and type of a file without reading it.
    pub async fn info(&self, key: &str) -> Result<FileInfo, StorageError> {
        input::check_key(key)?;
        self.provider.info(key).await
    }

    /// Delete a file. Deleting one that does not exist succeeds.
    pub async fn delete(&self, key: &str) -> Result<(), StorageError> {
        input::check_key(key)?;
        self.provider.delete(key).await
    }

    /// List the files whose keys start with `prefix`, at most `limit` at a time and never more
    /// than 1000. Start without a `cursor`, then pass the [`next`](FilePage::next) of each page.
    /// Only a page without `next` is the last one, however few files it holds.
    ///
    /// ```
    /// # use dayzero::storage::{Storage, StorageError};
    /// # async fn example(files: Storage) -> Result<(), StorageError> {
    /// let mut cursor = None;
    /// loop {
    ///     let page = files.list("pictures/", cursor.as_deref(), 100).await?;
    ///     for file in page.files {
    ///         println!("{} has {} bytes", file.key, file.size);
    ///     }
    ///     cursor = page.next;
    ///     if cursor.is_none() {
    ///         return Ok(());
    ///     }
    /// }
    /// # }
    /// ```
    pub async fn list(
        &self,
        prefix: &str,
        cursor: Option<&str>,
        limit: u16,
    ) -> Result<FilePage, StorageError> {
        let limit = limit.clamp(1, 1000);
        self.provider.list(prefix, cursor, limit).await
    }

    /// An address where anyone can read the file until `valid_for` has passed, at most seven
    /// days. It gives access, so do not log it. Files on disk have none.
    pub async fn download_url(
        &self,
        key: &str,
        valid_for: Duration,
    ) -> Result<String, StorageError> {
        input::check_key(key)?;
        input::check_time(valid_for)?;
        self.provider.download_url(key, valid_for).await
    }

    /// An address that takes one file with an HTTP `PUT`, under the same rules as
    /// [`download_url`](Self::download_url). The request must send exactly this `Content-Type`.
    /// The size of the file is not limited.
    pub async fn upload_url(
        &self,
        key: &str,
        content_type: &str,
        valid_for: Duration,
    ) -> Result<String, StorageError> {
        input::check_key(key)?;
        input::check_type(content_type)?;
        input::check_time(valid_for)?;
        self.provider.upload_url(key, content_type, valid_for).await
    }

    /// The lasting address of a file that everyone may read. It starts with `public_base_url`
    /// if the settings have one. Whether the file really is public is decided at the provider.
    pub fn public_url(&self, key: &str) -> Result<String, StorageError> {
        input::check_key(key)?;
        self.provider.public_url(key)
    }

    /// Check that the bucket exists and that the credentials reach it.
    pub async fn check(&self) -> Result<(), StorageError> {
        self.provider.check().await
    }

    /// The check for the health address, named `storage`, or `storage.named.avatars` for one
    /// with a name.
    pub fn health(&self) -> HealthCheck {
        let name = match N::NAME {
            "" => "storage".to_owned(),
            name => format!("storage.named.{name}"),
        };
        let provider = Arc::clone(&self.provider);
        HealthCheck::new(name, move || {
            let provider = Arc::clone(&provider);
            async move { provider.check().await }
        })
    }

    /// The provider itself, if it is a `P`, for what only that one can do.
    pub fn provider<P: StorageProvider>(&self) -> Option<&P> {
        let provider: &dyn Any = &*self.provider;
        provider.downcast_ref()
    }
}

impl<N> Clone for Storage<N> {
    fn clone(&self) -> Self {
        Self {
            provider: Arc::clone(&self.provider),
            name: PhantomData,
        }
    }
}

impl<N: Name> fmt::Debug for Storage<N> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Storage({:?})", N::NAME)
    }
}

#[cfg(any(not(feature = "s3"), not(feature = "gcs")))]
fn missing_feature(feature: &str) -> StorageError {
    StorageError::InvalidConfig(crate::clients::missing_feature("storage", feature))
}
