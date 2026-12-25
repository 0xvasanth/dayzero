//! The folder that holds the files. Everything here blocks its thread.

use std::fs::{self, DirBuilder, File};
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};

use crate::clients::storage::disk::names;
use crate::clients::storage::{FileInfo, FilePage, StorageError, input};
use crate::types::random_id;

/// The content of each file.
const FILES: &str = "files";
/// The content type of each file, under the same name.
const TYPES: &str = "types";
/// What is still being written.
const PARTIAL: &str = "partial";

pub(super) struct Folder {
    root: PathBuf,
    temporary: bool,
    /// Held while a file and its type change or are opened, so that they belong together.
    pairs: Mutex<()>,
}

impl Folder {
    pub(super) fn open(root: PathBuf) -> io::Result<Self> {
        fs::create_dir_all(&root)?;
        let folder = Self::at(root, false);
        folder.prepare()?;
        Ok(folder)
    }

    /// A new folder that only this user can read. If it cannot be created, every later call
    /// says that it is missing.
    pub(super) fn temporary() -> Self {
        let root = std::env::temp_dir().join(format!("dayzero-{}", random_id()));
        let folder = Self::at(root, true);
        let mut builder = DirBuilder::new();
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        // Not one that is there already: it could belong to somebody else.
        let created = builder.create(&folder.root).and_then(|()| folder.prepare());
        if let Err(error) = created {
            tracing::error!(folder = %folder.root.display(), %error, "could not create a temporary folder");
        }
        folder
    }

    fn at(root: PathBuf, temporary: bool) -> Self {
        Self {
            root,
            temporary,
            pairs: Mutex::new(()),
        }
    }

    #[cfg(test)]
    pub(super) fn root(&self) -> &Path {
        &self.root
    }

    fn prepare(&self) -> io::Result<()> {
        [FILES, TYPES, PARTIAL]
            .iter()
            .try_for_each(|name| fs::create_dir_all(self.root.join(name)))
    }

    pub(super) fn check(&self) -> Result<(), StorageError> {
        if self.root.join(FILES).is_dir() && self.root.join(PARTIAL).is_dir() {
            return Ok(());
        }
        Err(StorageError::MissingBucket(self.root.display().to_string()))
    }

    /// A file that has no key yet, and is deleted unless [`store`](Self::store) gives it one.
    pub(super) fn begin(&self, key: &str) -> Result<(File, Partial), StorageError> {
        let partial = Partial(self.root.join(PARTIAL).join(random_id()));
        let file = File::create_new(&partial.0).map_err(|error| self.failed("put", key, error))?;
        Ok((file, partial))
    }

    pub(super) fn store(
        &self,
        key: &str,
        content: Partial,
        content_type: &str,
    ) -> Result<(), StorageError> {
        let failed = |error| self.failed("put", key, error);
        let (file, type_file) = self.paths("put", key)?;
        for path in [&file, &type_file] {
            // Always below the folder, so there is a parent.
            fs::create_dir_all(path.parent().unwrap_or(&self.root)).map_err(failed)?;
        }
        let new_type = Partial(self.root.join(PARTIAL).join(random_id()));
        fs::write(&new_type.0, content_type).map_err(failed)?;

        let _pairs = self.lock();
        fs::rename(&new_type.0, type_file).map_err(failed)?;
        fs::rename(&content.0, file).map_err(failed)
    }

    /// The file, opened, and what is known about it.
    pub(super) fn find(&self, verb: &str, key: &str) -> Result<(File, FileInfo), StorageError> {
        let failed = |error| self.failed(verb, key, error);
        let (path, type_file) = self.paths(verb, key)?;
        let _pairs = self.lock();
        let file = File::open(path).map_err(failed)?;
        let metadata = file.metadata().map_err(failed)?;
        let info = FileInfo {
            // A file that a developer put there by hand has none.
            content_type: Some(
                fs::read_to_string(type_file).unwrap_or_else(|_| "application/octet-stream".into()),
            ),
            last_modified: modified(&metadata),
            ..FileInfo::new(key, metadata.len())
        };
        Ok((file, info))
    }

    pub(super) fn delete(&self, key: &str) -> Result<(), StorageError> {
        self.check()?;
        let (file, type_file) = self.paths("delete", key)?;
        let _pairs = self.lock();
        for path in [file, type_file] {
            match fs::remove_file(path) {
                Err(error) if error.kind() != ErrorKind::NotFound => {
                    return Err(self.failed("delete", key, error));
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// The cursor is the last key of the page before.
    pub(super) fn list(
        &self,
        prefix: &str,
        cursor: Option<&str>,
        limit: usize,
    ) -> Result<FilePage, StorageError> {
        self.check()?;
        let files = self.root.join(FILES);
        let mut found = Vec::new();
        walk(&files, &files, &mut found).map_err(|error| self.failed("list", prefix, error))?;
        found.retain(|file| {
            file.key.starts_with(prefix) && cursor.is_none_or(|cursor| file.key.as_str() > cursor)
        });
        found.sort_by(|a, b| a.key.cmp(&b.key));
        let more = found.len() > limit;
        found.truncate(limit);
        let next = found.last().filter(|_| more).map(|file| file.key.clone());
        Ok(FilePage::new(found, next))
    }

    /// Where a key's content and type are. Refuses a way that leads through a link, which could
    /// end outside the folder.
    fn paths(&self, verb: &str, key: &str) -> Result<(PathBuf, PathBuf), StorageError> {
        input::check_key(key)?;
        let name = names::path(key);
        for kind in [FILES, TYPES] {
            let mut path = self.root.join(kind);
            for part in &name {
                path.push(part);
                if path.is_symlink() {
                    return Err(StorageError::Refused {
                        operation: format!("{verb} '{key}'"),
                        message: format!("{} is a link", path.display()),
                    });
                }
            }
        }
        let path = |kind| self.root.join(kind).join(&name);
        Ok((path(FILES), path(TYPES)))
    }

    fn lock(&self) -> MutexGuard<'_, ()> {
        self.pairs.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(super) fn failed(&self, verb: &str, key: &str, error: io::Error) -> StorageError {
        let operation = format!("{verb} '{key}'");
        let message = error.to_string();
        match error.kind() {
            ErrorKind::NotFound => match self.check() {
                Ok(()) => StorageError::NotFound(key.into()),
                Err(missing) => missing,
            },
            ErrorKind::PermissionDenied => StorageError::Refused { operation, message },
            ErrorKind::InvalidFilename => {
                StorageError::InvalidInput(format!("the key is too long for this disk: {message}"))
            }
            _ => StorageError::Failed { operation, message },
        }
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        if self.temporary {
            let _ = fs::remove_dir_all(&self.root);
        }
    }
}

/// A file that is not complete. Dropping it deletes the file, unless it has moved away.
pub(super) struct Partial(PathBuf);

impl Drop for Partial {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

/// Every file below `folder` that has a key. Links are left out.
fn walk(files: &Path, folder: &Path, found: &mut Vec<FileInfo>) -> io::Result<()> {
    for entry in fs::read_dir(folder)? {
        let entry = entry?;
        let (path, kind) = (entry.path(), entry.file_type()?);
        if kind.is_dir() {
            walk(files, &path, found)?;
        } else if kind.is_file()
            && let Some(key) = path.strip_prefix(files).ok().and_then(names::key)
            // Another call may have deleted it since.
            && let Ok(metadata) = entry.metadata()
        {
            found.push(FileInfo {
                last_modified: modified(&metadata),
                ..FileInfo::new(key, metadata.len())
            });
        }
    }
    Ok(())
}

fn modified(metadata: &fs::Metadata) -> Option<jiff::Timestamp> {
    metadata.modified().ok()?.try_into().ok()
}
