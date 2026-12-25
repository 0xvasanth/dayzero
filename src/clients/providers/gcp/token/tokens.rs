//! Keeping access tokens until shortly before they expire.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};

use tokio::{
    sync::Mutex as AsyncMutex,
    time::{Instant, timeout},
};

use crate::clients::http::{Http, HttpError};
use crate::clients::providers::gcp::token::source::{FETCH_TIMEOUT, unavailable};
use crate::clients::providers::gcp::token::{AccessToken, Source};

/// How long before it expires a token is replaced. The metadata server gives out the same
/// token until 5 minutes before the end, so asking earlier than that is useless.
const REFRESH_BEFORE: Duration = Duration::from_secs(4 * 60);
/// How long to keep using a token that is still valid after replacing it failed.
const REFRESH_PAUSE: Duration = Duration::from_secs(10);
/// How long a caller waits for the new token while the old one is still valid. Google usually
/// answers sooner, and then nobody gets a token that is about to expire.
const REPLACE_WAIT: Duration = Duration::from_millis(500);

/// Tokens in use, one for each set of scopes.
pub(crate) struct Tokens {
    pub(crate) source: Source,
    http: Http,
    slots: Mutex<HashMap<Vec<String>, Arc<AsyncMutex<Slot>>>>,
}

#[derive(Default)]
struct Slot {
    current: Option<Current>,
    failed: Option<(Instant, HttpError)>,
}

struct Current {
    value: String,
    refresh_at: Instant,
    expires_at: Instant,
}

impl Slot {
    fn keep(&mut self, token: AccessToken) -> String {
        let now = Instant::now();
        let lifetime = token.expires_in.min(Duration::from_secs(24 * 60 * 60));
        self.failed = None;
        self.current = Some(Current {
            value: token.value.clone(),
            refresh_at: now + (lifetime - REFRESH_BEFORE.min(lifetime / 4)),
            expires_at: now + lifetime,
        });
        token.value
    }
}

impl Tokens {
    pub(crate) fn new(source: Source, http: Http) -> Self {
        Self {
            source,
            http,
            slots: Mutex::default(),
        }
    }

    fn slot(&self, scopes: &[String]) -> Arc<AsyncMutex<Slot>> {
        let mut slots = self.slots.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(slot) = slots.get(scopes) {
            return Arc::clone(slot);
        }
        Arc::clone(slots.entry(scopes.to_vec()).or_default())
    }

    /// A valid token for `scopes`, which must be sorted. Only one caller fetches; the
    /// others wait for its result, or go on with the old token if that is still valid.
    pub(crate) async fn get(self: &Arc<Self>, scopes: &[String]) -> Result<String, HttpError> {
        let arrived = Instant::now();
        let slot = self.slot(scopes);
        let mut slot = slot.lock().await;
        let now = Instant::now();
        if let Some(current) = &mut slot.current
            && now < current.expires_at
        {
            let valid = current.value.clone();
            if now < current.refresh_at {
                return Ok(valid);
            }
            // Nobody else starts a fetch before this one has ended.
            current.refresh_at = now + FETCH_TIMEOUT + REFRESH_PAUSE;
            drop(slot);
            // A task of its own, because the caller may have less time than a fetch takes.
            let replacing = tokio::spawn(Arc::clone(self).replace(scopes.to_vec()));
            return Ok(match timeout(REPLACE_WAIT, replacing).await {
                Ok(Ok(Some(new))) => new,
                _ => valid,
            });
        }
        // The fetch this caller waited for failed. Callers that come later try again.
        if let Some((at, error)) = &slot.failed
            && *at > arrived
        {
            return Err(error.clone());
        }

        match self.fetch(scopes).await {
            Ok(token) => Ok(slot.keep(token)),
            Err(error) => {
                slot.failed = Some((Instant::now(), error.clone()));
                Err(error)
            }
        }
    }

    /// Replace a token that is still valid. The new one, if there is one.
    async fn replace(self: Arc<Self>, scopes: Vec<String>) -> Option<String> {
        let fetched = self.fetch(&scopes).await;
        let slot = self.slot(&scopes);
        let mut slot = slot.lock().await;
        match fetched {
            Ok(token) => Some(slot.keep(token)),
            Err(error) => {
                tracing::warn!(%error, "could not replace the google token, using the old one");
                if let Some(current) = &mut slot.current {
                    current.refresh_at = Instant::now() + REFRESH_PAUSE;
                }
                None
            }
        }
    }

    async fn fetch(&self, scopes: &[String]) -> Result<AccessToken, HttpError> {
        timeout(FETCH_TIMEOUT, self.source.fetch(&self.http, scopes))
            .await
            .unwrap_or_else(|_| Err(unavailable("timed out")))
    }

    /// Forget a token that Google refused, unless it was already replaced.
    pub(crate) async fn forget(&self, scopes: &[String], token: &str) {
        let slot = self.slot(scopes);
        let mut slot = slot.lock().await;
        if slot.current.as_ref().is_some_and(|now| now.value == token) {
            slot.current = None;
        }
    }

    /// The service account's email address, from the metadata server.
    pub(crate) async fn metadata_email(&self) -> Result<&str, HttpError> {
        self.source.metadata_email().await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::HttpConfig;
    use std::sync::atomic::{AtomicU32, Ordering};

    fn tokens(
        source: impl Fn(u32) -> Result<AccessToken, String> + Send + Sync + 'static,
    ) -> (Arc<Tokens>, Arc<AtomicU32>) {
        let calls = Arc::new(AtomicU32::new(0));
        let counter = Arc::clone(&calls);
        let source = Arc::new(source);
        let source = Source::custom(move |_| {
            let call = counter.fetch_add(1, Ordering::SeqCst);
            let source = Arc::clone(&source);
            async move {
                tokio::time::sleep(Duration::from_millis(50)).await;
                source(call)
            }
        });
        let http = Http::connect(&HttpConfig::default()).unwrap();
        (Arc::new(Tokens::new(source, http)), calls)
    }

    fn hour(call: u32) -> AccessToken {
        AccessToken::new(format!("t{call}"), Duration::from_secs(3600))
    }

    fn scopes(names: &[&str]) -> Vec<String> {
        names.iter().map(ToString::to_string).collect()
    }

    #[tokio::test(start_paused = true)]
    async fn a_token_is_replaced_before_it_expires() {
        let (tokens, calls) = tokens(|call| Ok(hour(call)));
        assert_eq!(tokens.get(&[]).await.unwrap(), "t0");
        tokio::time::advance(Duration::from_secs(3600 - 241)).await;
        assert_eq!(tokens.get(&[]).await.unwrap(), "t0");
        tokio::time::advance(Duration::from_secs(2)).await;
        assert_eq!(tokens.get(&[]).await.unwrap(), "t1");
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    #[tokio::test(start_paused = true)]
    async fn a_valid_token_outlives_a_failed_replacement() {
        let (tokens, calls) = tokens(|call| match call {
            0 => Ok(hour(0)),
            _ => Err("down".into()),
        });
        tokens.get(&[]).await.unwrap();
        tokio::time::advance(Duration::from_secs(3400)).await;
        assert_eq!(tokens.get(&[]).await.unwrap(), "t0");
        assert_eq!(tokens.get(&[]).await.unwrap(), "t0");
        assert_eq!(calls.load(Ordering::SeqCst), 2, "tries are spaced out");
        tokio::time::advance(Duration::from_secs(300)).await;
        assert!(tokens.get(&[]).await.is_err(), "expired");
    }

    #[tokio::test(start_paused = true)]
    async fn waiting_callers_share_one_fetch_and_its_failure() {
        let (tokens, calls) = tokens(|call| match call {
            0 => Err("down".into()),
            _ => Ok(hour(call)),
        });
        let all = futures::future::join_all((0..50).map(|_| tokens.get(&[]))).await;
        assert!(all.iter().all(Result::is_err));
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        // Not remembered for those who come later.
        let all = futures::future::join_all((0..50).map(|_| tokens.get(&[]))).await;
        assert!(all.iter().all(|token| token.as_ref().unwrap() == "t1"));
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    #[tokio::test(start_paused = true)]
    async fn each_set_of_scopes_has_its_own_token() {
        let (tokens, calls) = tokens(|call| Ok(hour(call)));
        let (a, b) = (scopes(&["a"]), scopes(&["b"]));
        assert_ne!(tokens.get(&a).await.unwrap(), tokens.get(&b).await.unwrap());
        tokens.get(&a).await.unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    #[tokio::test(start_paused = true)]
    async fn only_the_refused_token_is_forgotten() {
        let (tokens, calls) = tokens(|call| Ok(hour(call)));
        tokens.get(&[]).await.unwrap();
        tokens.forget(&[], "t0").await;
        assert_eq!(tokens.get(&[]).await.unwrap(), "t1");
        // A slower caller reports the old token again.
        tokens.forget(&[], "t0").await;
        assert_eq!(tokens.get(&[]).await.unwrap(), "t1");
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    #[tokio::test(start_paused = true)]
    async fn a_source_that_hangs_is_given_up_on() {
        let http = Http::connect(&HttpConfig::default()).unwrap();
        let source = Source::custom(|_| std::future::pending::<Result<AccessToken, String>>());
        let tokens = Arc::new(Tokens::new(source, http));
        let error = tokens.get(&[]).await.unwrap_err();
        assert!(error.to_string().contains("timed out"), "{error}");
    }

    /// A call gives up after its own time limit, which can be shorter than a fetch takes.
    async fn call_of_two_seconds(tokens: &Arc<Tokens>) -> String {
        let token = timeout(Duration::from_secs(2), tokens.get(&[])).await;
        token.expect("the call ran out of time").unwrap()
    }

    #[tokio::test(start_paused = true)]
    async fn a_valid_token_is_used_while_its_replacement_hangs() {
        let calls = Arc::new(AtomicU32::new(0));
        let counter = Arc::clone(&calls);
        let source = Source::custom(move |_| {
            let call = counter.fetch_add(1, Ordering::SeqCst);
            async move {
                if call > 0 {
                    std::future::pending::<()>().await;
                }
                Ok::<_, String>(hour(call))
            }
        });
        let http = Http::connect(&HttpConfig::default()).unwrap();
        let tokens = Arc::new(Tokens::new(source, http));
        tokens.get(&[]).await.unwrap();
        tokio::time::advance(Duration::from_secs(3400)).await;

        let all = futures::future::join_all((0..50).map(|_| call_of_two_seconds(&tokens))).await;
        assert!(all.iter().all(|token| token == "t0"));
        // Callers that leave at once do not start one fetch after the other either.
        for _ in 0..10 {
            let _ = timeout(Duration::from_millis(1), tokens.get(&[])).await;
        }
        assert_eq!(call_of_two_seconds(&tokens).await, "t0");
        assert_eq!(calls.load(Ordering::SeqCst), 2, "one fetch for all of them");
    }

    #[tokio::test(start_paused = true)]
    async fn a_replacement_arrives_although_no_caller_waits_that_long() {
        let source = {
            let calls = AtomicU32::new(0);
            Source::custom(move |_| {
                let call = calls.fetch_add(1, Ordering::SeqCst);
                async move {
                    tokio::time::sleep(Duration::from_secs(5)).await;
                    Ok::<_, String>(hour(call))
                }
            })
        };
        let http = Http::connect(&HttpConfig::default()).unwrap();
        let tokens = Arc::new(Tokens::new(source, http));
        tokens.get(&[]).await.unwrap();
        tokio::time::advance(Duration::from_secs(3400)).await;
        assert_eq!(call_of_two_seconds(&tokens).await, "t0");
        tokio::time::sleep(Duration::from_secs(5)).await;
        assert_eq!(call_of_two_seconds(&tokens).await, "t1");
    }
}
