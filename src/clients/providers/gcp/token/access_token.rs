//! A token that the app's own source gives out.

use std::{fmt, time::Duration};

/// A token from your own [token source](crate::clients::providers::gcp::Gcp::with_token_source).
#[derive(Clone)]
pub struct AccessToken {
    pub(super) value: String,
    pub(super) expires_in: Duration,
}

impl AccessToken {
    /// A token that is valid for `expires_in` from now.
    pub fn new(value: impl Into<String>, expires_in: Duration) -> Self {
        Self {
            value: value.into(),
            expires_in,
        }
    }
}

impl fmt::Debug for AccessToken {
    /// Hides the token.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AccessToken")
            .field("value", &"***")
            .field("expires_in", &self.expires_in)
            .finish()
    }
}
