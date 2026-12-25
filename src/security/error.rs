//! What can go wrong with encryption and signatures.

/// Why a key was refused or a message could not be processed. Never holds key
/// material, plaintext or ciphertext.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum CryptoError {
    /// A setting is missing or cannot be used.
    #[error("{setting}: {message}")]
    InvalidConfig {
        /// The setting to fix, such as `key`.
        setting: &'static str,
        /// What is wrong with it.
        message: String,
    },
    /// The key is not exactly 32 bytes.
    #[error("an encryption key must be 32 bytes, not {actual}")]
    KeyLength {
        /// Length of the refused key.
        actual: usize,
    },
    /// The key is not valid standard base64.
    #[error("the encryption key is not valid base64")]
    KeyEncoding,
    /// The key ID is empty, too long or has unusual characters.
    #[error("a key ID must be 1 to 64 ASCII letters, digits, `-`, `_` or `.`")]
    InvalidKeyId,
    /// Two keys in one ring share an ID.
    #[error("key ID `{0}` is used twice")]
    DuplicateKeyId(String),
    /// The passphrase is too short.
    #[error("a passphrase must be at least {min} bytes")]
    ShortPassphrase {
        /// Fewest bytes accepted.
        min: usize,
    },
    /// The salt is too short.
    #[error("a salt must be at least {min} bytes")]
    ShortSalt {
        /// Fewest bytes accepted.
        min: usize,
    },
    /// Key derivation failed, for example because the input is enormous.
    #[error("the key could not be derived from the passphrase")]
    Derivation,
    /// The HMAC key is empty, so anyone could produce the signature.
    #[error("an HMAC key must not be empty")]
    EmptyHmacKey,
    /// The operating system could not supply random bytes.
    #[error("no random bytes are available")]
    Random,
    /// The message is too large to encrypt in one piece.
    #[error("the message is too large to encrypt")]
    TooLarge,
    /// The ciphertext is truncated or is not something [`KeyRing`](crate::security::KeyRing) wrote.
    #[error("the ciphertext is malformed")]
    Malformed,
    /// The ciphertext was written in a format this version does not know.
    #[error("ciphertext format version {0} is not supported")]
    UnsupportedVersion(u8),
    /// The ciphertext names a key that is not in the ring.
    #[error("the ciphertext uses unknown key `{0}`")]
    UnknownKey(String),
    /// The key or context is wrong, or the ciphertext was changed. Which of these it
    /// was cannot be known.
    #[error("the ciphertext failed authentication")]
    Authentication,
}

impl From<CryptoError> for crate::Error {
    /// A 500, with the cause in the log only.
    fn from(error: CryptoError) -> Self {
        Self::from_service("crypto", &error, false)
    }
}
