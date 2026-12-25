//! The form itself: finding its fields in the order they arrive.

use std::collections::VecDeque;
use std::error::Error as _;
use std::mem;
use std::sync::Arc;

use http::header;
use multer::{Field, Multipart};
use tokio::sync::oneshot;

use super::file::FormFile;
use super::open::{Open, Room};
use super::source::{Flow, HeadersTooLarge, Source};
use crate::clients::Clients;
use crate::error::ErrorCode;
use crate::server::routes::arguments::body::{broke_off, limit, unexpected_type};
use crate::server::routes::{Argument, Needs, Request};
use crate::{Error, Result};

/// A web form with files, read as it arrives.
///
/// ```
/// use dayzero::{Result, server::routes::Upload};
///
/// async fn add_picture(mut form: Upload) -> Result<String> {
///     let title = form.text("title").await?;
///     let picture = form.file("picture").await?.limit(10 << 20);
///     let size = picture.bytes().await?.len();
///     Ok(format!("{title}: {size} bytes"))
/// }
/// ```
///
/// Text can be asked for in any order. A file is not kept in memory, so it has to be used
/// when its turn comes: asking for something that the client sent after a file which is not
/// used yet is a 400 that says so. In a web page, put the text fields above the file.
///
/// Nothing is lost when a handler gives up waiting for one of the methods here, for example with
/// [`timeout`](tokio::time::timeout). It can ask again.
///
/// All text together can be as large as any body that is read into memory: 2 MiB, unless a
/// setting or a layer changes it. So can each file, also one that goes straight into storage, if
/// [`FormFile::limit`] does not set another limit for it.
pub struct Upload {
    form: Multipart<'static>,
    flow: Arc<Flow>,
    /// The most bytes of a file whose handler sets no limit.
    limit: usize,
    /// For all text together.
    room: Room,
    /// The field that is being read.
    open: Option<Open>,
    /// Text that arrived while something else was looked for.
    kept: VecDeque<(String, String)>,
    /// The field of the file that was handed out last.
    last_file: String,
    /// What the handler has left of that file.
    unread: Option<oneshot::Receiver<Box<Field<'static>>>>,
}

/// One field of a web form, see [`Upload::next`].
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

impl Argument<Request> for Upload {
    fn needs(needs: &mut Needs) {
        needs.body::<Self>();
    }

    async fn take(request: &mut Request, _: &Clients) -> Result<Self> {
        let kind = request.headers().get(header::CONTENT_TYPE);
        let kind = kind.and_then(|kind| kind.to_str().ok()).unwrap_or_default();
        let boundary = multer::parse_boundary(kind).map_err(|error| match error {
            multer::Error::NoBoundary => invalid("The content type of the form has no boundary"),
            _ => unexpected_type("multipart/form-data"),
        })?;
        let limit = limit(request);
        let flow = Arc::new(Flow::new());
        let source = Source::new(mem::take(request.body_mut()), Arc::clone(&flow));
        Ok(Self {
            form: Multipart::new(source, boundary),
            flow,
            limit,
            room: Room::new(limit),
            open: None,
            kept: VecDeque::new(),
            last_file: String::new(),
            unread: None,
        })
    }
}

impl Upload {
    /// The file in the field `name`. If there is none, or nobody chose one, that is a 422.
    ///
    /// For a field with several files, call it once for each.
    pub async fn file(&mut self, name: &str) -> Result<FormFile> {
        let file = self.optional_file(name).await?;
        file.ok_or_else(|| missing(format!("The form has no file `{name}`")))
    }

    /// The file in the field `name`, or `None`.
    pub async fn optional_file(&mut self, name: &str) -> Result<Option<FormFile>> {
        while let Some(field) = self.read(Some(name)).await? {
            match field {
                FormField::File(file) if file.field() == name => return Ok(Some(file)),
                FormField::File(file) => return Err(wrong_order(name, file.field())),
                FormField::Text { name, value } => self.kept.push_back((name, value)),
            }
        }
        Ok(None)
    }

    /// The text in the field `name`. If there is no such field, that is a 422.
    pub async fn text(&mut self, name: &str) -> Result<String> {
        let text = self.optional_text(name).await?;
        text.ok_or_else(|| missing(format!("The form has no field `{name}`")))
    }

    /// The text in the field `name`, or `None`.
    pub async fn optional_text(&mut self, name: &str) -> Result<Option<String>> {
        if let Some(at) = self.kept.iter().position(|(known, _)| known == name) {
            return Ok(self.kept.remove(at).map(|(_, value)| value));
        }
        while let Some(field) = self.read(Some(name)).await? {
            match field {
                FormField::Text { name: known, value } if known == name => return Ok(Some(value)),
                FormField::Text { name, value } => self.kept.push_back((name, value)),
                FormField::File(file) => return Err(wrong_order(name, file.field())),
            }
        }
        Ok(None)
    }

    /// The next field, for a form whose fields are not known before. `None` at the end.
    ///
    /// Use up or drop a file before asking for the next field.
    pub async fn next(&mut self) -> Result<Option<FormField>> {
        match self.kept.pop_front() {
            Some((name, value)) => Ok(Some(FormField::Text { name, value })),
            None => self.read(None).await,
        }
    }

    /// Read the next field from the body. `wanted` is what the handler is looking for.
    async fn read(&mut self, wanted: Option<&str>) -> Result<Option<FormField>> {
        loop {
            if let Some(Ok(rest)) = self.unread.as_mut().map(|unread| unread.try_recv()) {
                self.open = Some(Open::Unwanted(rest));
            }
            if let Some(text) = self.finish_open().await? {
                return Ok(Some(text));
            }
            self.flow.next_field();
            let field = self.form.next_field().await;
            // Also after an error: the handler may still read the file before.
            self.flow.content();
            let field = match field {
                Ok(Some(field)) => Box::new(field),
                Ok(None) => return Ok(None),
                Err(multer::Error::LockFailure) => return Err(self.file_in_use(wanted)),
                Err(error) => return Err(form_error(error)),
            };
            let Some(name) = field.name().map(str::to_owned) else {
                return Err(invalid("A field of the form has no name"));
            };
            match field.file_name() {
                None => self.open = Some(Open::text(name, field, &mut self.room)?),
                // This is how a browser sends a file field in which nobody chose a file.
                Some("") => self.open = Some(Open::Unwanted(field)),
                Some(_) => {
                    self.last_file.clone_from(&name);
                    let (back, unread) = oneshot::channel();
                    self.unread = Some(unread);
                    let file = FormFile::new(field, name, self.limit, back);
                    return Ok(file.map(FormField::File));
                }
            }
        }
    }

    /// Read the open field to its end, and hand it out if it is a text.
    async fn finish_open(&mut self) -> Result<Option<FormField>> {
        let Some(open) = &mut self.open else {
            return Ok(None);
        };
        let read = open.read(&mut self.room).await;
        // Only now: a call that is given up while it reads leaves the field for the next one.
        let open = self.open.take();
        if let Err(error) = read {
            // What is left of a text that is too long can be long too.
            self.open = open.map(Open::unwanted);
            return Err(error);
        }
        open.map_or(Ok(None), Open::finish)
    }

    /// The handler still holds a file, and what it asks for comes after it.
    fn file_in_use(&self, wanted: Option<&str>) -> Error {
        if let Some(wanted) = wanted {
            return wrong_order(wanted, &self.last_file);
        }
        let file = &self.last_file;
        tracing::error!(
            file,
            "`Upload::next` was called while the file before is still in use"
        );
        Error::new(ErrorCode::InternalServerError, "Something went wrong")
    }
}

pub(super) fn form_error(error: multer::Error) -> Error {
    match error {
        multer::Error::StreamReadFailed(cause) if cause.is::<HeadersTooLarge>() => {
            invalid(cause.to_string())
        }
        multer::Error::StreamReadFailed(cause) => broke_off(&*cause),
        error => {
            tracing::debug!(error = error.source(), "a form is broken: {error}");
            invalid(format!("The form could not be read: {error}"))
        }
    }
}

fn wrong_order(wanted: &str, file: &str) -> Error {
    invalid(format!(
        "In the form, `{wanted}` has to come before the file `{file}`"
    ))
}

fn missing(text: String) -> Error {
    Error::new(ErrorCode::RequiredFieldMissing, text)
}

pub(super) fn invalid(text: impl Into<String>) -> Error {
    Error::new(ErrorCode::InvalidFormat, text)
}
