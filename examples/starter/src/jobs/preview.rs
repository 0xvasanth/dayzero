//! Makes the preview of a picture. It is a job, because nobody should wait for that.

use dayzero::http::Http;
use dayzero::prelude::*;
use serde::{Deserialize, Serialize};

use crate::schema::notes::PreviewReady;

pub const PREVIEW: JobName<NewPicture> = JobName::new("make-preview");
pub const LARGEST_PICTURE: usize = 5 * 1024 * 1024;

/// What the job has to know.
#[derive(Serialize, Deserialize)]
pub struct NewPicture {
    /// The id of the note.
    pub note: i64,
    pub caption: Option<String>,
}

/// The section `webhooks` of the settings: who hears about what happens here.
#[derive(Clone, Deserialize)]
pub struct Webhooks {
    /// The address that gets a [`PreviewReady`]. Nobody does if it is empty.
    preview_ready: String,
}

/// It can run twice for one picture, and then writes the same file and calls the webhook again.
pub async fn make_preview(
    files: Storage,
    http: Http,
    State(webhooks): State<Webhooks>,
    Job(NewPicture { note, caption }): Job<NewPicture>,
) -> Result<()> {
    let picture = format!("pictures/{note}");
    let mut preview = describe(&files.get(&picture, LARGEST_PICTURE).await?);
    if let Some(caption) = caption {
        preview = format!("{caption}: {preview}");
    }
    files.put(&format!("previews/{note}"), preview).await?;
    if !webhooks.preview_ready.is_empty() {
        let call = http.post(&webhooks.preview_ready);
        let answer = call.json(&PreviewReady { note }).send().await?;
        answer.error_for_status()?;
    }
    Ok(())
}

/// A preview in words. To make a smaller picture, call a library such as `image` here.
///
/// The first bytes say what the file is. Its name and its content type are only what the caller
/// claims.
fn describe(picture: &[u8]) -> String {
    let kind = match picture {
        [0x89, b'P', b'N', b'G', ..] => "PNG",
        [0xff, 0xd8, 0xff, ..] => "JPEG",
        [b'G', b'I', b'F', b'8', ..] => "GIF",
        _ => "unknown kind",
    };
    format!("{kind}, {} bytes", picture.len())
}

#[cfg(test)]
mod tests {
    use super::describe;

    #[test]
    fn the_first_bytes_say_what_a_picture_is() {
        assert_eq!(describe(b"\x89PNG\r\n"), "PNG, 6 bytes");
        assert_eq!(describe(b"\xff\xd8\xff"), "JPEG, 3 bytes");
        assert_eq!(describe(b"<svg/>"), "unknown kind, 6 bytes");
        assert_eq!(describe(b""), "unknown kind, 0 bytes");
    }
}
