//! Signing users in with another provider.
//!
//! `setup` builds the client. A login starts and ends in `login`, which gets its tokens
//! through `tokens` and has the ID token checked by `id_token`.

mod config;
mod id_token;
mod login;
mod setup;
mod tokens;

pub use config::OidcConfig;
pub use login::{Login, LoginCallback, PendingLogin};
pub use setup::OidcClient;
pub use tokens::Tokens;
