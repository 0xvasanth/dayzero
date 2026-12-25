//! What callers pass in: keys, content types and times.

use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use std::time::Duration;

use crate::clients::storage::StorageError;

/// The longest key that S3 and Google take, in bytes.
const MAX_LENGTH: usize = 1024;
/// The longest that a signed address may work: seven days, the limit of S3 and Google.
const MAX_VALID_FOR: Duration = Duration::from_secs(7 * 24 * 60 * 60);
/// What changes its form in the path of an address. A `/` stays as it is.
const PATH: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'.')
    .remove(b'_')
    .remove(b'~')
    .remove(b'/');

/// Refuse a key that not every provider can store and put into an address.
pub(super) fn check_key(key: &str) -> Result<(), StorageError> {
    let problem = if key.is_empty() || key.len() > MAX_LENGTH {
        "must have 1 to 1024 bytes"
    } else if key.contains(char::is_control) {
        "must not hold line breaks or other control characters"
    } else if key.starts_with('/') {
        "must not start with `/`"
    } else if key.split('/').any(|part| matches!(part, "." | "..")) {
        // Browsers and HTTP clients resolve these before they send the request.
        "must not have `.` or `..` between slashes"
    } else {
        return Ok(());
    };
    Err(StorageError::InvalidInput(format!("a key {problem}")))
}

/// The type is sent as a header, where a line break would start another one.
pub(super) fn check_type(content_type: &str) -> Result<(), StorageError> {
    if content_type.is_empty() || content_type.contains(|c: char| c.is_control() || !c.is_ascii()) {
        return Err(StorageError::InvalidInput(
            "a content type must be plain text such as `image/png`".into(),
        ));
    }
    Ok(())
}

pub(super) fn check_time(valid_for: Duration) -> Result<(), StorageError> {
    if valid_for < Duration::from_secs(1) || valid_for > MAX_VALID_FOR {
        return Err(StorageError::InvalidInput(
            "a signed address works for 1 second to 7 days".into(),
        ));
    }
    Ok(())
}

/// The address of `key` below `base`.
pub(super) fn address(base: &str, key: &str) -> String {
    format!("{}/{}", base.trim_end_matches('/'), encode(key))
}

/// A key as it stands in the path of an address.
pub(super) fn encode(key: &str) -> String {
    utf8_percent_encode(key, PATH).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_that_some_provider_cannot_take_are_refused() {
        let long = "k".repeat(1024);
        for good in ["a", "a/b.txt", "a//b", "a/", "..a/b..", "日本 語?#%", &long] {
            assert!(check_key(good).is_ok(), "{good}");
        }
        let too_long = "k".repeat(1025);
        for bad in [
            "",
            "/etc/passwd",
            ".",
            "..",
            "../a",
            "a/../b",
            "a/.",
            "./a",
            "a\nb",
            "a\0b",
            &too_long,
        ] {
            assert!(
                matches!(check_key(bad), Err(StorageError::InvalidInput(_))),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn an_address_keeps_slashes_and_encodes_the_rest() {
        assert_eq!(
            address("https://cdn.example.com/", "a b/é?#%20+~.png"),
            "https://cdn.example.com/a%20b/%C3%A9%3F%23%2520%2B~.png"
        );
    }
}
