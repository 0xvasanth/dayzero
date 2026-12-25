//! Content delivery: telling the caches near the users that a file has changed.
//!
//! A handler asks for [`Cdn`], and the settings name the provider:
//!
//! ```no_run
//! use dayzero::cdn::Cdn;
//!
//! # async fn example(cdn: Cdn) -> dayzero::Result<()> {
//! cdn.forget(&["/index.html", "/docs/*"]).await?;
//! # Ok(())
//! # }
//! ```

mod client;
#[cfg(feature = "cloudfront")]
mod cloudfront;
mod error;
#[cfg(feature = "gcp-cdn")]
mod gcp_cdn;
mod path;
#[cfg(any(feature = "cloudfront", feature = "gcp-cdn"))]
mod wait;

pub use client::Cdn;
#[cfg(feature = "cloudfront")]
pub use cloudfront::{CloudFront, Invalidation};
pub use error::CdnError;
#[cfg(feature = "gcp-cdn")]
pub use gcp_cdn::{GcpCdn, Operation};

use std::any::Any;

use async_trait::async_trait;

/// A service that keeps copies of files near the users. One provider stands for one site,
/// which CloudFront calls a distribution and Google a URL map.
///
/// An app can bring its own. The trait needs `#[async_trait]`, from the crate `async-trait` in the
/// `Cargo.toml` of the app, and [`App::provide`](crate::App::provide) takes the [`Cdn`] around
/// it. [`EmailProvider`](crate::email::EmailProvider) has an example.
#[async_trait]
pub trait CdnProvider: Any + Send + Sync {
    /// Start dropping the copies of these paths. [`Cdn::forget`] says what a path looks like,
    /// and has checked them all. Calling this again with the same paths must do no harm.
    async fn forget(&self, paths: &[&str]) -> Result<(), CdnError>;

    /// Look up the site.
    async fn ping(&self) -> Result<(), CdnError>;
}
