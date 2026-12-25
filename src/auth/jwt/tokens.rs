//! Issuing and checking access and refresh tokens.

use std::fmt;
use std::sync::Arc;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::auth::jwt::claims::{claims_object, unix_now};
use crate::auth::jwt::verify::{Rules, verify};
use crate::auth::{Claims, JwtConfig, JwtError, JwtKeys};

/// The header type of an access token (RFC 9068).
pub(in crate::auth) const ACCESS: &str = "at+jwt";
const REFRESH: &str = "rt+jwt";

const RESERVED: [&str; 7] = ["iss", "sub", "aud", "exp", "iat", "nbf", "jti"];

/// Issues and checks access and refresh tokens. Cheap to clone.
///
/// Every check covers the signature, `exp` and `nbf`, the kind of token, and `iss` and
/// `aud` as configured.
#[derive(Debug, Clone)]
pub struct Jwt {
    inner: Arc<Inner>,
}

#[derive(Debug)]
struct Inner {
    keys: JwtKeys,
    config: JwtConfig,
}

/// An access token and the refresh token to get the next one. `Debug` hides both.
#[derive(Clone, Serialize, Deserialize)]
pub struct TokenPair {
    /// Sent with each request.
    pub access_token: String,
    /// Exchanged for a new pair when the access token expires.
    pub refresh_token: String,
    /// Seconds until the access token expires.
    pub expires_in: u64,
}

impl fmt::Debug for TokenPair {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TokenPair")
            .field("expires_in", &self.expires_in)
            .finish_non_exhaustive()
    }
}

impl Jwt {
    /// Set up from settings. Errors name the setting to fix.
    pub fn new(config: &JwtConfig) -> Result<Self, JwtError> {
        Self::with_keys(config.keys()?, config)
    }

    /// Like [`new`](Self::new), with keys the app loaded itself. The key settings are
    /// ignored.
    pub fn with_keys(keys: impl Into<JwtKeys>, config: &JwtConfig) -> Result<Self, JwtError> {
        config.check()?;
        // The keys live in `keys` from here on.
        let config = JwtConfig {
            key: String::new(),
            previous_keys: Vec::new(),
            ..config.clone()
        };
        let keys = keys.into();
        Ok(Self {
            inner: Arc::new(Inner { keys, config }),
        })
    }

    /// Issue an access token. `custom` is a struct or map of the app's own claims, or
    /// `()` for none. Standard claims in it are refused.
    pub fn issue_access(&self, subject: &str, custom: &impl Serialize) -> Result<String, JwtError> {
        self.issue(ACCESS, self.inner.config.access_ttl_secs, subject, custom)
    }

    /// Issue a refresh token, which [`verify_access`](Self::verify_access) refuses.
    pub fn issue_refresh(
        &self,
        subject: &str,
        custom: &impl Serialize,
    ) -> Result<String, JwtError> {
        self.issue(REFRESH, self.inner.config.refresh_ttl_secs, subject, custom)
    }

    /// Issue both. Only the access token gets the `custom` claims, so that a refresh
    /// reads them anew instead of repeating a role the user may have lost.
    pub fn issue_pair(
        &self,
        subject: &str,
        custom: &impl Serialize,
    ) -> Result<TokenPair, JwtError> {
        Ok(TokenPair {
            access_token: self.issue_access(subject, custom)?,
            refresh_token: self.issue_refresh(subject, &())?,
            expires_in: self.inner.config.access_ttl_secs,
        })
    }

    /// Check an access token and return its claims.
    pub fn verify_access<C: DeserializeOwned>(&self, token: &str) -> Result<Claims<C>, JwtError> {
        self.verify(ACCESS, token)
    }

    /// Check a refresh token and return its claims.
    ///
    /// The token stays valid until it expires. To make it usable once, remember its
    /// `jti`.
    pub fn verify_refresh<C: DeserializeOwned>(&self, token: &str) -> Result<Claims<C>, JwtError> {
        self.verify(REFRESH, token)
    }

    /// The public keys as a JWKS document, for services that verify our tokens. Shared
    /// secrets are left out.
    pub fn jwks(&self) -> Value {
        self.inner.keys.jwks()
    }

    fn issue(
        &self,
        typ: &str,
        ttl_secs: u64,
        subject: &str,
        custom: &impl Serialize,
    ) -> Result<String, JwtError> {
        let mut claims = claims_object(custom)?;
        if let Some(name) = RESERVED.iter().find(|name| claims.contains_key(**name)) {
            return Err(JwtError::ReservedClaim((*name).into()));
        }
        if subject.is_empty() {
            return Err(JwtError::InvalidClaim("sub".into()));
        }
        let config = &self.inner.config;
        let now = unix_now();
        for (name, value) in [("iss", &config.issuer), ("aud", &config.audience)] {
            if !value.is_empty() {
                claims.insert(name.into(), value.as_str().into());
            }
        }
        claims.insert("sub".into(), subject.into());
        claims.insert("iat".into(), now.into());
        claims.insert("exp".into(), now.saturating_add(ttl_secs).into());
        claims.insert("jti".into(), Uuid::new_v4().to_string().into());
        self.inner.keys.active().sign(typ, claims)
    }

    fn verify<C: DeserializeOwned>(&self, typ: &str, token: &str) -> Result<Claims<C>, JwtError> {
        let config = &self.inner.config;
        let rules = Rules {
            issuers: Some(config.issuer.clone())
                .filter(|issuer| !issuer.is_empty())
                .into_iter()
                .collect(),
            audiences: (!config.skip_audience).then(|| vec![config.audience.clone()]),
            leeway_secs: config.leeway_secs,
        };
        let verified = verify(self.inner.keys.all(), token, &rules)?;
        if verified.typ != typ {
            return Err(JwtError::WrongKind);
        }
        Claims::from_map(verified.claims)
    }
}
