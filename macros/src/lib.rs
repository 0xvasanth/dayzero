//! The attribute `#[api(…)]` of [dayzero](https://docs.rs/dayzero).
//!
//! An app uses it as `dayzero::openapi::api`, where its docs are.

mod entry;
mod expand;
mod response;
mod values;

use proc_macro::TokenStream;

/// Describe a route above its handler, and leave only `doc!(handler)` to the list of routes.
#[proc_macro_attribute]
pub fn api(entries: TokenStream, handler: TokenStream) -> TokenStream {
    expand::api(entries.into(), handler.into()).into()
}
