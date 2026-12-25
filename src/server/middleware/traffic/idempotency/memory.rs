//! Answers kept in this process.

use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use tokio::time::Instant;

use crate::server::middleware::traffic::StoreError;
use crate::server::middleware::traffic::idempotency::{Kept, LONGEST_KEEP, State, Store};

/// About what one entry takes besides its answer.
const ENTRY_BYTES: usize = 512;

/// Keeps answers in this process. They are lost on restart, and other copies of the app do not see
/// them.
///
/// Holds a limited amount. When it is full, the answers kept the longest are forgotten,
/// and their requests would be handled again. Requests in progress are never forgotten.
pub(super) struct Memory {
    max_bytes: usize,
    contents: Mutex<Contents>,
}

#[derive(Default)]
struct Contents {
    entries: HashMap<Arc<str>, Entry>,
    /// Keys by when they expire.
    running: BTreeSet<(Instant, Arc<str>)>,
    done: BTreeSet<(Instant, Arc<str>)>,
    bytes: usize,
}

struct Entry {
    fingerprint: String,
    token: String,
    expires: Instant,
    answer: Option<Kept>,
    bytes: usize,
}

impl Contents {
    fn remove(&mut self, key: &Arc<str>) {
        if let Some(entry) = self.entries.remove(key) {
            self.bytes -= entry.bytes;
            let at = (entry.expires, Arc::clone(key));
            self.running.remove(&at);
            self.done.remove(&at);
        }
    }

    fn expire(&mut self, now: Instant) {
        loop {
            let first = [self.running.first(), self.done.first()]
                .into_iter()
                .flatten()
                .min();
            match first {
                Some((expires, key)) if *expires <= now => {
                    let key = Arc::clone(key);
                    self.remove(&key);
                }
                _ => return,
            }
        }
    }

    /// Forget old answers until `bytes` more fit.
    fn make_room(&mut self, bytes: usize, max_bytes: usize) -> Result<(), StoreError> {
        while self.bytes.saturating_add(bytes) > max_bytes {
            let Some((_, key)) = self.done.first() else {
                return Err(StoreError("the store in this process is full".into()));
            };
            let key = Arc::clone(key);
            self.remove(&key);
        }
        Ok(())
    }

    fn insert(&mut self, key: Arc<str>, entry: Entry) {
        self.bytes += entry.bytes;
        let order = match entry.answer {
            Some(_) => &mut self.done,
            None => &mut self.running,
        };
        order.insert((entry.expires, Arc::clone(&key)));
        self.entries.insert(key, entry);
    }

    /// The entry, if it belongs to `token` and has no answer yet.
    fn claimed(&self, key: &str, token: &str) -> Option<(Arc<str>, String)> {
        let (key, entry) = self.entries.get_key_value(key)?;
        let own = entry.token == token && entry.answer.is_none();
        own.then(|| (Arc::clone(key), entry.fingerprint.clone()))
    }
}

impl Memory {
    /// Hold about `max_bytes` at most.
    pub(super) fn new(max_bytes: usize) -> Self {
        Self {
            max_bytes,
            contents: Mutex::default(),
        }
    }

    fn with<T>(&self, run: impl FnOnce(&mut Contents, usize) -> T) -> T {
        let mut contents = self.contents.lock().unwrap_or_else(PoisonError::into_inner);
        contents.expire(Instant::now());
        run(&mut contents, self.max_bytes)
    }
}

impl Default for Memory {
    /// Holds 64 MiB.
    fn default() -> Self {
        Self::new(64 * 1024 * 1024)
    }
}

/// Within what `Instant` can represent.
fn after(duration: Duration) -> Instant {
    Instant::now() + duration.min(LONGEST_KEEP)
}

#[async_trait]
impl Store for Memory {
    async fn begin(
        &self,
        key: &str,
        fingerprint: &str,
        token: &str,
        hold: Duration,
    ) -> Result<State, StoreError> {
        self.with(|contents, max_bytes| {
            if let Some(entry) = contents.entries.get(key) {
                return Ok(match &entry.answer {
                    _ if entry.fingerprint != fingerprint => State::Mismatch,
                    Some(answer) => State::Done(answer.clone()),
                    None => State::InProgress,
                });
            }
            contents.make_room(ENTRY_BYTES, max_bytes)?;
            let entry = Entry {
                fingerprint: fingerprint.to_owned(),
                token: token.to_owned(),
                expires: after(hold),
                answer: None,
                bytes: ENTRY_BYTES,
            };
            contents.insert(key.into(), entry);
            Ok(State::Started)
        })
    }

    async fn finish(
        &self,
        key: &str,
        token: &str,
        answer: Kept,
        keep: Duration,
    ) -> Result<(), StoreError> {
        self.with(|contents, max_bytes| {
            let Some((key, fingerprint)) = contents.claimed(key, token) else {
                return Ok(());
            };
            let headers = answer.headers.iter();
            let headers: usize = headers
                .map(|(name, value)| name.len() + value.len() + 48)
                .sum();
            let extra = headers + answer.body.len();
            contents.make_room(extra, max_bytes)?;
            contents.remove(&key);
            let entry = Entry {
                fingerprint,
                token: token.to_owned(),
                expires: after(keep),
                answer: Some(answer),
                bytes: ENTRY_BYTES + extra,
            };
            contents.insert(key, entry);
            Ok(())
        })
    }

    async fn release(&self, key: &str, token: &str) -> Result<(), StoreError> {
        self.with(|contents, _| {
            if let Some((key, _)) = contents.claimed(key, token) {
                contents.remove(&key);
            }
        });
        Ok(())
    }
}
