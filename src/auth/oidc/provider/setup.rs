//! The provider itself: what it is made of and how it is set up.

use std::fmt;
use std::sync::Arc;

use super::clients::ClientStore;
use super::grants::GrantStore;
use super::memory::InMemoryGrants;
use crate::auth::oidc::{ProviderConfig, ProviderError, TokenSigner};

/// An OpenID Connect provider: signs users in to other apps. Cheap to clone; build one
/// at startup and share it.
///
/// It does the protocol and leaves HTTP to the app, which serves these paths below the
/// issuer:
///
/// | Path | Answer with |
/// |---|---|
/// | `GET /.well-known/openid-configuration` | [`discovery`](Self::discovery) |
/// | `GET /jwks` | [`jwks`](Self::jwks) |
/// | `GET /authorize` | [`authorize`](Self::authorize), then [`approve`](Self::approve) |
/// | `POST /token` | [`token`](Self::token) |
/// | `GET /userinfo` | [`userinfo`](Self::userinfo) |
///
/// ```
/// # #[tokio::main]
/// # async fn main() -> Result<(), Box<dyn std::error::Error>> {
/// use dayzero::auth::oidc::{
///     AuthorizeError, AuthorizeParams, Provider, ProviderConfig, RegisteredClient,
///     SignedInUser,
/// };
/// use dayzero::auth::{JwtKey, JwtKeys};
///
/// let shop = RegisteredClient::confidential("shop", "a random secret of 32 characters")?
///     .with_redirect_uri("https://shop.example.com/callback")?;
/// let provider = Provider::new(
///     &ProviderConfig {
///         issuer: "https://id.example.com".into(),
///         ..Default::default()
///     },
///     // In production, load a key that survives restarts with `from_private_pem`.
///     JwtKeys::new(JwtKey::generate("2026-12")?),
///     vec![shop],
/// )?;
///
/// // GET /authorize
/// let params = AuthorizeParams {
///     response_type: Some("code".into()),
///     client_id: Some("shop".into()),
///     redirect_uri: Some("https://shop.example.com/callback".into()),
///     scope: Some("openid email".into()),
///     code_challenge: Some("E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM".into()),
///     code_challenge_method: Some("S256".into()),
///     ..Default::default()
/// };
/// let request = match provider.authorize(&params).await {
///     Ok(request) => request,
///     Err(AuthorizeError::Redirect(url)) => return Ok(println!("redirect to {url}")),
///     Err(AuthorizeError::Show(error)) => return Ok(println!("show {error}")),
/// };
///
/// // Once the user has signed in and agreed:
/// let user = SignedInUser::new("user-42")
///     .with_claims(&serde_json::json!({ "email": "ana@example.com" }))?;
/// let url = provider.approve(&request, user).await?;
/// assert!(url.starts_with("https://shop.example.com/callback?code="));
/// # Ok(())
/// # }
/// ```
///
/// # Refresh tokens
///
/// Clients get one if their registration and request include `offline_access`. Each
/// works once and is replaced. If one is used twice, it was stolen or a client has a
/// bug, so everything from that sign-in is revoked. A client must therefore not refresh
/// in parallel. Refreshed tokens repeat the claims from the sign-in.
///
/// A refresh token is used up in the last step, once the new tokens are signed and saved. So a
/// client that got a 500 may try again with the same one. Only if the answer to that last step
/// is lost, between the store and the provider or on the way to the client, does the next try
/// count as a second use: nobody can tell it from a thief's.
///
/// # Revocation
///
/// Access tokens are JWTs, which other services check on their own. Those already issued
/// stay valid there until they expire, 15 minutes unless configured otherwise.
/// [`userinfo`](Self::userinfo) refuses them at once.
#[derive(Clone)]
pub struct Provider {
    pub(super) inner: Arc<Inner>,
    pub(super) grants: Arc<dyn GrantStore>,
}

pub(super) struct Inner {
    pub(super) config: ProviderConfig,
    pub(super) signer: Box<dyn TokenSigner>,
    pub(super) clients: Box<dyn ClientStore>,
}

impl fmt::Debug for Provider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Provider")
            .field("config", &self.inner.config)
            .finish_non_exhaustive()
    }
}

impl Provider {
    /// Set up with settings, [`JwtKeys`](crate::auth::JwtKeys) or another signer, and a
    /// `Vec` or another store of clients.
    ///
    /// Until [`with_grant_store`](Self::with_grant_store) names a better place, codes and
    /// refresh tokens are kept in memory, which is a stand-in and not for production.
    pub fn new(
        config: &ProviderConfig,
        signer: impl TokenSigner,
        clients: impl ClientStore,
    ) -> Result<Self, ProviderError> {
        config.check()?;
        let keys = signer.keys();
        if keys.is_empty() || keys.iter().any(|key| key.is_secret()) {
            let message =
                "needs an RSA, P-256 or Ed25519 key, because clients check its signatures";
            return Err(ProviderError::invalid_config("signer", message));
        }
        let mut config = config.clone();
        if config.audience.is_empty() {
            config.audience.clone_from(&config.issuer);
        }
        Ok(Self {
            inner: Arc::new(Inner {
                config,
                signer: Box::new(signer),
                clients: Box::new(clients),
            }),
            grants: Arc::new(InMemoryGrants::default()),
        })
    }

    /// Keep codes and refresh tokens somewhere else. Needed when several processes serve
    /// one issuer, and for refresh tokens to survive a restart.
    pub fn with_grant_store(mut self, grants: impl GrantStore) -> Self {
        self.grants = Arc::new(grants);
        self
    }

    /// What the grant store is, if production must refuse it: `Some` for
    /// [`InMemoryGrants`]. Check it at startup.
    ///
    /// ```
    /// # use dayzero::auth::oidc::Provider;
    /// fn check(provider: &Provider, is_production: bool) -> Result<(), String> {
    ///     match provider.stand_in() {
    ///         Some(what) if is_production => Err(format!("production must not use {what}")),
    ///         _ => Ok(()),
    ///     }
    /// }
    /// ```
    pub fn stand_in(&self) -> Option<&'static str> {
        self.grants.stand_in()
    }
}
