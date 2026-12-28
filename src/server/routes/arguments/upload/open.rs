//! A field of a form that has not arrived whole.

use bytes::BytesMut;
use multer::Field;

use super::file::FormField;
use super::form::{form_error, invalid};
use crate::Result;
use crate::server::routes::arguments::body::too_large;

/// What a field takes in memory beside its name and its text.
const FIELD_OVERHEAD: usize = 48;

/// The field that is being read.
///
/// The form keeps it, and not the call that reads it. A handler can give up waiting for that call,
/// and the next one then goes on where it stopped.
pub(super) enum Open {
    Text {
        name: String,
        field: Box<Field<'static>>,
        /// What has arrived of it.
        text: BytesMut,
    },
    /// A file, or the rest of one, that nobody wants. It can be long.
    Unwanted(Box<Field<'static>>),
}

impl Open {
    pub fn text(name: String, field: Box<Field<'static>>, room: &mut Room) -> Result<Self> {
        room.take(name.len() + FIELD_OVERHEAD)?;
        let text = BytesMut::new();
        Ok(Self::Text { name, field, text })
    }

    /// Read the field to its end.
    pub async fn read(&mut self, room: &mut Room) -> Result<()> {
        match self {
            Self::Text { field, text, .. } => {
                while let Some(chunk) = field.chunk().await.map_err(form_error)? {
                    room.take(chunk.len())?;
                    text.extend_from_slice(&chunk);
                }
            }
            Self::Unwanted(field) => while field.chunk().await.map_err(form_error)?.is_some() {},
        }
        Ok(())
    }

    /// The same field, to be read past.
    pub fn unwanted(self) -> Self {
        match self {
            Self::Text { field, .. } | Self::Unwanted(field) => Self::Unwanted(field),
        }
    }

    /// The field, if somebody wants it.
    pub fn finish(self) -> Result<Option<FormField>> {
        let Self::Text { name, text, .. } = self else {
            return Ok(None);
        };
        let value = String::from_utf8(text.into());
        let value = value.map_err(|_| invalid("The text in the form is not valid UTF-8"))?;
        Ok(Some(FormField::Text { name, value }))
    }
}

/// How much text the form may still bring.
pub(super) struct Room {
    left: usize,
    limit: usize,
}

impl Room {
    pub fn new(limit: usize) -> Self {
        Self { left: limit, limit }
    }

    fn take(&mut self, bytes: usize) -> Result<()> {
        let left = self.left.checked_sub(bytes);
        self.left = left.ok_or_else(|| too_large("The text in the form", self.limit))?;
        Ok(())
    }
}
