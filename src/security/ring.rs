//! Encrypting with the newest key, and decrypting with every key.

use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;

use crate::security::key::is_valid_id;
use crate::security::{CryptoConfig, CryptoError, Key};

const VERSION: u8 = 1;
const NONCE_LEN: usize = 12;
const TAG_LEN: usize = 16;

/// Encrypts with one active key and decrypts with any key it knows.
///
/// To rotate, make the new key active and pass the old one to
/// [`with_previous`](Self::with_previous). Drop the old key once everything written
/// with it has been encrypted again.
///
/// # Format
///
/// AES-256-GCM, written as: version `1` (1 byte), key ID length (1 byte), key ID,
/// random nonce (12 bytes), ciphertext, tag (16 bytes). Everything before the nonce is
/// authenticated together with the caller's context. The string form is the same bytes
/// in URL-safe base64 without padding.
///
/// # Limits
///
/// Nonces are random, so replace a key before it has encrypted 2^32 (about 4 billion)
/// messages. The length of the plaintext is not hidden.
#[derive(Debug, Clone)]
pub struct KeyRing {
    active: Key,
    previous: Vec<Key>,
}

impl KeyRing {
    /// A ring from settings. Errors name the setting to fix.
    pub fn new(config: &CryptoConfig) -> Result<Self, CryptoError> {
        if config.key.trim().is_empty() {
            return Err(CryptoError::InvalidConfig {
                setting: "key",
                message: "is required; create one with `openssl rand -base64 32`".into(),
            });
        }
        let invalid = |setting| {
            move |error: CryptoError| CryptoError::InvalidConfig {
                setting,
                message: error.to_string(),
            }
        };
        let active = Key::from_base64(config.key_id.as_str(), &config.key)
            .map_err(invalid("key or key_id"))?;
        config
            .previous_keys
            .iter()
            .try_fold(Self::from_key(active), |ring, entry| {
                // The entry may be a bare key, so the message must not quote it.
                let (id, key) =
                    entry
                        .trim()
                        .split_once(':')
                        .ok_or_else(|| CryptoError::InvalidConfig {
                            setting: "previous_keys",
                            message: "each entry must be written `id:base64`".into(),
                        })?;
                Key::from_base64(id, key)
                    .and_then(|key| ring.with_previous(key))
                    .map_err(invalid("previous_keys"))
            })
    }

    /// A ring that encrypts and decrypts with `active`.
    pub fn from_key(active: Key) -> Self {
        Self {
            active,
            previous: Vec::new(),
        }
    }

    /// Adds an older key, used only to decrypt. Fails if its ID is already in the ring.
    pub fn with_previous(mut self, key: Key) -> Result<Self, CryptoError> {
        if self.find(key.id()).is_some() {
            return Err(CryptoError::DuplicateKeyId(key.id().into()));
        }
        self.previous.push(key);
        Ok(self)
    }

    /// Encrypts `plaintext` with the active key.
    ///
    /// `context` says what the data belongs to, such as a table, column and row ID. The
    /// same context is needed to decrypt, so a ciphertext copied to another record is
    /// refused. It is not stored, and must not change while the data exists.
    pub fn encrypt(&self, plaintext: &[u8], context: &[u8]) -> Result<Vec<u8>, CryptoError> {
        let mut nonce = [0; NONCE_LEN];
        getrandom::fill(&mut nonce).map_err(|_| CryptoError::Random)?;
        seal(&self.active, &nonce, plaintext, context)
    }

    /// Decrypts what [`encrypt`](Self::encrypt) returned, with whichever key wrote it.
    pub fn decrypt(&self, ciphertext: &[u8], context: &[u8]) -> Result<Vec<u8>, CryptoError> {
        let (&version, rest) = ciphertext.split_first().ok_or(CryptoError::Malformed)?;
        if version != VERSION {
            return Err(CryptoError::UnsupportedVersion(version));
        }
        let (&id_len, rest) = rest.split_first().ok_or(CryptoError::Malformed)?;
        let (id, rest) = rest
            .split_at_checked(id_len.into())
            .filter(|(id, _)| is_valid_id(id))
            .ok_or(CryptoError::Malformed)?;
        let (nonce, sealed) = rest
            .split_first_chunk::<NONCE_LEN>()
            .filter(|(_, sealed)| sealed.len() >= TAG_LEN)
            .ok_or(CryptoError::Malformed)?;
        let id = std::str::from_utf8(id).map_err(|_| CryptoError::Malformed)?;
        let key = self
            .find(id)
            .ok_or_else(|| CryptoError::UnknownKey(id.into()))?;

        let associated = [&header(key)[..], context].concat();
        cipher(key)
            .decrypt(
                &Nonce::from(*nonce),
                Payload {
                    msg: sealed,
                    aad: &associated,
                },
            )
            .map_err(|_| CryptoError::Authentication)
    }

    /// Like [`encrypt`](Self::encrypt), as text that is safe in URLs, JSON and headers.
    pub fn encrypt_to_string(
        &self,
        plaintext: &[u8],
        context: &[u8],
    ) -> Result<String, CryptoError> {
        Ok(URL_SAFE_NO_PAD.encode(self.encrypt(plaintext, context)?))
    }

    /// Decrypts what [`encrypt_to_string`](Self::encrypt_to_string) returned.
    pub fn decrypt_from_string(
        &self,
        ciphertext: &str,
        context: &[u8],
    ) -> Result<Vec<u8>, CryptoError> {
        let bytes = URL_SAFE_NO_PAD
            .decode(ciphertext)
            .map_err(|_| CryptoError::Malformed)?;
        self.decrypt(&bytes, context)
    }

    fn find(&self, id: &str) -> Option<&Key> {
        std::iter::once(&self.active)
            .chain(&self.previous)
            .find(|key| key.id() == id)
    }
}

/// The part before the nonce. It states its own length, so the context that follows it
/// in the associated data cannot be confused with it.
fn header(key: &Key) -> Vec<u8> {
    let id = key.id().as_bytes();
    // `Key` limits IDs to 64 bytes.
    let mut header = vec![VERSION, id.len() as u8];
    header.extend_from_slice(id);
    header
}

fn cipher(key: &Key) -> Aes256Gcm {
    Aes256Gcm::new(key.bytes().into())
}

/// The nonce must never repeat for one key.
fn seal(
    key: &Key,
    nonce: &[u8; NONCE_LEN],
    plaintext: &[u8],
    context: &[u8],
) -> Result<Vec<u8>, CryptoError> {
    let mut message = header(key);
    let associated = [&message[..], context].concat();
    let sealed = cipher(key)
        .encrypt(
            &Nonce::from(*nonce),
            Payload {
                msg: plaintext,
                aad: &associated,
            },
        )
        .map_err(|_| CryptoError::TooLarge)?;
    message.extend_from_slice(nonce);
    message.extend_from_slice(&sealed);
    Ok(message)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Expected bytes come from OpenSSL. If this fails, data
    /// already stored has become unreadable: add a new version instead.
    #[test]
    fn format_version_1_is_pinned() {
        let key = Key::from_bytes("k1", &std::array::from_fn::<u8, 32, _>(|i| i as u8)).unwrap();
        let nonce = std::array::from_fn(|i| 0xa0 + i as u8);
        let expected = concat!(
            "01026b31a0a1a2a3a4a5a6a7a8a9aaab876c084c26a022de1645e3b27014",
            "0117a6c6680206e68dc39a079acfa526"
        );

        let sealed = seal(&key, &nonce, b"attack at dawn", b"users/42").unwrap();
        assert_eq!(base16ct::lower::encode_string(&sealed), expected);

        let stored = base16ct::lower::decode_vec(expected).unwrap();
        let opened = KeyRing::from_key(key)
            .decrypt(&stored, b"users/42")
            .unwrap();
        assert_eq!(opened, b"attack at dawn");
    }
}
