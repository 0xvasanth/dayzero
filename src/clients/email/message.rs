//! An email as the app writes it, and the checks before it is sent.

use std::fmt;

use crate::clients::email::check::{header, invalid, one_line};
use crate::clients::email::{Attachment, EmailAddress, EmailError, OutgoingEmail};

/// An email to send with [`Email::send`](crate::email::Email::send).
///
/// Addresses are `ann@example.com` or `Ann Lee <ann@example.com>`, one per call. Names may
/// use any language. Every field is checked before sending, so text from users cannot add
/// headers or recipients. `Debug` leaves out the addresses and contents.
#[derive(Clone)]
pub struct EmailMessage {
    from: Option<String>,
    to: Vec<String>,
    cc: Vec<String>,
    bcc: Vec<String>,
    reply_to: Vec<String>,
    bounces_to: Option<String>,
    subject: String,
    text: Option<String>,
    html: Option<String>,
    attachments: Vec<Attachment>,
    headers: Vec<(String, String)>,
}

impl EmailMessage {
    /// An email with a subject. Add a body with [`text`](Self::text), [`html`](Self::html)
    /// or both.
    pub fn new(to: impl Into<String>, subject: impl Into<String>) -> Self {
        Self {
            from: None,
            to: vec![to.into()],
            cc: Vec::new(),
            bcc: Vec::new(),
            reply_to: Vec::new(),
            bounces_to: None,
            subject: subject.into(),
            text: None,
            html: None,
            attachments: Vec::new(),
            headers: Vec::new(),
        }
    }

    /// Set the sender. Without it, the email comes from `email.from` in the settings.
    pub fn from(mut self, address: impl Into<String>) -> Self {
        self.from = Some(address.into());
        self
    }

    /// Set the plain text body.
    pub fn text(mut self, body: impl Into<String>) -> Self {
        self.text = Some(body.into());
        self
    }

    /// Set the HTML body. Escape text from users yourself.
    pub fn html(mut self, body: impl Into<String>) -> Self {
        self.html = Some(body.into());
        self
    }

    /// Add another recipient.
    pub fn to(mut self, address: impl Into<String>) -> Self {
        self.to.push(address.into());
        self
    }

    /// Add a recipient that everyone sees as copied.
    pub fn cc(mut self, address: impl Into<String>) -> Self {
        self.cc.push(address.into());
        self
    }

    /// Add a recipient that nobody else sees.
    pub fn bcc(mut self, address: impl Into<String>) -> Self {
        self.bcc.push(address.into());
        self
    }

    /// Add an address that replies go to instead of the sender.
    pub fn reply_to(mut self, address: impl Into<String>) -> Self {
        self.reply_to.push(address.into());
        self
    }

    /// Set the address that hears about it when the email cannot be delivered. Without it,
    /// that is the sender.
    pub fn bounces_to(mut self, address: impl Into<String>) -> Self {
        self.bounces_to = Some(address.into());
        self
    }

    /// Add a file.
    pub fn attach(mut self, attachment: Attachment) -> Self {
        self.attachments.push(attachment);
        self
    }

    /// Add a header that has no method here, such as
    /// `header("List-Unsubscribe", "<https://acme.example/stop>")`. Only ASCII.
    pub fn header(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.headers.push((name.into(), value.into()));
        self
    }

    /// Whether it says something itself, and not only whom it goes to.
    #[cfg(feature = "ses")]
    pub(super) fn has_content(&self) -> bool {
        !self.subject.is_empty() || self.has_body()
    }

    fn has_body(&self) -> bool {
        self.text.is_some() || self.html.is_some()
    }

    /// Check a complete email. `sender` is used if it names none.
    pub(super) fn check(self, sender: Option<&EmailAddress>) -> Result<OutgoingEmail, EmailError> {
        if !self.has_body() {
            return Err(invalid("it has no text or html"));
        }
        self.check_all_but_body(sender)
    }

    /// Check an email whose body may come from elsewhere.
    pub(super) fn check_all_but_body(
        self,
        sender: Option<&EmailAddress>,
    ) -> Result<OutgoingEmail, EmailError> {
        let from = match (&self.from, sender) {
            (Some(from), _) => EmailAddress::parse("from", from)?,
            (None, Some(sender)) => sender.clone(),
            (None, None) => {
                return Err(invalid(
                    "it has no sender: set `email.from` in the settings, or `from` here",
                ));
            }
        };
        one_line("subject", &self.subject)?;
        for (name, value) in &self.headers {
            header(name, value)?;
        }
        for file in &self.attachments {
            file.check()?;
        }
        Ok(OutgoingEmail {
            from,
            to: addresses("to", &self.to)?,
            cc: addresses("cc", &self.cc)?,
            bcc: addresses("bcc", &self.bcc)?,
            reply_to: addresses("reply_to", &self.reply_to)?,
            bounces_to: self
                .bounces_to
                .map(|address| EmailAddress::parse("bounces_to", &address))
                .transpose()?,
            subject: self.subject,
            text: self.text,
            html: self.html,
            attachments: self.attachments,
            headers: self.headers,
        })
    }
}

fn addresses(field: &str, list: &[String]) -> Result<Vec<EmailAddress>, EmailError> {
    list.iter()
        .map(|text| EmailAddress::parse(field, text))
        .collect()
}

impl fmt::Debug for EmailMessage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EmailMessage")
            .field(
                "recipients",
                &(self.to.len() + self.cc.len() + self.bcc.len()),
            )
            .field("attachments", &self.attachments.len())
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message() -> EmailMessage {
        EmailMessage::new("ann@example.com", "Hi")
            .from("app@example.com")
            .text("Hello")
    }

    #[test]
    fn unsafe_or_incomplete_emails_are_refused_by_field_and_without_their_content() {
        let from = |from: &str| message().from(from);
        let subject = |subject: &str| {
            EmailMessage::new("b@example.com", subject)
                .from("a@example.com")
                .text("x")
        };
        let file = |name: &str, kind: &str| Attachment::new(name, kind, vec![1]);
        let cases = [
            ("from", from("a@example.com\r\nBcc: eve@example.com")),
            ("from", from("Ann\nBcc: eve@example.com <a@example.com>")),
            ("from", from("")),
            ("from", from("Ann <a@example.com")),
            ("from", from("ann")),
            ("from", from("ann@")),
            ("from", from("a@b@example.com")),
            ("from", from("jörg@example.com")),
            ("to", message().to("b@example.com, eve@example.com")),
            ("to", message().to("b@example.com;eve@example.com")),
            ("to", message().to("b@example.com eve@example.com")),
            ("cc", message().cc("b@example.com\0")),
            ("bcc", message().bcc("b@example..com")),
            ("reply_to", message().reply_to("x@example.com\rX: y")),
            ("bounces_to", message().bounces_to("x@example.com>\r\nDATA")),
            ("subject", subject("Hi\r\nBcc: eve@example.com")),
            ("subject", subject("Hi\u{2028}there")),
            ("subject", subject("Hi\u{85}there")),
            (
                "no text or html",
                EmailMessage::new("b@example.com", "Hi").from("a@example.com"),
            ),
            (
                "email.from",
                EmailMessage::new("b@example.com", "Hi").text("x"),
            ),
            (
                "file name",
                message().attach(file("a\"; x=\".exe", "text/plain")),
            ),
            ("file name", message().attach(file("a\r\nb", "text/plain"))),
            ("file name", message().attach(file("", "text/plain"))),
            (
                "content type",
                message().attach(file("a", "text/plain\r\nX: y")),
            ),
            ("content type", message().attach(file("a", "text"))),
            (
                "content ID",
                message().attach(file("a", "image/png").inline("a>\r\nX: y")),
            ),
            (
                "header value",
                message().header("X-A", "b\r\nBcc: eve@example.com"),
            ),
            ("header value", message().header("X-A", "ü")),
            (
                "header name",
                message().header("X-A: b\r\nBcc", "eve@example.com"),
            ),
            ("header name", message().header("", "x")),
            ("header name", message().header("X A", "x")),
            ("sets itself", message().header("bCC", "eve@example.com")),
            (
                "sets itself",
                message().header("Resent-To", "eve@example.com"),
            ),
            ("sets itself", message().header("Content-Type", "text/html")),
            ("998", message().header("X-A", "x".repeat(994))),
        ];
        for (field, message) in cases {
            let error = message.check(None).unwrap_err();
            assert!(matches!(error, EmailError::InvalidEmail(_)), "{error:?}");
            let text = error.to_string();
            assert!(text.contains(field), "{text:?} does not name {field}");
            assert!(!text.contains("example"), "{text:?} repeats the input");
        }
        // One character less fits.
        assert!(message().header("X-A", "x".repeat(993)).check(None).is_ok());
    }

    #[test]
    fn the_default_sender_steps_back_for_one_in_the_message() {
        let default = EmailAddress::parse("from", "Acme <hello@example.com>").unwrap();
        let sent = |message: EmailMessage| message.check(Some(&default)).unwrap().from;
        assert_eq!(sent(message()).address(), "app@example.com");
        let without = EmailMessage::new("ann@example.com", "Hi").text("Hello");
        assert_eq!(sent(without).to_header(), "\"Acme\" <hello@example.com>");
    }

    #[test]
    fn debug_output_leaves_out_addresses_and_contents() {
        let message = EmailMessage::new("b@example.com", "Your code")
            .from("a@example.com")
            .text("482913")
            .header("X-Code", "482913")
            .attach(Attachment::new("salary.txt", "x/y", vec![7]));
        let text = format!("{message:?} {:?}", message.clone().check(None).unwrap());
        let file = Attachment::new("salary.txt", "x/y", vec![7]);
        let text = format!("{text} {file:?}");
        for private in ["example", "code", "482913", "salary", "[7]"] {
            assert!(!text.contains(private), "{text}");
        }
    }
}
