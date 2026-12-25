//! Google Cloud KMS: encrypting and decrypting with one key.

use std::fmt;

use async_trait::async_trait;
use base64::{Engine, engine::general_purpose::STANDARD};
use crc32c::crc32c;
use serde::de::DeserializeOwned;
use serde_json::json;

use crate::clients::encryption::gcp_kms::reply::{DecryptReply, EncryptReply, KeyReply, decode};
use crate::clients::encryption::{EncryptionError, EncryptionProvider, SecretBytes, check};
use crate::clients::providers::gcp::error::read;
use crate::clients::providers::gcp::{Gcp, GcpError, encode, scopes};
use crate::config::{Config, EncryptionConfig};

/// Encrypts and decrypts with one key in Google Cloud KMS. Clones share connections.
///
/// [`Encryption`](crate::encryption::Encryption) covers small secrets with a context. Ask for
/// this client to exchange data with other programs, which Google's own tools encrypt with
/// plain bytes as associated data: [`encrypt_bytes`](Self::encrypt_bytes) and
/// [`decrypt_bytes`](Self::decrypt_bytes).
///
/// Checksums are compared both ways, so damage on the way is an error and not a wrong result.
#[derive(Clone)]
pub struct GcpKms {
    gcp: Gcp,
    /// Address of the key.
    url: String,
}

/// Encrypted data.
#[derive(Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Encrypted {
    /// The encrypted bytes. Store these.
    pub ciphertext: Vec<u8>,
    /// Resource name of the key version that was used. Decrypting does not need it.
    pub key_version: String,
}

impl fmt::Debug for Encrypted {
    /// Leaves out the ciphertext.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Encrypted")
            .field("key_version", &self.key_version)
            .finish_non_exhaustive()
    }
}

impl GcpKms {
    /// Build a client from the `encryption` section and the shared `gcp` section. Nothing is
    /// sent.
    pub async fn connect(
        section: &EncryptionConfig,
        config: &Config,
    ) -> Result<Self, EncryptionError> {
        let gcp = Gcp::connect(&config.gcp.with(&section.gcp)).await?;
        Self::new(&gcp, &section.key_name)
    }

    /// Use a Google client you have. `key` is a key's resource name, as the console copies
    /// it: `projects/P/locations/L/keyRings/R/cryptoKeys/K`.
    pub fn new(gcp: &Gcp, key: &str) -> Result<Self, EncryptionError> {
        let parts: Vec<_> = key.split('/').collect();
        #[rustfmt::skip]
        let names = matches!(
            parts[..],
            ["projects", _, "locations", _, "keyRings", _, "cryptoKeys", _]
        );
        if !names || parts.iter().any(|part| matches!(*part, "" | "." | "..")) {
            return Err(EncryptionError::InvalidConfig(
                "`encryption.key_name` must look like projects/P/locations/L/keyRings/R/cryptoKeys/K"
                    .into(),
            ));
        }
        // Old projects have names such as `example.com:app`.
        let url = format!("{}/v1/{}", gcp.config.kms_url, encode(key, "/:"));
        Ok(Self {
            gcp: gcp.with_scopes([scopes::KMS]),
            url,
        })
    }

    /// The same client for another key.
    pub fn with_key(&self, key: &str) -> Result<Self, EncryptionError> {
        Self::new(&self.gcp, key)
    }

    /// Encrypt with the key's primary version. The same `associated_data`, which is not
    /// secret, must be given to decrypt.
    ///
    /// KMS takes at most 64 KiB, or 8 KiB for keys in an HSM.
    pub async fn encrypt_bytes(
        &self,
        plaintext: &[u8],
        associated_data: &[u8],
    ) -> Result<Encrypted, EncryptionError> {
        const OPERATION: &str = "kms encrypt";
        let request = json!({
            "plaintext": STANDARD.encode(plaintext),
            "plaintextCrc32c": crc32c(plaintext).to_string(),
            "additionalAuthenticatedData": STANDARD.encode(associated_data),
            "additionalAuthenticatedDataCrc32c": crc32c(associated_data).to_string(),
        });
        let reply: EncryptReply = self.call(OPERATION, "encrypt", &request).await?;
        if !reply.verified_plaintext_crc32c || !reply.verified_additional_authenticated_data_crc32c
        {
            let message = "KMS did not confirm the checksums of the request";
            return Err(GcpError::corrupt(OPERATION, message).into());
        }
        Ok(Encrypted {
            ciphertext: decode(OPERATION, &reply.ciphertext, &reply.ciphertext_crc32c)?,
            key_version: reply.name,
        })
    }

    /// Decrypt with whichever version of the key was used to encrypt.
    pub async fn decrypt_bytes(
        &self,
        ciphertext: &[u8],
        associated_data: &[u8],
    ) -> Result<SecretBytes, EncryptionError> {
        const OPERATION: &str = "kms decrypt";
        let request = json!({
            "ciphertext": STANDARD.encode(ciphertext),
            "ciphertextCrc32c": crc32c(ciphertext).to_string(),
            "additionalAuthenticatedData": STANDARD.encode(associated_data),
            "additionalAuthenticatedDataCrc32c": crc32c(associated_data).to_string(),
        });
        let reply: DecryptReply = self.call(OPERATION, "decrypt", &request).await?;
        let plaintext = decode(OPERATION, &reply.plaintext, &reply.plaintext_crc32c)?;
        Ok(plaintext.into())
    }

    async fn call<T: DeserializeOwned>(
        &self,
        operation: &str,
        action: &str,
        body: &serde_json::Value,
    ) -> Result<T, GcpError> {
        let response = self
            .gcp
            .post(format!("{}:{action}", self.url))
            .json(body)
            // Neither call changes anything at Google.
            .repeatable()
            .send()
            .await
            .map_err(GcpError::http(operation))?;
        read(operation, response).await
    }
}

#[async_trait]
impl EncryptionProvider for GcpKms {
    async fn encrypt(
        &self,
        plaintext: &[u8],
        context: &[(&str, &str)],
    ) -> Result<Vec<u8>, EncryptionError> {
        check::plaintext(plaintext)?;
        let associated_data = associated_data(context)?;
        let encrypted = self.encrypt_bytes(plaintext, &associated_data).await?;
        Ok(encrypted.ciphertext)
    }

    async fn decrypt(
        &self,
        ciphertext: &[u8],
        context: &[(&str, &str)],
    ) -> Result<SecretBytes, EncryptionError> {
        check::ciphertext(ciphertext)?;
        self.decrypt_bytes(ciphertext, &associated_data(context)?)
            .await
    }

    async fn ping(&self) -> Result<(), EncryptionError> {
        const OPERATION: &str = "kms look up key";
        let request = self.gcp.get(&self.url);
        let response = request.send().await.map_err(GcpError::http(OPERATION))?;
        let key: KeyReply = read(OPERATION, response).await?;
        match key.primary.state.as_str() {
            // Google leaves the state out when it does not apply.
            "" | "ENABLED" => Ok(()),
            state => Err(EncryptionError::Failed {
                message: format!("{OPERATION} failed: the state of its primary version is {state}"),
                temporary: false,
            }),
        }
    }
}

/// The context as the bytes that Google binds the result to: a JSON object with its names in
/// order, or nothing. Changing this makes everything that was encrypted before unreadable.
fn associated_data(context: &[(&str, &str)]) -> Result<Vec<u8>, EncryptionError> {
    let entries = check::context(context)?;
    if entries.is_empty() {
        return Ok(Vec::new());
    }
    Ok(json!(entries).to_string().into_bytes())
}

impl From<GcpError> for EncryptionError {
    fn from(error: GcpError) -> Self {
        match error {
            GcpError::InvalidConfig(message) => Self::InvalidConfig(message),
            GcpError::InvalidInput(message) => Self::InvalidInput(message),
            error => Self::Failed {
                temporary: error.is_temporary(),
                message: error.to_string(),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Stored data depends on these exact bytes.
    #[test]
    fn a_context_always_becomes_the_same_bytes() {
        let bytes = |context: &[(&str, &str)]| {
            String::from_utf8(associated_data(context).unwrap()).unwrap()
        };
        assert_eq!(bytes(&[]), "");
        let expected = r#"{"table":"users","tenant":"42"}"#;
        assert_eq!(bytes(&[("tenant", "42"), ("table", "users")]), expected);
        assert_eq!(bytes(&[("table", "users"), ("tenant", "42")]), expected);
        // Values cannot pass for other names.
        assert_eq!(bytes(&[("a", r#"1","b":"2"#)]), r#"{"a":"1\",\"b\":\"2"}"#);
    }
}
