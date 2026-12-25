//! Bytes that are wiped from memory after use.

use std::{fmt, ops::Deref};

use zeroize::Zeroize;

/// Decrypted bytes. Read them as a `&[u8]`. `Debug` hides them, and the memory is
/// overwritten when this is dropped.
///
/// Copies you make are yours to clear. The libraries that carry the bytes here do not clear
/// their own buffers either.
pub struct SecretBytes(Vec<u8>);

impl From<Vec<u8>> for SecretBytes {
    fn from(bytes: Vec<u8>) -> Self {
        Self(bytes)
    }
}

impl Deref for SecretBytes {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        &self.0
    }
}

impl AsRef<[u8]> for SecretBytes {
    fn as_ref(&self) -> &[u8] {
        &self.0
    }
}

impl fmt::Debug for SecretBytes {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SecretBytes(***)")
    }
}

impl Drop for SecretBytes {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}
