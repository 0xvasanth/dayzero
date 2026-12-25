//! Why something could not be encrypted or decrypted.

/// Errors from [`Encryption`](crate::encryption::Encryption) and its providers. Messages
/// never contain plaintext, ciphertext or the context.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum EncryptionError {
    /// The settings cannot be used.
    #[error("invalid encryption settings: {0}")]
    InvalidConfig(String),
    /// The input cannot be used. Nothing was sent.
    #[error("invalid encryption input: {0}")]
    InvalidInput(String),
    /// The provider refused the request or could not be reached. Decrypting fails this way if
    /// the ciphertext was changed or the context is different.
    #[error("{message}")]
    Failed {
        /// What was attempted and what went wrong.
        message: String,
        /// Whether trying again later may work.
        temporary: bool,
    },
}

impl EncryptionError {
    /// Whether trying again later may work. Every call is safe to repeat.
    pub fn is_temporary(&self) -> bool {
        matches!(
            self,
            Self::Failed {
                temporary: true,
                ..
            }
        )
    }
}

impl From<EncryptionError> for crate::Error {
    fn from(error: EncryptionError) -> Self {
        Self::from_service("encryption", &error, error.is_temporary())
    }
}
