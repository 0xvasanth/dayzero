//! Holds a job of the starter in the middle.

use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::time::Duration;

use tokio::net::unix::pipe;
use tokio::time::{sleep, timeout};

use super::LIMIT;

/// A picture that no job can finish reading: a pipe in the place of the file, which gives nothing
/// for as long as this test holds its other end.
pub struct HeldPicture {
    file: PathBuf,
    content: Vec<u8>,
    end: Option<pipe::Sender>,
}

impl HeldPicture {
    /// Replaces a stored picture. `release` puts it back.
    pub fn instead_of(file: PathBuf) -> Self {
        let content = fs::read(&file).unwrap();
        fs::remove_file(&file).unwrap();
        let made = Command::new("mkfifo").arg(&file).status();
        assert!(made.unwrap().success());
        Self {
            file,
            content,
            end: None,
        }
    }

    /// Wait until a job is in the middle of reading it.
    pub async fn is_read(&mut self) {
        let opens = async {
            loop {
                // This fails while nobody has the pipe open to read.
                if let Ok(end) = pipe::OpenOptions::new().open_sender(&self.file) {
                    return end;
                }
                sleep(Duration::from_millis(20)).await;
            }
        };
        let end = timeout(LIMIT, opens).await;
        self.end = Some(end.expect("no job reads the picture"));
    }

    /// Put the file back. Whoever still reads the pipe gets the content too.
    pub fn release(self) {
        let new = self.file.with_extension("back");
        fs::write(&new, &self.content).unwrap();
        fs::rename(&new, &self.file).unwrap();
        if let Some(end) = self.end {
            // Nobody is left to read it, unless a very slow machine gave the job away before.
            let _ = end.try_write(&self.content);
        }
    }
}
