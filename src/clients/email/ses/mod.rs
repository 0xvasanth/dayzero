//! Email through Amazon SES.

mod client;
mod failure;
mod options;
mod request;

pub use client::Ses;
pub use options::SesOptions;
