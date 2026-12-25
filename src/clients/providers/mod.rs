//! What several clients of one provider share.

#[cfg(feature = "aws")]
pub(crate) mod aws;
#[cfg(feature = "gcp")]
// Storage, encryption keys and content delivery each use a part of it.
#[cfg_attr(
    not(all(feature = "gcs", feature = "gcp-kms", feature = "gcp-cdn")),
    allow(dead_code, unused_imports)
)]
pub mod gcp;
#[cfg(feature = "redis")]
pub mod redis;
