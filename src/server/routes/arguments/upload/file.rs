//! One file of a web form.

use std::fmt;
use std::pin::Pin;
use std::task::{Context, Poll, ready};

use bytes::{Bytes, BytesMut};
use futures::{Stream, TryStreamExt};
use http::header;
use multer::Field;
use tokio::sync::oneshot;

use super::form::form_error;
use crate::clients::storage::{Content, TEXT};
use crate::server::routes::arguments::body::too_large;
use crate::{Error, Result};

/// The types that a browser only shows or plays. Any other could be a page with a script, which
/// would run on the address of the storage.
const HARMLESS: &[&str] = &[
    "application/pdf",
    "audio/aac",
    "audio/mp4",
    "audio/mpeg",
    "audio/ogg",
    "audio/wav",
    "audio/webm",
    "image/avif",
    "image/gif",
    "image/jpeg",
    "image/png",
    "image/webp",
    "text/plain",
    "video/mp4",
    "video/ogg",
    "video/quicktime",
    "video/webm",
];

/// One field of a web form, see [`Upload::next`](super::Upload::next).
#[derive(Debug)]
#[non_exhaustive]
pub enum FormField {
    /// A field with text.
    Text {
        /// The name of the field.
        name: String,
        /// What was filled in.
        value: String,
    },
    /// A file.
    File(FormFile),
}

/// One file of a web form.
///
/// Take it as a whole with [`bytes`](Self::bytes), or as a stream of chunks that arrive while
/// they are used, so that a large file is never in memory.
pub struct FormFile {
    /// `None` at the end, so that the form can go on while the handler still has the file.
    content: Option<Box<Field<'static>>>,
    /// Where the form waits for the rest of a file that is not read to its end.
    back: Option<oneshot::Sender<Box<Field<'static>>>>,
    field: String,
    file_name: String,
    content_type: Option<String>,
    limit: usize,
    read: usize,
}

impl FormFile {
    /// `None` if the field is not a file.
    pub(super) fn new(
        content: Box<Field<'static>>,
        field: String,
        limit: usize,
        back: oneshot::Sender<Box<Field<'static>>>,
    ) -> Option<Self> {
        let path = content.file_name()?;
        // Some clients send the whole path on their own disk.
        let file_name = path.rsplit(['/', '\\']).next()?.to_owned();
        let content_type = content.headers().get(header::CONTENT_TYPE);
        let content_type = content_type.and_then(|kind| kind.to_str().ok());
        let content_type = content_type.map(str::to_owned);
        Some(Self {
            content: Some(content),
            back: Some(back),
            field,
            file_name,
            content_type,
            limit,
            read: 0,
        })
    }

    /// The name of its field in the form.
    pub fn field(&self) -> &str {
        &self.field
    }

    /// The name of the file, as the client says it, without folders. Show it to people, but
    /// do not store the file under it: two files can have the same name.
    pub fn file_name(&self) -> &str {
        &self.file_name
    }

    /// The content type, as the client says it. It may be wrong, on purpose or not. A file that
    /// goes into storage keeps it only if a browser would not run such a file as a page.
    pub fn content_type(&self) -> Option<&str> {
        self.content_type.as_deref()
    }

    /// Accept at most this many bytes, instead of what the route allows for a body, which is 2 MiB
    /// unless a layer or a setting changes it. A larger file is a 413, for
    /// [`bytes`](Self::bytes), for the stream and on its way into storage.
    pub fn limit(mut self, bytes: usize) -> Self {
        self.limit = bytes;
        self
    }

    /// The whole file, up to its [`limit`](Self::limit).
    pub async fn bytes(mut self) -> Result<Bytes> {
        let mut all = BytesMut::new();
        while let Some(chunk) = self.try_next().await? {
            all.extend_from_slice(&chunk);
        }
        Ok(all.freeze())
    }

    fn count(&mut self, chunk: Bytes) -> Result<Bytes> {
        self.read = self.read.saturating_add(chunk.len());
        match self.read > self.limit {
            true => Err(too_large(&format!("The file `{}`", self.field), self.limit)),
            false => Ok(chunk),
        }
    }

    /// Leave the rest to the form, which has to read past it.
    fn give_back(&mut self) {
        if let (Some(content), Some(back)) = (self.content.take(), self.back.take()) {
            // Fails only if the form is gone, and then nobody reads on.
            let _ = back.send(content);
        }
    }
}

impl Drop for FormFile {
    fn drop(&mut self) {
        self.give_back();
    }
}

/// The content, as it arrives. After an error there is nothing more.
impl Stream for FormFile {
    type Item = Result<Bytes, Error>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let Some(content) = &mut self.content else {
            return Poll::Ready(None);
        };
        let next = ready!(Pin::new(content).poll_next(cx));
        let next = next.map(|chunk| self.count(chunk.map_err(form_error)?));
        match next {
            Some(Ok(_)) => {}
            // A file over its limit, for example.
            Some(Err(_)) => self.give_back(),
            None => self.content = None,
        }
        Poll::Ready(next)
    }
}

/// To store the file while it arrives.
///
/// It keeps the content type of the client if that is a common one for pictures, sound or video,
/// PDF or plain text, which a browser only shows. HTML, SVG and everything else becomes
/// `application/octet-stream`, because a browser could run it as a page. Of what stands behind
/// the name of the type, only `charset=utf-8` of a text is kept. An app that has checked the file
/// sets another type with [`Content::with_type`].
impl From<FormFile> for Content {
    fn from(file: FormFile) -> Self {
        let claimed = file.content_type.clone().unwrap_or_default();
        // Browsers add to it, as in `audio/webm;codecs=opus`. Only words of our own go on, because
        // a browser reads a stored `image/png,text/html` as a page.
        let (name, added) = claimed.split_once(';').unwrap_or((&claimed, ""));
        let mut harmless = HARMLESS.iter();
        let known = harmless.find(|known| known.eq_ignore_ascii_case(name.trim()));
        let mut added = added.split(';').map(str::trim);
        let is_utf8 = added.any(|one| one.eq_ignore_ascii_case("charset=utf-8"));
        let content = Self::uploaded(file);
        match known {
            Some(&"text/plain") if is_utf8 => content.with_type(TEXT),
            Some(known) => content.with_type(*known),
            None => content,
        }
    }
}

impl fmt::Debug for FormFile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FormFile")
            .field("field", &self.field)
            .field("file_name", &self.file_name)
            .field("content_type", &self.content_type)
            .finish_non_exhaustive()
    }
}
