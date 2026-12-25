//! Tokens, passwords and sign-in.
//!
//! [`bearer_token`] reads an `Authorization` header. The feature `auth` adds [`Jwt`], which issues
//! and checks access and refresh tokens, and [`Passwords`], which hashes passwords. The feature
//! `oidc` adds [`oidc`], to sign users in with another provider or to be one.
//!
//! # Who is calling
//!
//! An app decides itself what a token has to say. One function of its own turns the token of a
//! request into a [`Caller`](crate::Caller), and every access rule asks it, see
//! [`App::caller`](crate::App::caller):
//!
#![cfg_attr(feature = "auth", doc = "```")]
#![cfg_attr(not(feature = "auth"), doc = "```ignore")]
//! use dayzero::auth::{Jwt, JwtConfig, TokenPair};
//! use dayzero::prelude::*;
//! use serde::{Deserialize, Serialize};
//!
//! /// What the app writes into its tokens, besides the user's ID.
//! #[derive(Serialize, Deserialize)]
//! struct Role {
//!     role: String,
//! }
//!
//! /// `None` if the request has no token. A token that is not valid is an error, a 401.
//! async fn who_is_calling(Token(token): Token, State(jwt): State<Jwt>) -> Result<Option<Caller>> {
//!     let Some(token) = token else {
//!         return Ok(None);
//!     };
//!     // A refresh token is refused here. It only gets new tokens, and does not say who is calling.
//!     let claims = jwt.verify_access::<Role>(&token)?;
//!     Ok(Some(Caller::new(claims.sub).permissions([claims.custom.role])))
//! }
//!
//! /// When a user signs in. An app checks the password first, see `Passwords`.
//! async fn sign_in(State(jwt): State<Jwt>) -> Result<Json<TokenPair>> {
//!     let role = Role { role: "admin".into() };
//!     Ok(Json(jwt.issue_pair("user-42", &role)?))
//! }
//!
//! fn app() -> App {
//!     let routes = Routes::new("/")
//!         .post("/sign-in", sign_in, Access::Public)
//!         .get("/me", async |caller: Caller| caller.id().to_owned(), Access::needs("admin"));
//!     App::new("notes")
//!         // The section `jwt` of the settings: `issuer`, `audience`, and in the variable
//!         // `NOTES_JWT_KEY` a secret of at least 32 random bytes.
//!         .settings::<JwtConfig>("jwt")
//!         .provide(async |State(config): State<JwtConfig>| Ok(Jwt::new(&config)?))
//!         .caller(who_is_calling)
//!         .routes(routes)
//! }
//! # #[tokio::main(flavor = "current_thread")]
//! # async fn main() -> Result<()> {
//! # let app = app().server(dayzero::server::adapters::Plain);
//! # let app = dayzero::testing::TestApp::new(app).set("jwt.audience", "notes");
//! # let app = app.set("jwt.key", "at least 32 random bytes go here.....").start().await?;
//! # let tokens: TokenPair = app.post("/sign-in").await.expect_status(200).json();
//! # let me = app.get("/me").bearer(&tokens.access_token).await;
//! # assert_eq!(me.expect_status(200).text(), "user-42");
//! # app.get("/me").bearer(&tokens.refresh_token).await.expect_status(401);
//! # app.get("/me").await.expect_status(401);
//! # Ok(())
//! # }
//! ```
//!
//! Signing uses AWS-LC, not the `rsa` crate, whose private key operations leak timing
//! (RUSTSEC-2023-0071).

mod bearer;
#[cfg(feature = "auth")]
mod jwt;
#[cfg(feature = "oidc")]
pub mod oidc;
#[cfg(feature = "auth")]
mod password;

pub(crate) use bearer::after_bearer;
pub use bearer::bearer_token;
#[cfg(feature = "auth")]
pub use jwt::{Claims, Jwt, JwtConfig, JwtError, JwtKey, JwtKeys, TokenPair};
#[cfg(feature = "auth")]
pub use password::{PasswordConfig, PasswordError, Passwords};
