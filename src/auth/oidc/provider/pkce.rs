//! PKCE: only the client that asked for a code can redeem it (RFC 7636).

use crate::auth::oidc::random::sha256;
use crate::security::constant_time_eq;

/// Whether `verifier` is the secret behind `challenge`.
pub(super) fn is_proven(verifier: &str, challenge: &str) -> bool {
    is_pkce_text(verifier) && constant_time_eq(sha256(verifier).as_bytes(), challenge.as_bytes())
}

/// The form RFC 7636 gives to verifiers and challenges.
pub(super) fn is_pkce_text(text: &str) -> bool {
    (43..=128).contains(&text.len())
        && text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-._~".contains(&b))
}
