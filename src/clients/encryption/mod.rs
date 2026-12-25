//! Encrypting small secrets with a key that never leaves its provider.
//!
//! A handler asks for [`Encryption`], and the settings name the provider and the key:
//!
//! ```no_run
//! use dayzero::encryption::Encryption;
//!
//! # async fn example(encryption: Encryption) -> dayzero::Result<()> {
//! // The same context has to be given to decrypt, so a value copied from one customer's
//! // record into another's cannot be read there.
//! let context = [("tenant", "42")];
//! let stored = encryption.encrypt_base64(b"api token", &context).await?;
//! let token = encryption.decrypt_base64(&stored, &context).await?;
//! # Ok(())
//! # }
//! ```
//!
//! Each call goes over the network. For large or many values, get a data key from `AwsKms`
//! and encrypt inside the app with [`security`](crate::security).

#[cfg(feature = "aws-kms")]
mod aws_kms;
#[cfg(any(feature = "aws-kms", feature = "gcp-kms"))]
mod check;
mod client;
mod error;
#[cfg(feature = "gcp-kms")]
mod gcp_kms;
mod secret_bytes;

#[cfg(feature = "aws-kms")]
pub use aws_kms::{AwsKms, DataKey};
pub use client::Encryption;
pub use error::EncryptionError;
#[cfg(feature = "gcp-kms")]
pub use gcp_kms::{Encrypted, GcpKms};
pub use secret_bytes::SecretBytes;

use std::any::Any;

use async_trait::async_trait;

/// A service that encrypts with a key of its own. One provider stands for one key.
///
/// The `context` is a list of names and values that are not secret, such as
/// `[("tenant", "42")]`. It is not part of the result. Decrypting has to fail unless the same
/// names and values are given, in any order.
///
/// An app can bring its own. The trait needs `#[async_trait]`, from the crate `async-trait` in the
/// `Cargo.toml` of the app, and [`App::provide`](crate::App::provide) takes the [`Encryption`]
/// around it. [`EmailProvider`](crate::email::EmailProvider) has an example.
#[async_trait]
pub trait EncryptionProvider: Any + Send + Sync {
    /// Encrypt 1 to 4096 bytes.
    async fn encrypt(
        &self,
        plaintext: &[u8],
        context: &[(&str, &str)],
    ) -> Result<Vec<u8>, EncryptionError>;

    /// Decrypt what [`encrypt`](Self::encrypt) returned, also after the key was renewed.
    async fn decrypt(
        &self,
        ciphertext: &[u8],
        context: &[(&str, &str)],
    ) -> Result<SecretBytes, EncryptionError>;

    /// Look up the key, and check that it is enabled.
    async fn ping(&self) -> Result<(), EncryptionError>;
}
