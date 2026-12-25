//! `src/users.rs` of the example in the README.

use dayzero::prelude::*;

/// An app looks the token up, in its database or with `dayzero::auth`.
pub async fn who_is_calling(token: Token) -> Result<Option<Caller>> {
    let is_ann = token.0.as_deref() == Some("ann");
    Ok(is_ann.then(|| Caller::new("ann").permissions(["notes:write"])))
}
