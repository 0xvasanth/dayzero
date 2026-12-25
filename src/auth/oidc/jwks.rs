//! A provider's signing keys, kept for as long as it allows.

use std::sync::{Arc, PoisonError, RwLock};
use std::time::Duration;

use serde_json::Value;
use tokio::sync::Mutex;
use tokio::time::Instant;

use crate::auth::JwtKey;
use crate::auth::oidc::OidcError;
use crate::clients::http;

/// Used when the provider does not say how long its keys may be kept.
const DEFAULT_TTL: Duration = Duration::from_secs(60 * 60);
const MIN_TTL: Duration = Duration::from_secs(60);
const MAX_TTL: Duration = Duration::from_secs(24 * 60 * 60);
/// How long expired keys still count while the provider cannot be reached.
const STALE_GRACE: Duration = Duration::from_secs(60 * 60);
/// Shortest time between two requests caused by unknown key IDs, which anyone can make up.
const UNKNOWN_KEY_PAUSE: Duration = Duration::from_secs(30);
/// How long a failure is remembered, so that a provider in trouble is left alone.
const FAILURE_PAUSE: Duration = Duration::from_secs(5);

/// A provider's signing keys, fetched when needed and at most by one caller at a time.
#[derive(Debug)]
pub(super) struct JwksCache {
    url: String,
    state: RwLock<State>,
    fetching: Mutex<()>,
}

#[derive(Debug, Clone, Default)]
struct State {
    keys: Arc<Vec<JwtKey>>,
    fresh_until: Option<Instant>,
    /// When an unknown key ID last caused a request.
    unknown_key_at: Option<Instant>,
    failure: Option<(Instant, OidcError)>,
}

/// Which key a token needs.
#[derive(Clone, Copy)]
pub(super) enum Wanted<'a> {
    /// The one with this ID.
    Id(&'a str),
    /// Any, because the token has no key ID.
    Any,
    /// One that is not among these. They do not fit a token without a key ID.
    OtherThan(&'a Arc<Vec<JwtKey>>),
}

/// What the cache can do for a token without a request.
enum Lookup {
    Answer(Result<Arc<Vec<JwtKey>>, OidcError>),
    Fetch { unknown_key: bool },
}

impl JwksCache {
    pub(super) fn new(url: String) -> Self {
        Self {
            url,
            state: RwLock::default(),
            fetching: Mutex::new(()),
        }
    }

    /// The keys to check a token with. Fetches them if they are missing, too old, or do
    /// not include the `wanted` one, which happens when the provider has changed its keys.
    pub(super) async fn keys(
        &self,
        http: &http::Http,
        wanted: Wanted<'_>,
    ) -> Result<Arc<Vec<JwtKey>>, OidcError> {
        // Known keys are served without waiting, even while someone else is fetching. Who needs
        // another key waits for that request: it may bring the one that is missing.
        let state = self.state();
        if state.has(wanted)
            && let Lookup::Answer(answer) = state.lookup(wanted)
        {
            return answer;
        }
        let _fetching = self.fetching.lock().await;
        // Whoever held the lock may have fetched what we need.
        let unknown_key = match self.state().lookup(wanted) {
            Lookup::Answer(answer) => return answer,
            Lookup::Fetch { unknown_key } => unknown_key,
        };
        // Written before the request, so that it counts even if this caller gives up.
        if unknown_key {
            self.update(|state| state.unknown_key_at = Some(Instant::now()));
        }
        match fetch(http, &self.url).await {
            Ok((keys, ttl)) => {
                let keys = Arc::new(keys);
                self.update(|state| {
                    state.keys = Arc::clone(&keys);
                    state.fresh_until = Some(Instant::now() + ttl);
                    state.failure = None;
                });
                Ok(keys)
            }
            Err(error) => {
                self.update(|state| state.failure = Some((Instant::now(), error.clone())));
                let state = self.state();
                if state.is_usable() && state.has(wanted) {
                    tracing::warn!(%error, "signing keys could not be renewed, using old ones");
                    return Ok(state.keys);
                }
                Err(error)
            }
        }
    }

    fn state(&self) -> State {
        self.state
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn update(&self, change: impl FnOnce(&mut State)) {
        change(&mut self.state.write().unwrap_or_else(PoisonError::into_inner));
    }
}

impl State {
    fn lookup(&self, wanted: Wanted<'_>) -> Lookup {
        let fresh = self.fresh_until.is_some_and(|until| Instant::now() < until);
        let known = self.has(wanted);
        if fresh && known {
            return Lookup::Answer(Ok(Arc::clone(&self.keys)));
        }
        if let Some((at, error)) = &self.failure
            && at.elapsed() < FAILURE_PAUSE
        {
            return Lookup::Answer(if self.is_usable() && known {
                Ok(Arc::clone(&self.keys))
            } else {
                Err(error.clone())
            });
        }
        let paused = self
            .unknown_key_at
            .is_some_and(|at| at.elapsed() < UNKNOWN_KEY_PAUSE);
        if fresh && paused {
            // The caller finds that the key is not among these.
            return Lookup::Answer(Ok(Arc::clone(&self.keys)));
        }
        Lookup::Fetch { unknown_key: fresh }
    }

    fn has(&self, wanted: Wanted<'_>) -> bool {
        match wanted {
            Wanted::Id(id) => self.keys.iter().any(|key| key.id() == id),
            Wanted::Any => !self.keys.is_empty(),
            Wanted::OtherThan(tried) => !Arc::ptr_eq(&self.keys, tried),
        }
    }

    fn is_usable(&self) -> bool {
        self.fresh_until
            .is_some_and(|until| Instant::now() < until + STALE_GRACE)
    }
}

async fn fetch(http: &http::Http, url: &str) -> Result<(Vec<JwtKey>, Duration), OidcError> {
    let response = http.get(url).send().await?.error_for_status()?;
    let ttl = response
        .headers()
        .get("cache-control")
        .and_then(|value| value.to_str().ok())
        .map_or(DEFAULT_TTL, ttl);
    let document: Value = response.json().await?;
    let keys: Vec<_> = document["keys"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(JwtKey::from_published)
        .collect();
    if keys.is_empty() {
        return Err(OidcError::NoKeys);
    }
    Ok((keys, ttl))
}

fn ttl(cache_control: &str) -> Duration {
    let mut ttl = DEFAULT_TTL;
    for directive in cache_control.split(',') {
        let directive = directive.trim().to_ascii_lowercase();
        if directive == "no-store" || directive == "no-cache" {
            return MIN_TTL;
        }
        if let Some(seconds) = directive
            .strip_prefix("max-age=")
            .and_then(|seconds| seconds.trim_matches('"').parse().ok())
        {
            ttl = Duration::from_secs(seconds);
        }
    }
    ttl.clamp(MIN_TTL, MAX_TTL)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cache_lifetimes_are_read_and_bounded() {
        for (header, seconds) in [
            ("public, max-age=21600, must-revalidate", 21_600),
            ("Max-Age=300", 300),
            ("max-age=0", 60),
            ("max-age=99999999", 86_400),
            ("max-age=600, no-cache", 60),
            ("max-age=soon", 3_600),
            ("private", 3_600),
        ] {
            assert_eq!(ttl(header), Duration::from_secs(seconds), "{header}");
        }
    }

    /// What `lookup` decides for a cache holding key `known`, `age` after it was filled.
    fn decide(age: Duration, key_id: &str, change: impl FnOnce(&mut State)) -> &'static str {
        let now = Instant::now();
        let mut state = State {
            keys: Arc::new(vec![JwtKey::generate("known").unwrap()]),
            fresh_until: (now + DEFAULT_TTL).checked_sub(age),
            ..Default::default()
        };
        change(&mut state);
        match state.lookup(Wanted::Id(key_id)) {
            Lookup::Answer(Ok(_)) => "keys",
            Lookup::Answer(Err(_)) => "error",
            Lookup::Fetch { unknown_key: true } => "fetch for unknown key",
            Lookup::Fetch { unknown_key: false } => "fetch",
        }
    }

    #[tokio::test(start_paused = true)]
    async fn requests_are_made_only_when_they_can_help() {
        tokio::time::advance(Duration::from_secs(100_000)).await;
        let ago = |seconds| Instant::now().checked_sub(Duration::from_secs(seconds));
        let failed = |seconds| ago(seconds).map(|at| (at, OidcError::NoKeys));
        let (new, expired) = (Duration::ZERO, DEFAULT_TTL + MIN_TTL);
        let too_old = DEFAULT_TTL + STALE_GRACE + MIN_TTL;

        assert_eq!(decide(new, "known", |_| ()), "keys");
        assert_eq!(decide(expired, "known", |_| ()), "fetch");
        // Unknown key IDs: one request, then a pause.
        assert_eq!(decide(new, "other", |_| ()), "fetch for unknown key");
        assert_eq!(decide(new, "other", |s| s.unknown_key_at = ago(29)), "keys");
        assert_eq!(
            decide(new, "other", |s| s.unknown_key_at = ago(31)),
            "fetch for unknown key"
        );
        // After a failure: old keys for a while, and no request for a moment.
        assert_eq!(decide(expired, "known", |s| s.failure = failed(4)), "keys");
        assert_eq!(decide(expired, "other", |s| s.failure = failed(4)), "error");
        assert_eq!(decide(too_old, "known", |s| s.failure = failed(4)), "error");
        assert_eq!(decide(expired, "known", |s| s.failure = failed(6)), "fetch");
    }
}
