//! Encryption keys, and how they are read from settings.

use std::fmt;

use argon2::{Algorithm, Argon2, Params, Version};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use zeroize::Zeroizing;

use crate::security::CryptoError;

const KEY_LEN: usize = 32;
const MAX_ID_LEN: usize = 64;
const MIN_PASSPHRASE_LEN: usize = 12;
const MIN_SALT_LEN: usize = 16;

// The memory-constrained recommendation of RFC 9106. Changing any of these changes
// every derived key, which makes existing data unreadable.
const ARGON2_MEMORY_KIB: u32 = 64 * 1024;
const ARGON2_ITERATIONS: u32 = 3;
const ARGON2_LANES: u32 = 4;

/// A 256-bit encryption key and the ID stored next to everything it encrypts.
///
/// The ID is not secret. Give each key its own, such as the date it was made. The key
/// is wiped from memory when dropped and hidden in `Debug`.
#[derive(Clone)]
pub struct Key {
    id: String,
    bytes: Zeroizing<[u8; KEY_LEN]>,
}

impl Key {
    /// A key from 32 random bytes.
    pub fn from_bytes(id: impl Into<String>, bytes: &[u8]) -> Result<Self, CryptoError> {
        let id = checked_id(id.into())?;
        if bytes.len() != KEY_LEN {
            return Err(CryptoError::KeyLength {
                actual: bytes.len(),
            });
        }
        let mut key = Zeroizing::new([0; KEY_LEN]);
        key.copy_from_slice(bytes);
        Ok(Self { id, bytes: key })
    }

    /// A key from 32 random bytes in standard base64, as printed by
    /// `openssl rand -base64 32`. Surrounding whitespace is ignored.
    pub fn from_base64(id: impl Into<String>, encoded: &str) -> Result<Self, CryptoError> {
        let bytes = STANDARD
            .decode(encoded.trim())
            .map(Zeroizing::new)
            .map_err(|_| CryptoError::KeyEncoding)?;
        Self::from_bytes(id, &bytes)
    }

    /// A key derived from a passphrase with Argon2id (64 MiB, 3 passes, 4 lanes).
    ///
    /// Prefer random bytes where possible. The passphrase needs at least 12 bytes and
    /// the salt at least 16. The salt is not secret, but must be random and kept: the
    /// same passphrase and salt always give the same key.
    ///
    /// This is slow on purpose and blocks the thread. Call it once at startup.
    pub fn from_passphrase(
        id: impl Into<String>,
        passphrase: &str,
        salt: &[u8],
    ) -> Result<Self, CryptoError> {
        let id = checked_id(id.into())?;
        if passphrase.len() < MIN_PASSPHRASE_LEN {
            return Err(CryptoError::ShortPassphrase {
                min: MIN_PASSPHRASE_LEN,
            });
        }
        if salt.len() < MIN_SALT_LEN {
            return Err(CryptoError::ShortSalt { min: MIN_SALT_LEN });
        }
        let params = Params::new(
            ARGON2_MEMORY_KIB,
            ARGON2_ITERATIONS,
            ARGON2_LANES,
            Some(KEY_LEN),
        )
        .map_err(|_| CryptoError::Derivation)?;
        let mut bytes = Zeroizing::new([0; KEY_LEN]);
        Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
            .hash_password_into(passphrase.as_bytes(), salt, bytes.as_mut_slice())
            .map_err(|_| CryptoError::Derivation)?;
        Ok(Self { id, bytes })
    }

    /// The key's ID.
    pub fn id(&self) -> &str {
        &self.id
    }

    pub(crate) fn bytes(&self) -> &[u8; KEY_LEN] {
        &self.bytes
    }
}

impl fmt::Debug for Key {
    /// Shows only the ID.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Key")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

fn checked_id(id: String) -> Result<String, CryptoError> {
    if is_valid_id(id.as_bytes()) {
        Ok(id)
    } else {
        Err(CryptoError::InvalidKeyId)
    }
}

pub(crate) fn is_valid_id(id: &[u8]) -> bool {
    (1..=MAX_ID_LEN).contains(&id.len())
        && id
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The expected key comes from OpenSSL's Argon2id. If this fails, everything
    /// encrypted with a passphrase has become unreadable.
    #[test]
    fn passphrase_derivation_is_pinned() {
        let key = Key::from_passphrase("k", "correct horse battery", b"0123456789abcdef").unwrap();
        assert_eq!(
            base16ct::lower::encode_string(key.bytes()),
            "5220483d4ba1637c5d5df43b377a7f6aed39a6159693d0029a3e4f76d50669ab"
        );
    }
}
