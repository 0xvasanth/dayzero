//! Authenticated encryption with key rotation, and HMAC signatures.
//!
//! ```
//! use dayzero::security::{CryptoConfig, KeyRing};
//!
//! // New data uses `key`. Data written with an older key stays readable.
//! let keys = KeyRing::new(&CryptoConfig {
//!     key_id: "2026-12".into(),
//!     key: "Hx4dHBsaGRgXFhUUExIREA8ODQwLCgkIBwYFBAMCAQA=".into(),
//!     previous_keys: vec!["2026-06:AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8=".into()],
//! })?;
//!
//! // The context ties the ciphertext to one record. It is not secret or stored.
//! let stored = keys.encrypt_to_string(b"4111 1111", b"users/42/card")?;
//! assert_eq!(keys.decrypt_from_string(&stored, b"users/42/card")?, b"4111 1111");
//! assert!(keys.decrypt_from_string(&stored, b"users/43/card").is_err());
//! # Ok::<(), dayzero::security::CryptoError>(())
//! ```
//!
//! AES-CBC is deliberately not offered: without authentication, anyone who can edit the
//! stored data can change what it decrypts to unnoticed.

mod config;
mod error;
mod key;
mod mac;
mod ring;

pub use config::CryptoConfig;
pub use error::CryptoError;
pub use key::Key;
pub use mac::{
    constant_time_eq, hmac_sha256, hmac_sha256_hex, verify_hmac_sha256, verify_hmac_sha256_hex,
};
pub use ring::KeyRing;
