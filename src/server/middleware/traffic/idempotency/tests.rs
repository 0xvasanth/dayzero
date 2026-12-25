//! What every store has to do, and what happens when one breaks.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use http_body_util::BodyExt;
use tokio::time::{advance, sleep, timeout};

use super::layer::run;
use super::memory::Memory;
use super::*;
use crate::clients::Clients;
use crate::server::middleware::{Next, Per};
use crate::server::routes::{IntoResponse, Request};

fn response(size: usize) -> Kept {
    Kept {
        status: 200,
        headers: vec![("x-binary".into(), vec![0xff, 0x01])],
        body: vec![0xfe; size].into(),
    }
}

const MINUTE: Duration = Duration::from_secs(60);

/// What every store has to do.
async fn contract(store: &dyn Store) {
    let begin = |token: &'static str, print: &'static str| async move {
        store.begin("k", print, token, MINUTE).await.unwrap()
    };
    let starts = (0..20).map(|i| async move {
        store
            .begin("race", "f", &i.to_string(), MINUTE)
            .await
            .unwrap()
    });
    let states = futures::future::join_all(starts).await;
    let started = states.iter().filter(|state| **state == State::Started);
    assert_eq!(started.count(), 1);

    assert_eq!(begin("one", "f").await, State::Started);
    assert_eq!(begin("two", "f").await, State::InProgress);
    assert_eq!(begin("two", "g").await, State::Mismatch);

    // Another token can neither free nor finish it.
    store.release("k", "two").await.unwrap();
    store.finish("k", "two", response(1), MINUTE).await.unwrap();
    assert_eq!(begin("two", "f").await, State::InProgress);

    store.release("k", "one").await.unwrap();
    assert_eq!(begin("three", "g").await, State::Started);
    store
        .finish("k", "three", response(100), MINUTE)
        .await
        .unwrap();
    // Neither changes a response that is there.
    store.release("k", "three").await.unwrap();
    store
        .finish("k", "three", response(5), MINUTE)
        .await
        .unwrap();
    assert_eq!(begin("four", "g").await, State::Done(response(100)));
    assert_eq!(begin("four", "f").await, State::Mismatch);

    // A key whose holder crashed becomes free, and the late holder cannot touch it.
    let short = Duration::from_millis(50);
    assert_eq!(
        store.begin("crash", "f", "old", short).await.unwrap(),
        State::Started
    );
    sleep(Duration::from_millis(100)).await;
    let state = store.begin("crash", "f", "new", MINUTE).await.unwrap();
    assert_eq!(state, State::Started);
    store
        .finish("crash", "old", response(1), MINUTE)
        .await
        .unwrap();
    let state = store.begin("crash", "f", "x", MINUTE).await.unwrap();
    assert_eq!(state, State::InProgress);

    // A time that no clock can hold is a very long one.
    let state = store.begin("endless", "f", "t", Duration::MAX).await;
    assert_eq!(state.unwrap(), State::Started);
    let state = store.begin("endless", "f", "x", MINUTE).await.unwrap();
    assert_eq!(state, State::InProgress);
    // Or it would stay in Redis for years.
    store.release("endless", "t").await.unwrap();
}

#[tokio::test]
async fn in_memory_store_keeps_the_contract() {
    contract(&Memory::default()).await;
}

#[tokio::test(start_paused = true)]
async fn in_memory_store_is_bounded_and_never_forgets_running_requests() {
    let store = Memory::new(10_000);
    store.begin("running", "f", "t", MINUTE * 60).await.unwrap();
    for key in 0..100 {
        let key = format!("done-{key}");
        store.begin(&key, "f", "t", MINUTE).await.unwrap();
        store
            .finish(&key, "t", response(1000), MINUTE)
            .await
            .unwrap();
        advance(Duration::from_millis(1)).await;
    }
    let state = |key: &'static str| {
        let store = &store;
        async move { store.begin(key, "f", "other", MINUTE).await.unwrap() }
    };
    assert_eq!(state("running").await, State::InProgress);
    assert!(
        matches!(state("done-99").await, State::Done(_)),
        "the newest is kept"
    );
    assert_eq!(state("done-0").await, State::Started, "the oldest is not");

    let full = Memory::new(1000);
    full.begin("a", "f", "t", MINUTE).await.unwrap();
    assert!(full.begin("b", "f", "t", MINUTE).await.is_err());
    advance(MINUTE).await;
    assert!(full.begin("b", "f", "t", MINUTE).await.is_ok());
}

/// Fails to begin or to finish.
struct Broken {
    begin: bool,
    inner: Memory,
    finish_failures: Mutex<usize>,
}

#[async_trait]
impl Store for Broken {
    async fn begin(
        &self,
        key: &str,
        fingerprint: &str,
        token: &str,
        hold: Duration,
    ) -> Result<State, StoreError> {
        if self.begin {
            return Err(StoreError("connection to 10.0.0.7 refused".into()));
        }
        self.inner.begin(key, fingerprint, token, hold).await
    }

    async fn finish(
        &self,
        key: &str,
        token: &str,
        answer: Kept,
        keep: Duration,
    ) -> Result<(), StoreError> {
        {
            let mut failures = self.finish_failures.lock().unwrap();
            if *failures > 0 {
                *failures -= 1;
                return Err(StoreError("connection lost".into()));
            }
        }
        self.inner.finish(key, token, answer, keep).await
    }

    async fn release(&self, key: &str, token: &str) -> Result<(), StoreError> {
        self.inner.release(key, token).await
    }
}

fn broken(begin: bool, finish_failures: usize) -> Broken {
    Broken {
        begin,
        inner: Memory::default(),
        finish_failures: Mutex::new(finish_failures),
    }
}

/// The status and the body for a request with a key. The handler counts its calls.
async fn pay(store: &Arc<dyn Store>, calls: &Arc<AtomicUsize>) -> (u16, String) {
    let calls = Arc::clone(calls);
    let handler = Next::new(move |_| {
        let call = calls.fetch_add(1, Ordering::SeqCst) + 1;
        async move { format!("call {call}").into_response() }
    });
    let request = http::Request::post("/pay").header("idempotency-key", "k");
    let request: Request = request.body(Default::default()).unwrap();
    let (config, per) = (IdempotencyConfig::default(), Per::client());
    let answer = run(&config, &per, store, request, handler, &Clients::default()).await;
    let answer = answer.into_response();
    let status = answer.status().as_u16();
    let body = answer.into_body().collect().await.unwrap().to_bytes();
    (status, String::from_utf8(body.to_vec()).unwrap())
}

#[tokio::test]
async fn without_a_store_nothing_is_done_twice() {
    let calls = Arc::new(AtomicUsize::new(0));
    let store: Arc<dyn Store> = Arc::new(broken(true, 0));
    let (status, body) = pay(&store, &calls).await;
    assert_eq!((status, calls.load(Ordering::SeqCst)), (503, 0));
    assert!(!body.contains("10.0.0.7"));

    // One failure to save is made up for. After two, the client still gets its answer and the
    // key stays taken.
    let store: Arc<dyn Store> = Arc::new(broken(false, 1));
    pay(&store, &calls).await;
    assert_eq!(pay(&store, &calls).await, (200, "call 1".into()));
    let store: Arc<dyn Store> = Arc::new(broken(false, 2));
    assert_eq!(pay(&store, &calls).await, (200, "call 2".into()));
    assert_eq!(pay(&store, &calls).await.0, 409);
}

/// Takes the key at once and says so a second later, like a Redis that is busy.
struct Busy {
    inner: Memory,
    /// The first answer comes too late.
    too_late: AtomicBool,
}

#[async_trait]
impl Store for Busy {
    async fn begin(
        &self,
        key: &str,
        fingerprint: &str,
        token: &str,
        hold: Duration,
    ) -> Result<State, StoreError> {
        let state = self.inner.begin(key, fingerprint, token, hold).await;
        sleep(Duration::from_secs(1)).await;
        match self.too_late.swap(false, Ordering::SeqCst) {
            true => Err(StoreError("did not answer in time".into())),
            false => state,
        }
    }

    async fn finish(
        &self,
        key: &str,
        token: &str,
        answer: Kept,
        keep: Duration,
    ) -> Result<(), StoreError> {
        self.inner.finish(key, token, answer, keep).await
    }

    async fn release(&self, key: &str, token: &str) -> Result<(), StoreError> {
        self.inner.release(key, token).await
    }
}

#[tokio::test(start_paused = true)]
async fn a_key_that_a_busy_store_gives_late_does_not_stay_taken() {
    let busy = |too_late| -> Arc<dyn Store> {
        Arc::new(Busy {
            inner: Memory::default(),
            too_late: AtomicBool::new(too_late),
        })
    };
    let calls = Arc::new(AtomicUsize::new(0));
    let store = busy(true);
    assert_eq!(pay(&store, &calls).await.0, 503);
    assert_eq!(pay(&store, &calls).await, (200, "call 1".into()));

    // The client leaves while the store is asked. The request is handled all the same.
    let store = busy(false);
    let left = timeout(Duration::from_millis(500), pay(&store, &calls)).await;
    assert!(left.is_err());
    sleep(Duration::from_secs(5)).await;
    assert_eq!(pay(&store, &calls).await, (200, "call 2".into()));
    assert_eq!(calls.load(Ordering::SeqCst), 2);
}

#[test]
fn the_layer_works_without_redis_but_says_that_production_needs_it() {
    let layer = idempotency(IdempotencyConfig::default(), Per::client());
    assert!(layer.needs().list.is_empty());
    let [stand_in] = &layer.needs().stand_ins[..] else {
        panic!("{:?}", layer.needs());
    };
    assert_eq!(stand_in.need.section, Some("redis"));
    assert!(stand_in.instead.contains("in this process"));
}

/// Here and not in `tests/`, because only a store itself can act for a copy of the app that lost
/// its key.
#[cfg(feature = "redis")]
#[tokio::test]
async fn the_store_in_redis_keeps_the_contract() {
    use super::redis::OnRedis;
    use crate::clients::providers::redis::Redis;
    use crate::config::{Config, RedisConfig};

    let url = std::env::var("DAYZERO_TEST_REDIS_URL");
    let url = url.unwrap_or_else(|_| "redis://127.0.0.1:56379".into());
    let redis = match Redis::connect(&RedisConfig {
        url,
        ..Default::default()
    })
    .await
    {
        Ok(redis) => redis,
        Err(error) => {
            let required = std::env::var_os("DAYZERO_TEST_REQUIRE_SERVICES").is_some();
            assert!(!required, "{error}");
            return eprintln!("SKIPPED: {error}");
        }
    };
    let mut config = Config::default();
    config.server.key_prefix = format!("test-{}", uuid::Uuid::new_v4().simple());
    let mut clients = Clients::default();
    clients.insert(redis);
    clients.insert(config);
    contract(&OnRedis::new(&clients).unwrap().unwrap()).await;
}
