//! Signed tokens (JWT): making them, checking them, and the keys behind both.
//!
//! `tokens` is what an app uses. The other files are its parts, and OpenID Connect builds on
//! the same ones, so there is one way to sign a token and one way to check it.

mod claims;
mod config;
mod error;
mod jwk;
mod key;
mod keys;
mod sign;
mod tokens;
mod verify;

pub use claims::Claims;
pub use config::JwtConfig;
pub use error::JwtError;
pub use key::JwtKey;
pub use keys::JwtKeys;
pub use tokens::{Jwt, TokenPair};

#[cfg(feature = "oidc")]
pub(super) use {
    claims::{claims_object, time_claim, unix_now},
    jwk::jwks,
    sign::{signed_token, unsigned_token},
    tokens::ACCESS,
    verify::{Rules, key_id, verify},
};
