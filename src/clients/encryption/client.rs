//! The client that a handler asks for, whichever provider the settings name.

use std::any::Any;
use std::sync::Arc;

use base64::{Engine, engine::general_purpose::STANDARD};

use crate::clients::encryption::{EncryptionError, EncryptionProvider, SecretBytes};
use crate::config::{Config, EncryptionConfig, EncryptionKind};
use crate::runtime::HealthCheck;

/// Encrypts and decrypts small secrets with the key that the settings name. Clones share one
/// connection.
///
/// The `context` of each call is a list of names and values that are not secret, such as
/// `[("tenant", "42")]`. The same context must be given to decrypt, in any order. The provider
/// may write it into its logs. Pass `&[]` for none.
#[derive(Clone)]
pub struct Encryption {
    provider: Arc<dyn EncryptionProvider>,
}

impl Encryption {
    /// Use a provider of your own.
    pub fn new(provider: impl EncryptionProvider) -> Self {
        Self {
            provider: Arc::new(provider),
        }
    }

    /// Connect to the provider that the settings name. Nothing is encrypted.
    #[allow(unused_variables)] // Without a provider's feature, nothing reads the shared sections.
    pub async fn connect(
        section: &EncryptionConfig,
        config: &Config,
    ) -> Result<Self, EncryptionError> {
        match section.provider {
            #[cfg(feature = "aws-kms")]
            EncryptionKind::AwsKms => {
                let kms = crate::clients::encryption::AwsKms::connect(section, config).await?;
                Ok(Self::new(kms))
            }
            #[cfg(not(feature = "aws-kms"))]
            EncryptionKind::AwsKms => Err(missing_feature("aws-kms")),
            #[cfg(feature = "gcp-kms")]
            EncryptionKind::GcpKms => {
                let kms = crate::clients::encryption::GcpKms::connect(section, config).await?;
                Ok(Self::new(kms))
            }
            #[cfg(not(feature = "gcp-kms"))]
            EncryptionKind::GcpKms => Err(missing_feature("gcp-kms")),
        }
    }

    /// Encrypt 1 to 4096 bytes.
    pub async fn encrypt(
        &self,
        plaintext: &[u8],
        context: &[(&str, &str)],
    ) -> Result<Vec<u8>, EncryptionError> {
        self.provider.encrypt(plaintext, context).await
    }

    /// Like [`encrypt`](Self::encrypt), with the result in standard base64.
    pub async fn encrypt_base64(
        &self,
        plaintext: &[u8],
        context: &[(&str, &str)],
    ) -> Result<String, EncryptionError> {
        Ok(STANDARD.encode(self.encrypt(plaintext, context).await?))
    }

    /// Decrypt what [`encrypt`](Self::encrypt) returned.
    pub async fn decrypt(
        &self,
        ciphertext: &[u8],
        context: &[(&str, &str)],
    ) -> Result<SecretBytes, EncryptionError> {
        self.provider.decrypt(ciphertext, context).await
    }

    /// Decrypt what [`encrypt_base64`](Self::encrypt_base64) returned.
    pub async fn decrypt_base64(
        &self,
        ciphertext: &str,
        context: &[(&str, &str)],
    ) -> Result<SecretBytes, EncryptionError> {
        let ciphertext = STANDARD.decode(ciphertext.trim()).map_err(|_| {
            EncryptionError::InvalidInput("the ciphertext is not valid base64".into())
        })?;
        self.decrypt(&ciphertext, context).await
    }

    /// The provider itself, if it is a `P`, for what only that one can do.
    pub fn provider<P: EncryptionProvider>(&self) -> Option<&P> {
        let provider: &dyn Any = &*self.provider;
        provider.downcast_ref()
    }

    /// The check for the health address, named `encryption`: is the key there and enabled?
    ///
    /// AWS needs the permission `kms:DescribeKey` for this and Google
    /// `cloudkms.cryptoKeys.get`, which the roles for encrypting do not include.
    pub fn health(&self) -> HealthCheck {
        let provider = Arc::clone(&self.provider);
        HealthCheck::new("encryption", move || {
            let provider = Arc::clone(&provider);
            async move { provider.ping().await }
        })
    }
}

#[cfg(any(not(feature = "aws-kms"), not(feature = "gcp-kms")))]
fn missing_feature(feature: &str) -> EncryptionError {
    EncryptionError::InvalidConfig(crate::clients::missing_feature("encryption", feature))
}
