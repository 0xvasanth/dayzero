//! Files in a folder on this machine.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use futures::TryStreamExt;
use tokio::fs::File;
use tokio::io::AsyncWriteExt;

use crate::clients::storage::content::pieces;
use crate::clients::storage::disk::folder::Folder;
use crate::clients::storage::{Content, FileInfo, FilePage, StorageError, StorageProvider, input};
use crate::config::StorageConfig;

/// Files in a folder on this machine, for development and tests. Clones share the folder.
///
/// The files are in its subfolder `files`, under names close to their keys. It has no signed
/// addresses, and a public one only with `public_base_url`.
#[derive(Clone)]
pub struct Disk {
    folder: Arc<Folder>,
    public_base_url: String,
}

impl Disk {
    /// Keep files in this folder, and create it if it is not there.
    pub fn new(path: impl Into<PathBuf>) -> Result<Self, StorageError> {
        let path = path.into();
        let shown = path.display().to_string();
        let folder = Folder::open(path).map_err(|error| {
            StorageError::InvalidConfig(format!("`path`: cannot use the folder {shown}: {error}"))
        })?;
        Ok(Self {
            folder: Arc::new(folder),
            public_base_url: String::new(),
        })
    }

    pub(in crate::clients::storage) fn connect(
        section: &StorageConfig,
    ) -> Result<Self, StorageError> {
        Ok(Self {
            public_base_url: section.public_base_url.clone(),
            ..Self::new(&section.path)?
        })
    }

    pub(in crate::clients::storage) fn temporary() -> Self {
        Self {
            folder: Arc::new(Folder::temporary()),
            public_base_url: String::new(),
        }
    }

    /// Do work that blocks its thread on a thread for such work.
    async fn blocking<T: Send + 'static>(
        &self,
        work: impl FnOnce(&Folder) -> Result<T, StorageError> + Send + 'static,
    ) -> Result<T, StorageError> {
        let folder = Arc::clone(&self.folder);
        let done = tokio::task::spawn_blocking(move || work(&folder)).await;
        done.unwrap_or_else(|error| {
            Err(StorageError::Failed {
                operation: "work on the disk".into(),
                message: error.to_string(),
            })
        })
    }
}

#[async_trait]
impl StorageProvider for Disk {
    async fn put(&self, key: &str, mut content: Content) -> Result<(), StorageError> {
        let key = key.to_owned();
        let content_type = content.content_type().to_owned();
        let begun = key.clone();
        let (file, partial) = self.blocking(move |folder| folder.begin(&begun)).await?;
        let mut file = File::from_std(file);
        while let Some(piece) = content.try_next().await? {
            let written = file.write_all(&piece).await;
            written.map_err(|error| self.folder.failed("put", &key, error))?;
        }
        let flushed = file.flush().await;
        flushed.map_err(|error| self.folder.failed("put", &key, error))?;
        self.blocking(move |folder| folder.store(&key, partial, &content_type))
            .await
    }

    async fn read(&self, key: &str) -> Result<Content, StorageError> {
        let owned = key.to_owned();
        let (file, info) = self
            .blocking(move |folder| folder.find("get", &owned))
            .await?;
        let (folder, key) = (Arc::clone(&self.folder), key.to_owned());
        let pieces =
            pieces(File::from_std(file)).map_err(move |error| folder.failed("get", &key, error));
        let content = Content::of(pieces).with_length(info.size);
        Ok(content.with_type(info.content_type.unwrap_or_default()))
    }

    async fn info(&self, key: &str) -> Result<FileInfo, StorageError> {
        let key = key.to_owned();
        let found = self.blocking(move |folder| folder.find("look up", &key));
        Ok(found.await?.1)
    }

    async fn delete(&self, key: &str) -> Result<(), StorageError> {
        let key = key.to_owned();
        self.blocking(move |folder| folder.delete(&key)).await
    }

    async fn list(
        &self,
        prefix: &str,
        cursor: Option<&str>,
        limit: u16,
    ) -> Result<FilePage, StorageError> {
        let (prefix, cursor) = (prefix.to_owned(), cursor.map(str::to_owned));
        self.blocking(move |folder| folder.list(&prefix, cursor.as_deref(), limit.into()))
            .await
    }

    async fn download_url(&self, _: &str, _: Duration) -> Result<String, StorageError> {
        Err(unsupported("signed addresses"))
    }

    async fn upload_url(&self, _: &str, _: &str, _: Duration) -> Result<String, StorageError> {
        Err(unsupported("signed addresses"))
    }

    fn public_url(&self, key: &str) -> Result<String, StorageError> {
        if self.public_base_url.is_empty() {
            return Err(unsupported("public addresses without `public_base_url`"));
        }
        Ok(input::address(&self.public_base_url, key))
    }

    async fn check(&self) -> Result<(), StorageError> {
        self.blocking(Folder::check).await
    }
}

fn unsupported(what: &'static str) -> StorageError {
    StorageError::Unsupported {
        provider: "disk",
        what,
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;
    use crate::clients::storage::Storage;

    fn temporary() -> (Storage, PathBuf) {
        let disk = Disk::temporary();
        let root = disk.folder.root().to_owned();
        (Storage::new(disk), root)
    }

    fn entries(folder: &Path) -> usize {
        std::fs::read_dir(folder).unwrap().count()
    }

    #[tokio::test]
    async fn a_temporary_folder_goes_with_the_last_clone() {
        let (files, root) = temporary();
        let other = files.clone();
        files.put("a/b", "x").await.unwrap();
        drop(files);
        assert_eq!(other.get("a/b", 9).await.unwrap(), "x");
        drop(other);
        assert!(!root.exists());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn links_do_not_lead_out_of_the_folder() {
        use std::os::unix::fs::{PermissionsExt, symlink};

        let (files, root) = temporary();
        assert_eq!(root.metadata().unwrap().permissions().mode() & 0o777, 0o700);
        let (outside, elsewhere) = temporary();
        outside.put("secret", "s").await.unwrap();
        let elsewhere = elsewhere.join("files");
        symlink(&elsewhere, root.join("files/out+")).unwrap();
        symlink(elsewhere.join("secret"), root.join("files/one")).unwrap();

        for key in ["out/secret", "one"] {
            let refused = [
                files.get(key, 9).await.map(|_| ()),
                files.info(key).await.map(|_| ()),
                files.put(key, "changed").await,
                files.delete(key).await,
            ];
            for result in refused {
                assert!(
                    matches!(result, Err(StorageError::Refused { .. })),
                    "{result:?}"
                );
            }
        }
        assert_eq!(files.list("", None, 9).await.unwrap().files, []);
        assert_eq!(outside.get("secret", 9).await.unwrap(), "s");
    }

    /// Handlers can hold a `Disk` itself, so it does not count on the checks of `Storage`.
    #[tokio::test]
    async fn keys_do_not_lead_out_of_the_folder_without_the_checks_of_storage() {
        let disk = Disk::temporary();
        for key in ["..", "../x", "/etc/passwd", "a/../../x"] {
            let stored = disk.put(key, "x".into()).await;
            assert!(
                matches!(stored, Err(StorageError::InvalidInput(_))),
                "{stored:?}"
            );
        }
        assert_eq!(entries(&disk.folder.root().join("partial")), 0);
    }

    #[tokio::test]
    async fn a_file_shows_up_only_once_it_is_complete() {
        let (files, root) = temporary();
        files.put("k", "old").await.unwrap();
        let (sender, receiver) = futures::channel::mpsc::unbounded::<Result<_, String>>();
        let put = files.put("k", Content::stream(receiver));
        let watch = async {
            sender.unbounded_send(Ok("new".into())).unwrap();
            while entries(&root.join("partial")) == 0 {
                tokio::task::yield_now().await;
            }
            assert_eq!(files.get("k", 9).await.unwrap(), "old");
            assert_eq!(files.list("", None, 9).await.unwrap().files.len(), 1);
            drop(sender);
        };
        let (stored, ()) = tokio::join!(put, watch);
        stored.unwrap();
        assert_eq!(files.get("k", 9).await.unwrap(), "new");
        assert_eq!(entries(&root.join("partial")), 0);
    }

    #[tokio::test]
    async fn files_are_still_there_after_a_restart_and_a_lost_folder_is_named() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("not/there/yet");
        let open = || Storage::new(Disk::new(&path).unwrap());
        open()
            .put("a", Content::from("1").with_type("text/csv"))
            .await
            .unwrap();
        let files = open();
        assert_eq!(
            files.info("a").await.unwrap().content_type.unwrap(),
            "text/csv"
        );

        std::fs::remove_dir_all(&path).unwrap();
        let results = [
            files.check().await,
            files.put("a", "2").await,
            files.get("a", 9).await.map(|_| ()),
            files.delete("a").await,
            files.list("", None, 9).await.map(|_| ()),
        ];
        for result in results {
            let error = result.unwrap_err();
            assert!(matches!(&error, StorageError::MissingBucket(_)), "{error}");
            assert!(error.to_string().contains("not/there/yet"), "{error}");
        }
    }
}
