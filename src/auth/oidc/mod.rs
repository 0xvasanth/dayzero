//! OpenID Connect, as a client and as a provider.
//!
//! # Signing users in with another provider
//!
//! ```no_run
//! use dayzero::auth::oidc::{LoginCallback, OidcClient, OidcConfig, ProviderMetadata};
//!
//! #[derive(serde::Deserialize)]
//! struct Profile {
//!     email: String,
//!     email_verified: bool,
//! }
//!
//! # async fn example(callback: LoginCallback) -> Result<(), dayzero::auth::oidc::OidcError> {
//! // Once, at startup. For any provider but Google, set `issuer` and use `connect`.
//! let google = OidcClient::new(ProviderMetadata::google(), &OidcConfig {
//!     client_id: "123.apps.googleusercontent.com".into(),
//!     client_secret: "from the environment".into(),
//!     redirect_uri: "https://app.example.com/auth/callback".into(),
//!     ..Default::default()
//! })?;
//!
//! // On "sign in": keep `pending` in the user's session and redirect to `url`.
//! let (url, pending) = google.start_login()?;
//!
//! // On the callback: take `pending` out of the session. State, nonce, PKCE and the ID
//! // token are all checked here.
//! let login = google.finish_login::<Profile>(pending, &callback).await?;
//! println!("{} is {}", login.claims.sub, login.claims.custom.email);
//! # let _ = url;
//! # Ok(())
//! # }
//! ```
//!
//! Know users by `sub`, never by email address: an address can change hands.
//!
//! # Being a provider
//!
//! See [`Provider`].

mod address;
mod client;
mod error;
mod jwks;
mod metadata;
mod provider;
mod random;
mod recent;

pub use client::{Login, LoginCallback, OidcClient, OidcConfig, PendingLogin, Tokens};
pub use error::OidcError;
pub use metadata::ProviderMetadata;
pub use provider::{
    AuthorizeError, AuthorizeParams, AuthorizeRequest, BoxError, ClientStore, Denial, Grant,
    GrantStore, InMemoryGrants, OAuthError, Provider, ProviderConfig, ProviderError,
    RegisteredClient, SignedInUser, TokenRequest, TokenResponse, TokenSigner,
};
