//! Content delivery through Amazon CloudFront.

mod batches;
mod client;

pub use client::{CloudFront, Invalidation};
