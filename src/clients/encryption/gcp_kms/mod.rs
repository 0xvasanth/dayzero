//! Encryption with Google Cloud KMS.

mod client;
mod reply;

pub use client::{Encrypted, GcpKms};
