//! The batching inserter: when it sends, what it does under pressure, and that no accepted
//! row disappears without being stored or handed back.
#![cfg(feature = "clickhouse")]

#[path = "support/clients/mod.rs"]
mod common;
#[path = "support/clickhouse/mod.rs"]
mod support;

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use clickhouse::Row;
use common::{Proxy, black_hole};
use dayzero::clickhouse::{ClickHouse, ClickHouseError, FailedBatch, Inserter, InserterConfig};
use dayzero::config::ClickHouseConfig;
use dayzero::runtime::{Shutdown, ShutdownTimings};
use serde::Serialize;
use support::{available, config, connect, count, refused, with_table};
use tokio::time::{sleep, timeout};

#[derive(Debug, Clone, PartialEq, Row, Serialize)]
struct Event {
    id: u64,
    text: String,
}

const COLUMNS: &str = "id UInt64, text String";
const ENGINE: &str = "MergeTree ORDER BY id";

fn event(id: u64) -> Event {
    let text = "x".into();
    Event { id, text }
}

/// Never reached unless a test lowers one of them.
fn patient() -> InserterConfig {
    InserterConfig {
        max_rows: 1_000_000,
        max_bytes: 1 << 30,
        max_delay_ms: 60_000,
        ..Default::default()
    }
}

fn shutdown(cleanup: Duration) -> Shutdown {
    Shutdown::new(ShutdownTimings {
        cleanup_timeout: cleanup,
        ..Default::default()
    })
}

/// Collects failed batches.
#[derive(Clone, Default)]
struct Failures(Arc<Mutex<Vec<FailedBatch<Event>>>>);

impl Failures {
    fn start(
        &self,
        client: &ClickHouse,
        table: &str,
        config: &InserterConfig,
        shutdown: &Shutdown,
    ) -> Inserter<Event> {
        let failures = self.clone();
        let collect = move |batch| {
            failures.0.lock().unwrap().push(batch);
            std::future::ready(())
        };
        client.inserter(table, config, shutdown, collect).unwrap()
    }

    fn ids(&self) -> Vec<u64> {
        let batches = self.0.lock().unwrap();
        let rows = batches.iter().flat_map(|batch| &batch.rows);
        rows.map(|row| row.id).collect()
    }
}

fn client_for(address: &str) -> ClickHouse {
    let config = ClickHouseConfig {
        urls: vec![format!("http://{address}")],
        ..config()
    };
    ClickHouse::from_client(support::sdk(), &config).unwrap()
}

async fn eventually(table: &str, rows: u64) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while count(table).await != rows {
        assert!(Instant::now() < deadline, "{} rows", count(table).await);
        sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test]
async fn each_limit_sends_a_batch_on_its_own() {
    if !available().await {
        return;
    }
    let client = connect().await;
    let rows = InserterConfig {
        max_rows: 10,
        ..patient()
    };
    // Each row is 19 bytes as JSON, so this is ten rows as well.
    let bytes = InserterConfig {
        max_bytes: 190,
        ..patient()
    };
    for config in [rows, bytes] {
        let client = client.clone();
        with_table(COLUMNS, ENGINE, |table| async move {
            let failures = Failures::default();
            let shutdown = shutdown(Duration::from_secs(5));
            let inserter = failures.start(&client, &table, &config, &shutdown);
            for id in 0..9 {
                inserter.write(event(id)).await.unwrap();
            }
            sleep(Duration::from_millis(300)).await;
            assert_eq!(count(&table).await, 0, "{config:?}");
            inserter.write(event(9)).await.unwrap();
            eventually(&table, 10).await;
            assert!(failures.ids().is_empty());
        })
        .await;
    }
    with_table(COLUMNS, ENGINE, |table| async move {
        let config = InserterConfig {
            max_delay_ms: 500,
            ..patient()
        };
        let shutdown = shutdown(Duration::from_secs(5));
        let inserter = Failures::default().start(&client, &table, &config, &shutdown);
        // The delay counts from the first row, so a steady trickle cannot put it off.
        let start = Instant::now();
        let mut written = 0;
        while count(&table).await == 0 {
            inserter.write(event(written)).await.unwrap();
            written += 1;
            assert!(start.elapsed() < Duration::from_secs(5));
            sleep(Duration::from_millis(20)).await;
        }
        assert!(start.elapsed() >= Duration::from_millis(500));
    })
    .await;
}

#[tokio::test]
async fn many_writers_lose_and_repeat_nothing() {
    if !available().await {
        return;
    }
    let client = connect().await;
    with_table(COLUMNS, ENGINE, |table| async move {
        let config = InserterConfig {
            max_rows: 700,
            max_bytes: 5000,
            ..patient()
        };
        let shutdown = shutdown(Duration::from_secs(5));
        let inserter = Failures::default().start(&client, &table, &config, &shutdown);
        let writers = (0..10).map(|writer| {
            let inserter = inserter.clone();
            tokio::spawn(async move {
                for id in 0..500 {
                    inserter.write(event(writer * 1000 + id)).await.unwrap();
                }
            })
        });
        for writer in writers.collect::<Vec<_>>() {
            writer.await.unwrap();
        }
        inserter.close().await;
        let sql = format!("SELECT count(), uniqExact(id) FROM {table}");
        let counts: Vec<(u64, u64)> = client.fetch_all(|client| client.query(&sql)).await.unwrap();
        assert_eq!(counts, [(5000, 5000)]);
    })
    .await;
}

#[tokio::test]
async fn a_failed_batch_is_handed_back_and_can_be_sent_again() {
    if !available().await {
        return;
    }
    let proxy = Proxy::to(common::host_port(&support::url())).await;
    let client = client_for(&proxy.address);
    let engine = "MergeTree ORDER BY id SETTINGS non_replicated_deduplication_window = 100";
    with_table(COLUMNS, engine, |table| async move {
        let failures = Failures::default();
        let config = InserterConfig {
            max_rows: 3,
            ..patient()
        };
        let shutdown = shutdown(Duration::from_secs(5));
        let inserter = failures.start(&client, &table, &config, &shutdown);
        for id in 0..3 {
            inserter.write(event(id)).await.unwrap();
        }
        eventually(&table, 3).await;
        proxy.cut();
        for id in 3..6 {
            inserter.write(event(id)).await.unwrap();
        }
        inserter.close().await;
        assert_eq!(failures.ids(), [3, 4, 5]);
        assert_eq!(count(&table).await, 3);

        let batch = failures.0.lock().unwrap().remove(0);
        assert!(batch.error.is_temporary(), "{}", batch.error);
        // Even if it is sent twice.
        for _ in 0..2 {
            let good = connect().await;
            let sent = good.insert_with_token(&table, &batch.rows, &batch.token);
            sent.await.unwrap();
        }
        assert_eq!(count(&table).await, 6);
    })
    .await;
}

#[tokio::test]
async fn a_lost_answer_is_reported_and_the_token_prevents_a_duplicate() {
    if !available().await {
        return;
    }
    let proxy = Proxy::to(common::host_port(&support::url())).await;
    let client = client_for(&proxy.address);
    let engine = "MergeTree ORDER BY id SETTINGS non_replicated_deduplication_window = 100";
    // Slow enough to cut the connection while the server is storing the rows.
    let columns = "id UInt64, text String, slow UInt8 MATERIALIZED sleepEachRow(1)";
    with_table(columns, engine, |table| async move {
        let failures = Failures::default();
        let config = InserterConfig {
            max_rows: 2,
            ..patient()
        };
        let shutdown = shutdown(Duration::from_secs(5));
        let inserter = failures.start(&client, &table, &config, &shutdown);
        inserter.write(event(1)).await.unwrap();
        inserter.write(event(2)).await.unwrap();
        sleep(Duration::from_millis(700)).await;
        proxy.cut();
        eventually(&table, 2).await;
        inserter.close().await;
        assert_eq!(failures.ids(), [1, 2], "stored, but nobody could know");
        let batch = failures.0.lock().unwrap().remove(0);
        let good = connect().await;
        good.insert_with_token(&table, &batch.rows, &batch.token)
            .await
            .unwrap();
        assert_eq!(count(&table).await, 2);
    })
    .await;
}

#[tokio::test]
async fn writers_wait_while_the_server_does_not_keep_up() {
    let client = client_for(&black_hole().await);
    let failures = Failures::default();
    let config = InserterConfig {
        max_bytes: 200,
        close_timeout_secs: 1,
        ..patient()
    };
    let shutdown = shutdown(Duration::from_secs(5));
    let inserter = failures.start(&client, "events", &config, &shutdown);
    let mut accepted = 0;
    while let Ok(result) =
        timeout(Duration::from_millis(300), inserter.write(event(accepted))).await
    {
        result.unwrap();
        accepted += 1;
        assert!(accepted < 100, "no limit");
    }
    // Twice `max_bytes`, at 19 or 20 bytes for each row.
    assert_eq!(accepted, 20);

    // Closing refuses the waiting writer and hands back every accepted row.
    let waiting = tokio::spawn({
        let inserter = inserter.clone();
        async move { inserter.write(event(999)).await }
    });
    sleep(Duration::from_millis(50)).await;
    let start = Instant::now();
    inserter.close().await;
    assert!(
        start.elapsed() < Duration::from_secs(2),
        "{:?}",
        start.elapsed()
    );
    assert_eq!(waiting.await.unwrap(), Err(ClickHouseError::Closed));
    assert_eq!(failures.ids(), (0..accepted).collect::<Vec<_>>());
    let late = inserter.write(event(1000)).await;
    assert_eq!(late, Err(ClickHouseError::Closed));
}

#[tokio::test]
async fn shutdown_stores_what_is_left() {
    if !available().await {
        return;
    }
    let client = connect().await;
    with_table(COLUMNS, ENGINE, |table| async move {
        let failures = Failures::default();
        let shutdown = shutdown(Duration::from_secs(5));
        let config = InserterConfig {
            max_rows: 20,
            ..patient()
        };
        let inserter = failures.start(&client, &table, &config, &shutdown);
        for id in 0..50 {
            inserter.write(event(id)).await.unwrap();
        }
        shutdown.run_cleanup().await;
        assert_eq!(count(&table).await, 50);
        assert!(failures.ids().is_empty());
        assert!(inserter.write(event(50)).await.is_err());
    })
    .await;
}

/// The handler must get its chance before the cleanup hooks are cut off.
#[tokio::test]
async fn shutdown_with_a_dead_server_hands_every_row_back_in_time() {
    let client = client_for(&black_hole().await);
    let shutdown = shutdown(Duration::from_secs(2));
    let saved = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&saved);
    let config = InserterConfig {
        max_rows: 20,
        ..patient()
    };
    let inserter = client
        .inserter(
            "events",
            &config,
            &shutdown,
            move |batch: FailedBatch<Event>| {
                let sink = Arc::clone(&sink);
                async move {
                    assert_eq!(batch.error, ClickHouseError::Closed);
                    // Such as writing them to a file.
                    sleep(Duration::from_millis(50)).await;
                    sink.lock().unwrap().extend(batch.rows);
                }
            },
        )
        .unwrap();
    for id in 0..30 {
        inserter.write(event(id)).await.unwrap();
    }
    let start = Instant::now();
    shutdown.run_cleanup().await;
    assert!(
        start.elapsed() < Duration::from_millis(1950),
        "{:?}",
        start.elapsed()
    );
    let saved: Vec<u64> = saved.lock().unwrap().iter().map(|row| row.id).collect();
    assert_eq!(saved, (0..30).collect::<Vec<_>>());
}

/// Cleanup hooks run one after the other and share one time limit.
#[tokio::test]
async fn a_dead_server_leaves_time_to_hand_back_the_rows_of_every_inserter() {
    let hands_back = async |inserters: usize, before: Duration| {
        let client = client_for(&black_hole().await);
        let (failures, shutdown) = (Failures::default(), shutdown(Duration::from_secs(2)));
        let mut all = Vec::new();
        for id in 0..inserters as u64 {
            let inserter = failures.start(&client, "events", &patient(), &shutdown);
            inserter.write(event(id)).await.unwrap();
            all.push(inserter);
        }
        shutdown.on_cleanup("App::on_stop", move || sleep(before));
        shutdown.run_cleanup().await;
        let mut ids = failures.ids();
        ids.sort_unstable();
        assert_eq!(ids, (0..inserters as u64).collect::<Vec<_>>(), "{before:?}");
    };
    tokio::join!(
        hands_back(3, Duration::ZERO),
        hands_back(10, Duration::ZERO),
        hands_back(1, Duration::from_millis(1200)),
        hands_back(10, Duration::from_millis(1200)),
    );
}

/// The time limit belongs to one stop, not to the client.
#[tokio::test]
async fn a_client_can_be_used_again_after_a_shutdown() {
    if !available().await {
        return;
    }
    let client = connect().await;
    with_table(COLUMNS, ENGINE, |table| async move {
        for id in 0..2 {
            let (failures, shutdown) = (Failures::default(), shutdown(Duration::from_secs(1)));
            let inserter = failures.start(&client, &table, &patient(), &shutdown);
            inserter.write(event(id)).await.unwrap();
            shutdown.run_cleanup().await;
            assert_eq!(count(&table).await, id + 1);
            sleep(Duration::from_secs(1)).await;
        }
    })
    .await;
}

#[tokio::test]
async fn dropping_every_clone_still_stores_the_rest() {
    if !available().await {
        return;
    }
    let client = connect().await;
    with_table(COLUMNS, ENGINE, |table| async move {
        let shutdown = shutdown(Duration::from_secs(5));
        let inserter = Failures::default().start(&client, &table, &patient(), &shutdown);
        inserter.write(event(1)).await.unwrap();
        drop(inserter);
        eventually(&table, 1).await;
    })
    .await;
}

#[tokio::test]
async fn a_panicking_handler_does_not_stop_the_inserter() {
    let client = client_for(&refused().await);
    let seen = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&seen);
    let config = InserterConfig {
        max_rows: 1,
        ..patient()
    };
    let shutdown = shutdown(Duration::from_secs(5));
    let handler = move |batch: FailedBatch<Event>| {
        sink.lock().unwrap().push(batch.rows[0].id);
        assert!(batch.rows[0].id != 0, "the first one panics");
        std::future::ready(())
    };
    let inserter = client
        .inserter("events", &config, &shutdown, handler)
        .unwrap();
    for id in 0..3 {
        inserter.write(event(id)).await.unwrap();
    }
    timeout(Duration::from_secs(5), inserter.close())
        .await
        .unwrap();
    assert_eq!(*seen.lock().unwrap(), [0, 1, 2]);
}

#[tokio::test]
async fn unusable_settings_and_rows_are_refused_at_the_start() {
    let client = client_for("127.0.0.1:1");
    let shutdown = shutdown(Duration::from_secs(5));
    let start = |table: &str, config: &InserterConfig| {
        let handler = |_: FailedBatch<Event>| std::future::ready(());
        let inserter = client.inserter(table, config, &shutdown, handler);
        inserter.err().map(|error| error.to_string())
    };
    assert_eq!(start("events", &patient()), None);
    let zero = InserterConfig {
        max_rows: 0,
        ..patient()
    };
    assert_eq!(
        start("events", &zero).unwrap(),
        "invalid clickhouse settings: max_rows must be from 1 to 1000000"
    );
    let huge = InserterConfig {
        max_delay_ms: u64::MAX,
        ..patient()
    };
    assert!(start("events", &huge).unwrap().contains("max_delay_ms"));
    assert!(start("", &patient()).is_some());

    let handler = |_: FailedBatch<u32>| std::future::ready(());
    let nameless = client.inserter("events", &patient(), &shutdown, handler);
    assert!(matches!(
        nameless.err(),
        Some(ClickHouseError::InvalidQuery(_))
    ));
}
