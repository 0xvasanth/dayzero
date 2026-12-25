//! Checks that keep text from users out of the headers of an email.

use crate::clients::email::EmailError;

/// The longest line that an email may have, without its line break.
const MAX_LINE_LENGTH: usize = 998;
/// Headers that say something the message has a method for, or that the provider writes.
const OWN_HEADERS: &[&str] = &[
    "bcc",
    "cc",
    "date",
    "from",
    "message-id",
    "mime-version",
    "reply-to",
    "return-path",
    "sender",
    "subject",
    "to",
];

pub(super) fn invalid(message: impl ToString) -> EmailError {
    EmailError::InvalidEmail(message.to_string())
}

/// Refuse line breaks and other control characters, which could start a new header.
pub(super) fn one_line(field: &str, text: &str) -> Result<(), EmailError> {
    // Two more characters that some programs treat as line breaks.
    if text.contains(|c: char| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}')) {
        return Err(invalid(format!(
            "{field} has a line break or other control character"
        )));
    }
    Ok(())
}

pub(super) fn identifier(field: &str, text: &str) -> Result<(), EmailError> {
    let allowed = |c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | '@');
    if text.is_empty() || !text.chars().all(allowed) {
        return Err(invalid(format!(
            "{field} may only have ASCII letters, digits, _, -, . and @, and must not be empty"
        )));
    }
    Ok(())
}

/// Check a header of the app's own.
pub(super) fn header(name: &str, value: &str) -> Result<(), EmailError> {
    let is_name = |c: char| c.is_ascii_graphic() && c != ':';
    if name.is_empty() || !name.chars().all(is_name) {
        return Err(invalid(
            "a header name is empty or has a space, colon or character that is not ASCII",
        ));
    }
    let lower = name.to_ascii_lowercase();
    // Some mail servers read recipients from `Resent-` headers.
    let is_own = OWN_HEADERS.contains(&lower.as_str())
        || lower.starts_with("content-")
        || lower.starts_with("resent-");
    if is_own {
        return Err(invalid(
            "a header that the message sets itself, such as From or Subject, was added",
        ));
    }
    if !value.chars().all(|c| c == ' ' || c.is_ascii_graphic()) {
        return Err(invalid(
            "a header value has a line break or character that is not ASCII",
        ));
    }
    if name.len() + ": ".len() + value.len() > MAX_LINE_LENGTH {
        return Err(invalid("a header is longer than 998 characters"));
    }
    Ok(())
}
