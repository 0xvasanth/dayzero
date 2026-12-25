//! Encryption with AWS KMS.

use std::collections::HashMap;

use async_trait::async_trait;
use aws_sdk_kms::{
    Client,
    error::{ProvideErrorMetadata, SdkError},
    primitives::Blob,
    types::{DataKeySpec, KeyState},
};

use crate::clients::encryption::{EncryptionError, EncryptionProvider, SecretBytes, check};
use crate::clients::providers::aws::{describe, endpoint, is_unavailable, load, missing_limits};
use crate::config::{Config, EncryptionConfig};

/// The length of an AES-256 key.
const DATA_KEY_LENGTH: usize = 32;

/// A 256-bit key for encrypting data locally.
#[derive(Debug)]
pub struct DataKey {
    /// The key itself, 32 bytes. Use it, then drop it. Never store it.
    pub plaintext: SecretBytes,
    /// The key encrypted by KMS. Store this beside the data.
    pub encrypted: Vec<u8>,
}

/// A client for one key in AWS KMS. Clones share connections.
///
/// [`Encryption`](crate::encryption::Encryption) covers small secrets. KMS encrypts at most
/// 4096 bytes per call, so for anything larger ask for this client, and encrypt locally with
/// a data key:
///
/// ```no_run
/// # #[cfg(feature = "crypto")]
/// # async fn example(kms: dayzero::encryption::AwsKms) -> Result<(), Box<dyn std::error::Error>> {
/// use dayzero::security::{Key, KeyRing};
///
/// let context = [("tenant", "42")];
/// let key = kms.generate_data_key(&context).await?;
/// let ring = KeyRing::from_key(Key::from_bytes("data", &key.plaintext)?);
/// let sealed = ring.encrypt(b"a large document", b"tenant-42")?;
/// // Store `sealed` and `key.encrypted` together. To read them back:
/// let plaintext = kms.decrypt_data_key(&key.encrypted, &context).await?;
/// let ring = KeyRing::from_key(Key::from_bytes("data", &plaintext)?);
/// let document = ring.decrypt(&sealed, b"tenant-42")?;
/// # Ok(())
/// # }
/// ```
///
/// AWS records the context of every call in CloudTrail.
///
/// KMS is told to decrypt with this key only, so it refuses a value from any other, even if
/// these credentials may use that as well. See `key_name` in [`EncryptionConfig`] before you
/// change the key.
#[derive(Clone)]
pub struct AwsKms {
    client: Client,
    key: String,
}

impl AwsKms {
    /// Build a client from the `encryption` section and the shared `aws` section. With an
    /// empty `access_key`, credentials come from the standard AWS chain. Nothing is sent to
    /// KMS.
    pub async fn connect(
        section: &EncryptionConfig,
        config: &Config,
    ) -> Result<Self, EncryptionError> {
        let aws = config.aws.with(&section.aws);
        let shared = load(&aws).await.map_err(EncryptionError::InvalidConfig)?;
        let mut builder = aws_sdk_kms::config::Builder::from(&shared);
        builder.set_endpoint_url(endpoint(&aws));
        Self::from_client(Client::from_conf(builder.build()), &section.key_name)
    }

    /// Use an SDK client you built. If it does not limit how long an attempt may take, the
    /// usual limit of 10 seconds is added. `key` is a key ID, a key ARN or an `alias/` name.
    pub fn from_client(client: Client, key: &str) -> Result<Self, EncryptionError> {
        let client = match missing_limits(client.config().timeout_config()) {
            Some(limits) => {
                Client::from_conf(client.config().to_builder().timeout_config(limits).build())
            }
            None => client,
        };
        Self {
            client,
            key: String::new(),
        }
        .with_key(key)
    }

    /// The same client for another key.
    pub fn with_key(&self, key: &str) -> Result<Self, EncryptionError> {
        if key.trim().is_empty() {
            return Err(EncryptionError::InvalidConfig(
                "`encryption.key_name` is empty".into(),
            ));
        }
        Ok(Self {
            client: self.client.clone(),
            key: key.to_owned(),
        })
    }

    /// The underlying SDK client, for operations this one does not wrap.
    pub fn client(&self) -> &Client {
        &self.client
    }

    /// Create a data key for encrypting data of any size locally. The client's key has to be
    /// a symmetric one.
    pub async fn generate_data_key(
        &self,
        context: &[(&str, &str)],
    ) -> Result<DataKey, EncryptionError> {
        const OPERATION: &str = "generate data key";
        let reply = self
            .client
            .generate_data_key()
            .key_id(&self.key)
            .key_spec(DataKeySpec::Aes256)
            .set_encryption_context(sdk_context(context)?)
            .send()
            .await
            .map_err(from_sdk(OPERATION))?;
        let plaintext = reply
            .plaintext
            .map(|blob| SecretBytes::from(blob.into_inner()));
        match (plaintext, reply.ciphertext_blob) {
            (Some(plaintext), Some(encrypted)) if plaintext.len() == DATA_KEY_LENGTH => {
                Ok(DataKey {
                    plaintext,
                    encrypted: encrypted.into_inner(),
                })
            }
            _ => Err(incomplete(OPERATION)),
        }
    }

    /// Get back the key of a [`DataKey`] from its encrypted form, with the same context.
    pub async fn decrypt_data_key(
        &self,
        encrypted: &[u8],
        context: &[(&str, &str)],
    ) -> Result<SecretBytes, EncryptionError> {
        let plaintext = self.decrypt(encrypted, context).await?;
        if plaintext.len() != DATA_KEY_LENGTH {
            return Err(check::invalid("the decrypted value is not a data key"));
        }
        Ok(plaintext)
    }
}

#[async_trait]
impl EncryptionProvider for AwsKms {
    async fn encrypt(
        &self,
        plaintext: &[u8],
        context: &[(&str, &str)],
    ) -> Result<Vec<u8>, EncryptionError> {
        const OPERATION: &str = "encrypt";
        check::plaintext(plaintext)?;
        let reply = self
            .client
            .encrypt()
            .key_id(&self.key)
            .plaintext(Blob::new(plaintext))
            .set_encryption_context(sdk_context(context)?)
            .send()
            .await
            .map_err(from_sdk(OPERATION))?;
        reply
            .ciphertext_blob
            .map(Blob::into_inner)
            .ok_or_else(|| incomplete(OPERATION))
    }

    async fn decrypt(
        &self,
        ciphertext: &[u8],
        context: &[(&str, &str)],
    ) -> Result<SecretBytes, EncryptionError> {
        const OPERATION: &str = "decrypt";
        check::ciphertext(ciphertext)?;
        let reply = self
            .client
            .decrypt()
            .key_id(&self.key)
            .ciphertext_blob(Blob::new(ciphertext))
            .set_encryption_context(sdk_context(context)?)
            .send()
            .await
            .map_err(from_sdk(OPERATION))?;
        reply
            .plaintext
            .map(|blob| SecretBytes::from(blob.into_inner()))
            .ok_or_else(|| incomplete(OPERATION))
    }

    async fn ping(&self) -> Result<(), EncryptionError> {
        const OPERATION: &str = "describe key";
        let request = self.client.describe_key().key_id(&self.key);
        let reply = request.send().await.map_err(from_sdk(OPERATION))?;
        match reply.key_metadata.and_then(|key| key.key_state) {
            Some(KeyState::Enabled) => Ok(()),
            Some(state) => Err(failed(
                OPERATION,
                &format!("the key's state is {}", state.as_str()),
                false,
            )),
            None => Err(incomplete(OPERATION)),
        }
    }
}

fn sdk_context(
    context: &[(&str, &str)],
) -> Result<Option<HashMap<String, String>>, EncryptionError> {
    let entries = check::context(context)?;
    Ok((!entries.is_empty()).then(|| entries.into_iter().collect()))
}

fn from_sdk<E>(operation: &'static str) -> impl FnOnce(SdkError<E>) -> EncryptionError
where
    E: ProvideErrorMetadata + std::error::Error + 'static,
{
    move |error| failed(operation, &describe(&error), is_unavailable(&error))
}

fn incomplete(operation: &str) -> EncryptionError {
    failed(operation, "the reply was incomplete", false)
}

fn failed(operation: &str, message: &str, temporary: bool) -> EncryptionError {
    EncryptionError::Failed {
        message: format!("kms {operation} failed: {message}"),
        temporary,
    }
}
