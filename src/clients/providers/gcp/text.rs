//! Text for addresses and for logs.

/// Percent-encode everything except letters, digits, `-._~` and the characters in `keep`.
pub(crate) fn encode(text: &str, keep: &str) -> String {
    let mut encoded = String::with_capacity(text.len());
    for byte in text.bytes() {
        let kept = byte.is_ascii_alphanumeric()
            || b"-._~".contains(&byte)
            || keep.as_bytes().contains(&byte);
        if kept {
            encoded.push(char::from(byte));
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    encoded
}

/// Cut a message from outside to a length fit for logs.
pub(crate) fn shorten(message: &str) -> String {
    message.chars().take(300).collect()
}
