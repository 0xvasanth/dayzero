//! Who signs a provider's tokens.

use async_trait::async_trait;

use super::error::BoxError;
use crate::auth::{JwtKey, JwtKeys};

/// Signs tokens. [`JwtKeys`] is one; implement this if the private key lives in a KMS.
#[async_trait]
pub trait TokenSigner: Send + Sync + 'static {
    /// The public keys to publish and accept, the one to sign with first. Build them with
    /// [`JwtKey::from_public_pem`]. Called for every token, so it must be quick.
    fn keys(&self) -> Vec<JwtKey>;

    /// Sign `message` with the key named `key_id`. The signature must be in the form JWTs
    /// use. For ES256 that is 64 bytes, not the DER structure a KMS usually returns.
    async fn sign(&self, key_id: &str, message: &[u8]) -> Result<Vec<u8>, BoxError>;
}

#[async_trait]
impl TokenSigner for JwtKeys {
    fn keys(&self) -> Vec<JwtKey> {
        self.all().to_vec()
    }

    async fn sign(&self, key_id: &str, message: &[u8]) -> Result<Vec<u8>, BoxError> {
        let key = self.all().iter().find(|key| key.id() == key_id);
        let key = key.ok_or("the signing key is gone")?;
        Ok(key.sign_bytes(message)?)
    }
}
