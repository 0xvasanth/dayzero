//! Being an OpenID Connect provider: signing users in to other apps.
//!
//! `setup` builds the provider. A client sends a user (`authorize`, `request`), trades the
//! code for tokens (`authenticate`, `token`, `issue`) and asks about the user (`userinfo`).
//! None of it knows how a request arrives or how an answer is sent.

mod authenticate;
mod authorize;
mod clients;
mod config;
mod documents;
mod error;
mod grants;
mod issue;
mod memory;
mod pkce;
mod request;
mod scopes;
mod setup;
mod signer;
mod store;
mod token;
mod types;
mod userinfo;

pub use clients::{ClientStore, RegisteredClient};
pub use config::ProviderConfig;
pub use error::{AuthorizeError, BoxError, OAuthError, ProviderError};
pub use grants::{Grant, GrantStore};
pub use memory::InMemoryGrants;
pub use setup::Provider;
pub use signer::TokenSigner;
pub use types::{
    AuthorizeParams, AuthorizeRequest, Denial, SignedInUser, TokenRequest, TokenResponse,
};
