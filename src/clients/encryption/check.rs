//! What every provider checks before it sends anything, so that all take the same input.

use std::collections::BTreeMap;

use crate::clients::encryption::EncryptionError;

/// The most that every provider encrypts in one call.
const MAX_PLAINTEXT: usize = 4096;

pub(super) fn plaintext(plaintext: &[u8]) -> Result<(), EncryptionError> {
    if plaintext.is_empty() {
        return Err(invalid("the plaintext is empty"));
    }
    if plaintext.len() > MAX_PLAINTEXT {
        return Err(invalid(format!(
            "the plaintext is {} bytes and at most {MAX_PLAINTEXT} are encrypted in one call; \
             encrypt larger data inside the app, with a key from `AwsKms::generate_data_key`",
            plaintext.len()
        )));
    }
    Ok(())
}

pub(super) fn ciphertext(ciphertext: &[u8]) -> Result<(), EncryptionError> {
    if ciphertext.is_empty() {
        return Err(invalid("the ciphertext is empty"));
    }
    Ok(())
}

/// The context in the order of its names. A name given twice is refused, because only one of
/// its values would be protected.
pub(super) fn context(
    context: &[(&str, &str)],
) -> Result<BTreeMap<String, String>, EncryptionError> {
    let mut entries = BTreeMap::new();
    for (name, value) in context {
        if entries
            .insert((*name).to_owned(), (*value).to_owned())
            .is_some()
        {
            return Err(invalid("the context has the same name twice"));
        }
    }
    Ok(entries)
}

pub(super) fn invalid(message: impl Into<String>) -> EncryptionError {
    EncryptionError::InvalidInput(message.into())
}
