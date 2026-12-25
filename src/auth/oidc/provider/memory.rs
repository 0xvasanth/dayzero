//! Grants kept in this process, for development and tests.

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use tokio::time::Instant;

use super::error::BoxError;
use super::grants::{Grant, GrantStore};

const SWEEP_INTERVAL: Duration = Duration::from_secs(60);

/// A stand-in for a real [`GrantStore`], for development and tests: it keeps grants in the
/// memory of this process.
///
/// Users have to sign in again after a restart. With several processes, a code from one is
/// unknown to the others, and a refresh token that was stolen and used is not noticed by them.
/// So production should refuse it; see [`Provider::stand_in`](crate::auth::oidc::Provider::stand_in).
#[derive(Debug, Default)]
pub struct InMemoryGrants {
    state: Mutex<State>,
}

#[derive(Debug, Default)]
struct State {
    grants: HashMap<String, (Grant, Instant)>,
    marks: HashMap<String, Instant>,
    next_sweep: Option<Instant>,
}

impl InMemoryGrants {
    fn state(&self) -> MutexGuard<'_, State> {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let now = Instant::now();
        if state.next_sweep.is_none_or(|at| at <= now) {
            state.grants.retain(|_, (_, until)| *until > now);
            state.marks.retain(|_, until| *until > now);
            state.next_sweep = Some(now + SWEEP_INTERVAL);
        }
        state
    }
}

#[async_trait]
impl GrantStore for InMemoryGrants {
    async fn save(&self, key: &str, grant: &Grant, ttl: Duration) -> Result<(), BoxError> {
        let entry = (grant.clone(), Instant::now() + ttl);
        self.state().grants.insert(key.into(), entry);
        Ok(())
    }

    async fn load(&self, key: &str) -> Result<Option<Grant>, BoxError> {
        let state = self.state();
        let grant = state.grants.get(key);
        Ok(grant
            .filter(|(_, until)| *until > Instant::now())
            .map(|(grant, _)| grant.clone()))
    }

    async fn mark(&self, key: &str, ttl: Duration) -> Result<bool, BoxError> {
        let now = Instant::now();
        let before = self.state().marks.insert(key.into(), now + ttl);
        Ok(before.is_none_or(|until| until <= now))
    }

    async fn is_marked(&self, key: &str) -> Result<bool, BoxError> {
        let state = self.state();
        Ok(state
            .marks
            .get(key)
            .is_some_and(|until| *until > Instant::now()))
    }

    fn stand_in(&self) -> Option<&'static str> {
        Some("sign-ins in memory")
    }
}
