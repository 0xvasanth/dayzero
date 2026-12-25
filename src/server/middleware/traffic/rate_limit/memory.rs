//! Counts in this process.

use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use tokio::time::Instant;

use crate::server::middleware::traffic::StoreError;
use crate::server::middleware::traffic::rate_limit::{RateLimit, Status, Store};

/// Counts in this process. With several copies of the app, each allows the full limit.
///
/// Holds a limited number of keys. When it is full, the one that has used the least is
/// forgotten, so a flood of new keys cannot free one that is being held back.
pub(super) struct Memory {
    max_keys: usize,
    counts: Mutex<Counts>,
}

#[derive(Default)]
struct Counts {
    /// When each key's full limit is available again. After that it need not be kept.
    full_at: HashMap<Arc<str>, Instant>,
    order: BTreeSet<(Instant, Arc<str>)>,
}

impl Counts {
    fn forget_first(&mut self) {
        if let Some((_, key)) = self.order.pop_first() {
            self.full_at.remove(&key);
        }
    }
}

impl Memory {
    /// Hold at most `max_keys` keys, at least 1. Each takes around 300 bytes.
    fn new(max_keys: usize) -> Self {
        Self {
            max_keys: max_keys.max(1),
            counts: Mutex::default(),
        }
    }
}

impl Default for Memory {
    /// Holds 100,000 keys, around 30 MB.
    fn default() -> Self {
        Self::new(100_000)
    }
}

#[async_trait]
impl Store for Memory {
    async fn take(&self, key: &str, limit: &RateLimit) -> Result<Status, StoreError> {
        let mut counts = self.counts.lock().unwrap_or_else(PoisonError::into_inner);
        let now = Instant::now();
        while counts
            .order
            .first()
            .is_some_and(|(full_at, _)| *full_at <= now)
        {
            counts.forget_first();
        }

        let known = counts.full_at.get_key_value(key);
        let known = known.map(|(key, full_at)| (*full_at, Arc::clone(key)));
        let full_at = known.as_ref().map_or(now, |(full_at, _)| *full_at);
        let backlog = u64::try_from((full_at - now).as_micros()).unwrap_or(u64::MAX);
        let after = backlog.saturating_add(limit.interval());
        if after > limit.window() {
            return Ok(limit.status(false, backlog));
        }

        let key = match known {
            Some(entry) => {
                counts.order.remove(&entry);
                entry.1
            }
            None => {
                if counts.full_at.len() >= self.max_keys {
                    counts.forget_first();
                }
                key.into()
            }
        };
        let full_at = now + Duration::from_micros(after);
        counts.order.insert((full_at, Arc::clone(&key)));
        counts.full_at.insert(key, full_at);
        Ok(limit.status(true, after))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn a_flood_of_keys_does_not_free_one_that_is_held_back() {
        let store = Memory::new(10);
        let limit = RateLimit {
            requests: 3,
            ..Default::default()
        };
        for _ in 0..3 {
            assert!(store.take("abuser", &limit).await.unwrap().allowed);
        }
        for key in 0..1000 {
            store.take(&format!("new-{key}"), &limit).await.unwrap();
        }
        assert!(!store.take("abuser", &limit).await.unwrap().allowed);
        // The others were forgotten to make room.
        let status = store.take("new-0", &limit).await.unwrap();
        assert_eq!(status.remaining, 2);
    }

    #[tokio::test]
    async fn extreme_settings_do_not_overflow_or_lock_everyone_out() {
        let store = Memory::new(0);
        for (requests, period_secs) in [(0, 0), (u32::MAX, 1), (1, u64::MAX), (u32::MAX, u64::MAX)]
        {
            let limit = RateLimit {
                requests,
                period_secs,
                ..Default::default()
            };
            let key = format!("{requests}/{period_secs}");
            assert!(store.take(&key, &limit).await.unwrap().allowed, "{key}");
        }
    }
}
