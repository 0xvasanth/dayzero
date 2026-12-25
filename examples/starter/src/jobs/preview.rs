//! Makes the preview of a picture. It is a job, because nobody should wait for that.

use dayzero::prelude::*;

/// The name of the job. Its content is the id of the note.
pub const PREVIEW: JobName<i64> = JobName::new("make-preview");
pub const LARGEST_PICTURE: usize = 5 * 1024 * 1024;

/// It can run twice for one picture, and then writes the same file again.
pub async fn make_preview(files: Storage, Job(id): Job<i64>) -> Result<()> {
    let picture = files
        .get(&format!("pictures/{id}"), LARGEST_PICTURE)
        .await?;
    files
        .put(&format!("previews/{id}"), describe(&picture))
        .await?;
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
