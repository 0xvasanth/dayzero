//! What users allowed clients to do, and where that is kept.

use std::fmt;
use std::time::Duration;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::error::BoxError;

/// What a user allowed a client to do. Stores save it, for example as JSON, and need
/// not look inside.
#[derive(Clone, Serialize, Deserialize)]
pub struct Grant {
    /// Shared by everything that comes from one sign-in.
    pub(super) id: String,
    pub(super) client_id: String,
    pub(super) subject: String,
    pub(super) claims: Map<String, Value>,
    pub(super) scopes: Vec<String>,
    pub(super) redirect_uri: String,
    pub(super) code_challenge: String,
    pub(super) nonce: Option<String>,
    pub(super) auth_time: Option<u64>,
    /// Seconds since 1970. Checked as well, in case a store keeps grants for too long.
    pub(super) expires_at: u64,
}

impl fmt::Debug for Grant {
    /// Leaves out everything about the user.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Grant")
            .field("client_id", &self.client_id)
            .field("scopes", &self.scopes)
            .finish_non_exhaustive()
    }
}

/// Remembers codes, refresh tokens and which of them were used.
///
/// [`InMemoryGrants`](crate::auth::oidc::InMemoryGrants) is a stand-in for development. In
/// production, keep them in a database or Redis that all processes share:
/// each method is a single command in Redis or SQL. Keys are hashes, so a stolen copy of
/// the store holds no usable codes or tokens, but it does hold users' claims.
#[async_trait]
pub trait GrantStore: Send + Sync + 'static {
    /// Save a grant for `ttl`. Redis: `SET key grant EX ttl`.
    async fn save(&self, key: &str, grant: &Grant, ttl: Duration) -> Result<(), BoxError>;

    /// Load a grant that has not expired. Redis: `GET key`.
    async fn load(&self, key: &str) -> Result<Option<Grant>, BoxError>;

    /// Mark a key for `ttl`, and return whether it was unmarked before.
    ///
    /// This must be one atomic step: of several calls at once, exactly one may return
    /// true. It is what makes a code work only once. Redis: `SET mark:key 1 NX EX ttl`.
    /// SQL: `INSERT ... ON CONFLICT DO NOTHING`, true if a row was added.
    async fn mark(&self, key: &str, ttl: Duration) -> Result<bool, BoxError>;

    /// Whether a key is marked. Must see every earlier `mark`, so do not read from a
    /// replica. Redis: `EXISTS mark:key`.
    async fn is_marked(&self, key: &str) -> Result<bool, BoxError>;

    /// What this store is, if production must refuse it. A store that lasts keeps the default,
    /// `None`.
    fn stand_in(&self) -> Option<&'static str> {
        None
    }
}
