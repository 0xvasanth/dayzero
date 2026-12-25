//! An email as a provider gets it, with everything checked.

use std::fmt;

use crate::clients::email::{Attachment, EmailAddress};

/// A checked email, as an [`EmailProvider`](crate::email::EmailProvider) gets it. Only
/// dayzero makes one. `Debug` leaves out the addresses and contents.
#[derive(Clone)]
#[non_exhaustive]
pub struct OutgoingEmail {
    /// The sender.
    pub from: EmailAddress,
    /// Recipients.
    pub to: Vec<EmailAddress>,
    /// Recipients that everyone sees as copied.
    pub cc: Vec<EmailAddress>,
    /// Recipients that no header may show.
    pub bcc: Vec<EmailAddress>,
    /// Where replies go. Empty means the sender.
    pub reply_to: Vec<EmailAddress>,
    /// Who hears about an email that cannot be delivered. `None` means the sender.
    pub bounces_to: Option<EmailAddress>,
    /// The subject: one line, in any language. A header needs it encoded.
    pub subject: String,
    /// The plain text body. This, `html` or both are there.
    pub text: Option<String>,
    /// The HTML body.
    pub html: Option<String>,
    /// Files.
    pub attachments: Vec<Attachment>,
    /// More headers: name and value, in ASCII.
    pub headers: Vec<(String, String)>,
}

impl OutgoingEmail {
    /// Everyone the email goes to: `to`, `cc` and `bcc`.
    pub fn recipients(&self) -> impl Iterator<Item = &EmailAddress> {
        self.to.iter().chain(&self.cc).chain(&self.bcc)
    }
}

impl fmt::Debug for OutgoingEmail {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OutgoingEmail")
            .field("recipients", &self.recipients().count())
            .field("attachments", &self.attachments.len())
            .finish_non_exhaustive()
    }
}
