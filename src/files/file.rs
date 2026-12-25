//! Output shared by the CSV and JSON writers.

use std::{
    fs, io,
    path::{Path, PathBuf},
};

use tokio::io::{AsyncWrite, AsyncWriteExt};

use crate::types::random_id;

const BUFFER: usize = 64 * 1024;

/// A buffered destination, optionally a file that appears only once complete.
pub(crate) struct Output<W> {
    writer: W,
    buffer: Vec<u8>,
    pending: Option<Pending>,
}

impl<W: AsyncWrite + Unpin> Output<W> {
    pub(crate) fn new(writer: W) -> Self {
        Self {
            writer,
            buffer: Vec::new(),
            pending: None,
        }
    }

    /// Bytes not yet written. Append here, then call [`drain`](Self::drain).
    pub(crate) fn buffer(&mut self) -> &mut Vec<u8> {
        &mut self.buffer
    }

    /// Write the buffer out once it is large enough.
    pub(crate) async fn drain(&mut self) -> io::Result<()> {
        if self.buffer.len() >= BUFFER {
            self.write_out().await?;
        }
        Ok(())
    }

    /// Written bytes leave the buffer at once, so nothing is lost or repeated if the
    /// caller stops waiting and tries again.
    async fn write_out(&mut self) -> io::Result<()> {
        while !self.buffer.is_empty() {
            let written = self.writer.write(&self.buffer).await?;
            if written == 0 {
                return Err(io::ErrorKind::WriteZero.into());
            }
            self.buffer.drain(..written);
        }
        Ok(())
    }

    pub(crate) async fn finish(mut self) -> io::Result<W> {
        self.write_out().await?;
        self.writer.flush().await?;
        if let Some(pending) = self.pending {
            blocking(move || pending.commit()).await?;
        }
        Ok(self.writer)
    }
}

impl Output<tokio::fs::File> {
    /// Write to a temporary file beside `path`, which replaces `path` in `finish`.
    pub(crate) async fn create(path: &Path) -> io::Result<Self> {
        let path = path.to_owned();
        let (file, pending) = blocking(move || Pending::create(&path)).await?;
        Ok(Self {
            pending: Some(pending),
            ..Self::new(tokio::fs::File::from_std(file))
        })
    }
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> io::Result<T> + Send + 'static,
) -> io::Result<T> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(io::Error::other)?
}

/// A temporary file, deleted unless committed.
struct Pending {
    temporary: PathBuf,
    target: PathBuf,
}

impl Pending {
    fn create(path: &Path) -> io::Result<(fs::File, Self)> {
        // Write through a symbolic link instead of replacing it.
        let target = fs::canonicalize(path).unwrap_or_else(|_| path.to_owned());
        let name = target
            .file_name()
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "not a file name"))?;
        let mut temporary_name = std::ffi::OsString::from(".");
        temporary_name.push(name);
        temporary_name.push(format!(".{}.tmp", random_id()));
        // The same directory, because a rename works only within one file system.
        let temporary = target.with_file_name(temporary_name);
        let file = fs::File::create_new(&temporary)?;
        let pending = Self { temporary, target };
        // A private file must not become readable to others by being replaced.
        if let Ok(existing) = fs::metadata(&pending.target) {
            file.set_permissions(existing.permissions())?;
        }
        Ok((file, pending))
    }

    fn commit(self) -> io::Result<()> {
        // Without this, a crash could leave the new name on missing contents.
        fs::File::options()
            .append(true)
            .open(&self.temporary)?
            .sync_all()?;
        fs::rename(&self.temporary, &self.target)?;
        #[cfg(unix)]
        if let Some(directory) = self.target.parent() {
            let directory = if directory.as_os_str().is_empty() {
                Path::new(".")
            } else {
                directory
            };
            // The rename has happened. Not every file system can sync a directory.
            let _ = fs::File::open(directory).and_then(|directory| directory.sync_all());
        }
        Ok(())
    }
}

impl Drop for Pending {
    /// Does nothing after a commit, since the temporary name is gone.
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.temporary);
    }
}
