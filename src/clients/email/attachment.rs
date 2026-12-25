//! A file that is sent with an email.

use std::fmt;

use crate::clients::email::EmailError;
use crate::clients::email::check::{identifier, invalid, one_line};

/// A file sent with an [`EmailMessage`](crate::email::EmailMessage). `Debug` shows only its
/// type and size.
#[derive(Clone)]
pub struct Attachment {
    file_name: String,
    content_type: String,
    content_id: Option<String>,
    bytes: Vec<u8>,
}

impl Attachment {
    /// A file to download, such as `Attachment::new("a.pdf", "application/pdf", bytes)`.
    pub fn new(
        file_name: impl Into<String>,
        content_type: impl Into<String>,
        bytes: Vec<u8>,
    ) -> Self {
        Self {
            file_name: file_name.into(),
            content_type: content_type.into(),
            content_id: None,
            bytes,
        }
    }

    /// Show the file inside the HTML body, where `<img src="cid:logo">` refers to the
    /// content ID `logo`.
    pub fn inline(mut self, content_id: impl Into<String>) -> Self {
        self.content_id = Some(content_id.into());
        self
    }

    /// The name that the reader sees.
    pub fn file_name(&self) -> &str {
        &self.file_name
    }

    /// The type, such as `application/pdf`.
    pub fn content_type(&self) -> &str {
        &self.content_type
    }

    /// The content ID, if the file is shown inside the HTML body.
    pub fn content_id(&self) -> Option<&str> {
        self.content_id.as_deref()
    }

    /// What is in the file.
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// What is in the file, without a copy.
    pub fn into_bytes(self) -> Vec<u8> {
        self.bytes
    }

    pub(super) fn check(&self) -> Result<(), EmailError> {
        one_line("attachment file name", &self.file_name)?;
        if self.file_name.is_empty() || self.file_name.contains(['/', '\\', '"']) {
            return Err(invalid(
                "an attachment's file name is empty or has a slash or quote",
            ));
        }
        one_line("attachment content type", &self.content_type)?;
        let is_type = self.content_type.is_ascii()
            && self
                .content_type
                .split_once('/')
                .is_some_and(|(kind, rest)| !kind.is_empty() && !rest.is_empty());
        if !is_type {
            return Err(invalid(
                "an attachment's content type is not like text/plain",
            ));
        }
        match &self.content_id {
            Some(id) => identifier("attachment content ID", id),
            None => Ok(()),
        }
    }
}

impl fmt::Debug for Attachment {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Attachment")
            .field("content_type", &self.content_type)
            .field("bytes", &self.bytes.len())
            .finish_non_exhaustive()
    }
}
