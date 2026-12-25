//! Signing data, and checking a signature.

use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;
use subtle::ConstantTimeEq;

use crate::security::CryptoError;

/// Whether two byte strings are equal, taking the same time wherever they differ. The
/// time does reveal whether the lengths match.
#[must_use]
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    a.ct_eq(b).into()
}

/// The HMAC-SHA256 signature of `message`. An empty key is refused.
///
/// ```
/// use dayzero::security::{hmac_sha256_hex, verify_hmac_sha256_hex};
///
/// let secret = b"webhook secret";
/// let signature = hmac_sha256_hex(secret, b"{\"event\":\"paid\"}")?;
/// assert!(verify_hmac_sha256_hex(secret, b"{\"event\":\"paid\"}", &signature));
/// assert!(!verify_hmac_sha256_hex(secret, b"{\"event\":\"void\"}", &signature));
/// # Ok::<(), dayzero::security::CryptoError>(())
/// ```
pub fn hmac_sha256(key: &[u8], message: &[u8]) -> Result<[u8; 32], CryptoError> {
    Ok(mac(key, message)?.finalize().into_bytes().into())
}

/// Like [`hmac_sha256`], in lowercase hex, the form most webhooks use.
pub fn hmac_sha256_hex(key: &[u8], message: &[u8]) -> Result<String, CryptoError> {
    Ok(base16ct::lower::encode_string(&hmac_sha256(key, message)?))
}

/// Checks a signature in constant time. False if it is wrong or truncated, or if `key`
/// is empty. Pass the message exactly as received, before any parsing.
#[must_use]
pub fn verify_hmac_sha256(key: &[u8], message: &[u8], signature: &[u8]) -> bool {
    mac(key, message).is_ok_and(|mac| mac.verify_slice(signature).is_ok())
}

/// Like [`verify_hmac_sha256`], for a signature in upper or lower case hex. Strip any
/// prefix such as `sha256=` first.
#[must_use]
pub fn verify_hmac_sha256_hex(key: &[u8], message: &[u8], signature: &str) -> bool {
    base16ct::mixed::decode_vec(signature)
        .is_ok_and(|signature| verify_hmac_sha256(key, message, &signature))
}

fn mac(key: &[u8], message: &[u8]) -> Result<Hmac<Sha256>, CryptoError> {
    if key.is_empty() {
        return Err(CryptoError::EmptyHmacKey);
    }
    let mut mac = Hmac::<Sha256>::new_from_slice(key).map_err(|_| CryptoError::EmptyHmacKey)?;
    mac.update(message);
    Ok(mac)
}
