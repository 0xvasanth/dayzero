//! Files in S3, and in stores that speak its protocol.

mod address;
mod bucket;
mod connect;
mod error;
mod list;
mod object;
mod provider;
mod upload;

pub use connect::S3;
