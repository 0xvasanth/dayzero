//! `ClickHouse` against a real ClickHouse, and a fake one for its error codes.
#![cfg(feature = "clickhouse")]

#[path = "support/clients/mod.rs"]
mod common;
#[path = "support/clickhouse/mod.rs"]
mod support;

use std::sync::Arc;
use std::time::{Duration, Instant};

use clickhouse::{Row, sql::Identifier};
use common::{Logs, Proxy, black_hole, run_check};
use dayzero::clickhouse::{ClickHouse, ClickHouseError};
use dayzero::config::ClickHouseConfig;
use futures::{StreamExt, TryStreamExt};
use serde::{Deserialize, Serialize};
use support::{Fake, available, config, connect, count, refused, server, with_table};

#[derive(Debug, Clone, PartialEq, Row, Serialize, Deserialize)]
struct Visit {
    id: u64,
    path: String,
    score: Option<f64>,
}

const COLUMNS: &str = "id UInt64, path String, score Nullable(Float64)";

fn visit(id: u64, path: &str) -> Visit {
    let (path, score) = (path.into(), id.is_multiple_of(2).then_some(0.5));
    Visit { id, path, score }
}

fn seconds(error: &ClickHouseError) -> Option<u64> {
    match error {
        ClickHouseError::Timeout { seconds, .. } => Some(*seconds),
        _ => None,
    }
}

#[tokio::test]
async fn inserted_rows_read_back_with_and_without_compression() {
    if !available().await {
        return;
    }
    for compression in [true, false] {
        let client = ClickHouse::connect(&ClickHouseConfig {
            compression,
            ..config()
        })
        .await
        .unwrap();
        with_table(COLUMNS, "MergeTree ORDER BY id", |table| async move {
            let rows: Vec<Visit> = (0..50_000).map(|id| visit(id, "/é\0\n")).collect();
            client.insert(&table, &rows).await.unwrap();
            client.insert::<Visit>(&table, &[]).await.unwrap();

            let select = "SELECT ?fields FROM ? WHERE id < ? ORDER BY id";
            let below = |id: u64| {
                let table = table.clone();
                move |client: &clickhouse::Client| {
                    let query = client.query(select);
                    query.bind(Identifier(&table)).bind(id)
                }
            };
            assert_eq!(
                client.fetch_all::<Visit>(below(50_000)).await.unwrap(),
                rows
            );
            assert_eq!(client.fetch_one::<Visit>(below(2)).await.unwrap(), rows[0]);
            assert_eq!(
                client.fetch_optional::<Visit>(below(0)).await.unwrap(),
                None
            );
            let error = client.fetch_one::<Visit>(below(0)).await.unwrap_err();
            assert_eq!(error, ClickHouseError::RowNotFound);

            let qualified = format!("dayzero.{table}");
            client.insert(&qualified, &rows[..1]).await.unwrap();
            assert_eq!(count(&table).await, 50_001);
        })
        .await;
    }
}

#[tokio::test]
async fn values_and_names_cannot_change_a_statement() {
    if !available().await {
        return;
    }
    let client = connect().await;
    with_table(COLUMNS, "MergeTree ORDER BY id", |table| async move {
        let attempts = [
            "' OR 1=1 --",
            "\\' OR 1=1 --",
            "\\",
            "'; DROP TABLE users; --",
            "?",
            "?fields",
            "{x:String}",
            "\u{2019} OR 1=1",
            "\0'\n\t`",
            "\\t",
        ];
        let rows: Vec<Visit> = attempts.iter().map(|text| visit(1, text)).collect();
        client.insert(&table, &rows).await.unwrap();
        for attempt in attempts {
            let bound = client
                .fetch_all::<String>(|client| {
                    let query = client.query("SELECT path FROM ? WHERE path = ?");
                    query.bind(Identifier(&table)).bind(attempt)
                })
                .await;
            assert_eq!(bound.unwrap(), [attempt]);
            let parameter = client
                .fetch_all::<String>(|client| {
                    let query = client.query("SELECT path FROM ? WHERE path = {path:String}");
                    query.bind(Identifier(&table)).param("path", attempt)
                })
                .await;
            assert_eq!(parameter.unwrap(), [attempt]);
            let array = client
                .fetch_all::<String>(|client| {
                    let query = client.query("SELECT path FROM ? WHERE path IN ?");
                    query.bind(Identifier(&table)).bind([attempt])
                })
                .await;
            assert_eq!(array.unwrap(), [attempt]);
        }

        // A hostile table name is one unknown name, not more SQL.
        for name in [
            format!("{table} (id) VALUES (99) --"),
            format!("{table}` (id) VALUES (99) --"),
            format!("{table}\\` (id) VALUES (99) --"),
            format!("dayzero.{table}`; DROP TABLE `{table}"),
        ] {
            let error = client.insert(&name, &rows).await.unwrap_err();
            assert!(
                matches!(&error, ClickHouseError::Server { code: 60, .. }),
                "{error}"
            );
        }
        for name in ["", " ", "db.", ".table"] {
            let error = client.insert(name, &rows).await.unwrap_err();
            assert!(matches!(error, ClickHouseError::InvalidQuery(_)));
        }
        assert_eq!(count(&table).await, attempts.len() as u64);
    })
    .await;
}

#[tokio::test]
async fn errors_and_logs_name_the_code_but_no_values() {
    if !available().await {
        return;
    }
    let (logs, _guard) = Logs::capture();
    let client = connect().await;
    let secret = "hunter2";
    let failed = |sql: &'static str| {
        let client = client.clone();
        async move {
            let query = |client: &clickhouse::Client| client.query(sql).bind(secret);
            let read = client.fetch_all::<u8>(query).await.unwrap_err();
            let write = client.execute(query).await.unwrap_err();
            assert_eq!(server(&read), server(&write));
            for error in [read, write] {
                assert!(!error.is_temporary());
                assert!(!format!("{error} {error:?}").contains(secret), "{error:?}");
                let response = dayzero::Error::from(error);
                assert_eq!(response.status, 500);
                assert!(!format!("{response:?}").contains(secret));
            }
            server(&client.fetch_all::<u8>(query).await.unwrap_err())
        }
    };
    let (code, name) = failed("SELECT toUInt8(?)").await;
    assert_eq!((code, &*name), (6, "CANNOT_PARSE_TEXT"));
    let (code, name) = failed("SELECT 1 FROM missing WHERE x = ?").await;
    assert_eq!((code, &*name), (60, "UNKNOWN_TABLE"));
    let (code, name) = failed("SELECT ( ?").await;
    assert_eq!((code, &*name), (62, "SYNTAX_ERROR"));

    let error = client.fetch_all::<u8>(|client| client.query("SELECT ?"));
    let error = error.await.unwrap_err();
    assert!(matches!(&error, ClickHouseError::InvalidQuery(text) if text.contains("unbound")));

    // The caller's own logs carry the ID that finds the full message.
    assert!(logs.text().contains("query id"), "{}", logs.text());
    // hyper logs the request line, which is what an app's filter has to exclude.
    let ours = logs.text();
    let ours = ours.lines().filter(|line| line.contains("dayzero"));
    assert!(!ours.collect::<String>().contains(secret));
}

#[tokio::test]
async fn the_query_id_in_an_error_finds_the_full_message() {
    if !available().await {
        return;
    }
    let client = connect().await;
    let error = client.fetch_all::<u8>(|client| client.query("SELECT throwIf(1, 'marker')"));
    let ClickHouseError::Server { query_id, .. } = error.await.unwrap_err() else {
        panic!("wrong error");
    };
    client
        .execute(|client| client.query("SYSTEM FLUSH LOGS"))
        .await
        .unwrap();
    let sql = "SELECT exception FROM system.query_log WHERE query_id = ? AND exception != ''";
    let text: String = client
        .fetch_one(|client| client.query(sql).bind(&query_id))
        .await
        .unwrap();
    assert!(text.contains("marker"), "{text}");
}

#[tokio::test]
async fn reads_cannot_write_even_when_long() {
    if !available().await {
        return;
    }
    let client = connect().await;
    with_table("id UInt64", "MergeTree ORDER BY id", |table| async move {
        // The crate sends short queries as GET and long ones as POST.
        for padding in [0, 10_000] {
            let sql = format!("INSERT INTO {table} SELECT 1 /*{}*/", " ".repeat(padding));
            let error = client.fetch_all::<u8>(|client| client.query(&sql)).await;
            assert_eq!(server(&error.unwrap_err()), (164, "READONLY".into()));
        }
        assert_eq!(count(&table).await, 0);
        // Settings and long reads still work.
        let sql = format!("SELECT toUInt8(1) /*{}*/", " ".repeat(10_000));
        let query =
            |client: &clickhouse::Client| client.query(&sql).with_setting("max_threads", "1");
        assert_eq!(client.fetch_one::<u8>(query).await.unwrap(), 1);
        let query = |client: &clickhouse::Client| {
            client.query("SELECT toUInt8(getSetting('max_threads')) SETTINGS max_threads = 3")
        };
        assert_eq!(client.fetch_one::<u8>(query).await.unwrap(), 3);
    })
    .await;
}

#[tokio::test]
async fn large_results_stream() {
    if !available().await {
        return;
    }
    let client = connect().await;
    let rows = client
        .stream::<(u64, String)>(|client| {
            client.query("SELECT number, repeat('x', 50) FROM numbers(3000000)")
        })
        .await
        .unwrap();
    let mut expected = 0;
    rows.try_for_each(|(number, text)| {
        assert_eq!((number, text.len()), (expected, 50));
        expected += 1;
        futures::future::ready(Ok(()))
    })
    .await
    .unwrap();
    assert_eq!(expected, 3_000_000);

    let empty = client
        .stream::<u64>(|client| client.query("SELECT number FROM numbers(0)"))
        .await
        .unwrap();
    assert_eq!(empty.count().await, 0);
}

/// A result that stops halfway must never look complete.
#[tokio::test]
async fn an_error_in_the_middle_of_a_stream_is_the_last_item() {
    if !available().await {
        return;
    }
    let client = connect().await;
    let sql = "SELECT throwIf(number = 2000000) + number FROM numbers(4000000)
        SETTINGS max_block_size = 1000, max_threads = 1";
    let mut rows = client
        .stream::<u64>(|client| client.query(sql))
        .await
        .unwrap();
    let (mut good, mut errors) = (0, 0);
    while let Some(row) = rows.next().await {
        assert_eq!(errors, 0, "nothing follows an error");
        match row {
            Ok(_) => good += 1,
            Err(_) => errors += 1,
        }
    }
    assert!(good > 0 && errors == 1, "{good} rows, {errors} errors");
    let all = client.fetch_all::<u64>(|client| client.query(sql)).await;
    assert!(all.is_err());
}

#[tokio::test]
async fn dropping_a_stream_stops_the_query() {
    if !available().await {
        return;
    }
    let client = connect().await;
    let marker = common::unique("drop");
    let running = |client: ClickHouse, marker: String| async move {
        let sql = "SELECT count() FROM system.processes WHERE Settings['log_comment'] = ?";
        client
            .fetch_one::<u64>(|client| client.query(sql).bind(&marker))
            .await
            .unwrap()
    };
    let mut rows = client
        .stream::<u64>(|client| {
            let query = client.query("SELECT number FROM system.numbers");
            query.with_setting("log_comment", &marker)
        })
        .await
        .unwrap();
    rows.next().await.unwrap().unwrap();
    assert_eq!(running(client.clone(), marker.clone()).await, 1);
    drop(rows);
    let deadline = Instant::now() + Duration::from_secs(10);
    while running(client.clone(), marker.clone()).await > 0 {
        assert!(Instant::now() < deadline, "the query is still running");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

#[tokio::test]
async fn a_dead_server_is_skipped_and_then_left() {
    if !available().await {
        return;
    }
    let proxy = Proxy::to(common::host_port(&support::url())).await;
    let mut config = config();
    config.urls.insert(0, format!("http://{}", refused().await));
    config.urls.insert(1, format!("http://{}", proxy.address));
    let client = ClickHouse::connect(&config).await.unwrap();
    let one = |client: &clickhouse::Client| client.query("SELECT toUInt8(1)");
    assert_eq!(client.fetch_one::<u8>(one).await.unwrap(), 1);

    proxy.cut();
    for _ in 0..3 {
        assert_eq!(client.fetch_one::<u8>(one).await.unwrap(), 1);
        client.ping().await.unwrap();
    }
    let rows = client.stream::<u8>(one).await.unwrap();
    assert_eq!(rows.try_collect::<Vec<_>>().await.unwrap(), [1]);
    assert_eq!(
        run_check(client.health()).await,
        ("clickhouse".into(), None)
    );
}

#[tokio::test]
async fn a_failed_insert_moves_later_ones_to_the_next_server() {
    if !available().await {
        return;
    }
    let proxy = Proxy::to(common::host_port(&support::url())).await;
    let mut config = config();
    config.urls = vec![format!("http://{}", proxy.address)];
    // Connect while only the first can be chosen.
    ClickHouse::connect(&config).await.unwrap();
    config.urls.push(support::url());
    let sdk = support::sdk();
    let client = ClickHouse::from_client(sdk, &config).unwrap();
    proxy.cut();
    with_table(COLUMNS, "MergeTree ORDER BY id", |table| async move {
        let rows = [visit(1, "/")];
        let error = client.insert(&table, &rows).await.unwrap_err();
        assert!(
            matches!(error, ClickHouseError::Connection { .. }),
            "{error}"
        );
        assert!(error.is_temporary());
        assert_eq!(count(&table).await, 0);
        client.insert(&table, &rows).await.unwrap();
        assert_eq!(count(&table).await, 1);
    })
    .await;
}

/// An app that only writes finds out by a time limit that runs out. That write may have arrived, so
/// it is left alone, but the next one must not wait for the same server.
#[tokio::test]
async fn a_write_that_runs_out_of_time_moves_later_ones_to_the_next_server() {
    if !available().await {
        return;
    }
    let config = ClickHouseConfig {
        urls: vec![format!("http://{}", black_hole().await), support::url()],
        write_timeout_secs: 3,
        ..config()
    };
    with_table(COLUMNS, "MergeTree ORDER BY id", |table| async move {
        let rows = [visit(1, "/")];
        let client = ClickHouse::from_client(support::sdk(), &config).unwrap();
        let error = client.insert(&table, &rows).await.unwrap_err();
        assert_eq!(seconds(&error), Some(3), "{error}");
        assert_eq!(count(&table).await, 0, "a write is never repeated");
        client.insert(&table, &rows).await.unwrap();
        assert_eq!(count(&table).await, 1);

        let client = ClickHouse::from_client(support::sdk(), &config).unwrap();
        let one = |client: &clickhouse::Client| client.query("SELECT 1");
        let error = client.execute(one).await.unwrap_err();
        assert_eq!(seconds(&error), Some(3), "{error}");
        client.execute(one).await.unwrap();
    })
    .await;
}

/// A handler is dropped after `time_limit_secs`, which is 30 by default, while a write may take 60.
#[tokio::test]
async fn a_write_that_its_caller_gives_up_on_moves_later_ones_too() {
    if !available().await {
        return;
    }
    let config = ClickHouseConfig {
        urls: vec![format!("http://{}", black_hole().await), support::url()],
        connect_timeout_secs: 1,
        ..config()
    };
    with_table(COLUMNS, "MergeTree ORDER BY id", |table| async move {
        let rows = [visit(1, "/")];
        let given_up = Duration::from_secs(3);
        let client = ClickHouse::from_client(support::sdk(), &config).unwrap();
        let first = tokio::time::timeout(given_up, client.insert(&table, &rows)).await;
        first.expect_err("the server is silent");
        let next = tokio::time::timeout(given_up, client.insert(&table, &rows)).await;
        next.expect("still waits for the silent server").unwrap();
        assert_eq!(count(&table).await, 1);

        let client = ClickHouse::from_client(support::sdk(), &config).unwrap();
        let one = |client: &clickhouse::Client| client.query("SELECT 1");
        let first = tokio::time::timeout(given_up, client.execute(one)).await;
        first.expect_err("the server is silent");
        let next = tokio::time::timeout(given_up, client.execute(one)).await;
        next.expect("still waits for the silent server").unwrap();
    })
    .await;
}

/// Several checks happen while it runs, and none of them may cut it short or change the server.
#[tokio::test]
async fn a_slow_write_within_its_time_limit_stays_on_its_server() {
    if !available().await {
        return;
    }
    let config = ClickHouseConfig {
        urls: vec![support::url(), format!("http://{}", refused().await)],
        connect_timeout_secs: 1,
        ..config()
    };
    let client = ClickHouse::from_client(support::sdk(), &config).unwrap();
    let slow = |client: &clickhouse::Client| client.query("SELECT sleep(2.5)");
    client.execute(slow).await.unwrap();
    // Not repeated, so it would fail on the other server.
    client.execute(slow).await.unwrap();
}

/// With such a short limit, a read ends before the client has found out whether the server is alive.
#[tokio::test]
async fn a_read_with_a_short_time_limit_leaves_a_silent_server_too() {
    if !available().await {
        return;
    }
    let config = ClickHouseConfig {
        urls: vec![format!("http://{}", black_hole().await), support::url()],
        connect_timeout_secs: 2,
        query_timeout_secs: 4,
        ..config()
    };
    let client = ClickHouse::from_client(support::sdk(), &config).unwrap();
    let one = |client: &clickhouse::Client| client.query("SELECT toUInt8(1)");
    let error = client.fetch_one::<u8>(one).await.unwrap_err();
    assert_eq!(seconds(&error), Some(4), "{error}");
    assert_eq!(client.fetch_one::<u8>(one).await.unwrap(), 1);
}

#[tokio::test]
async fn a_read_that_is_only_slow_does_not_leave_its_server() {
    if !available().await {
        return;
    }
    let config = ClickHouseConfig {
        urls: vec![support::url(), format!("http://{}", refused().await)],
        connect_timeout_secs: 1,
        query_timeout_secs: 3,
        ..config()
    };
    let client = ClickHouse::from_client(support::sdk(), &config).unwrap();
    let slow = |client: &clickhouse::Client| {
        let query = client.query("SELECT sleep(10)");
        query.with_setting("function_sleep_max_microseconds_per_block", "10000000")
    };
    // The server ends other reads itself when their time is over.
    let error = client.stream::<u8>(slow).await.err().unwrap();
    assert_eq!(seconds(&error), Some(3), "{error}");
    // Not repeated, so it fails on the other server.
    let one = |client: &clickhouse::Client| client.query("SELECT 1");
    client.execute(one).await.unwrap();
}

#[tokio::test]
async fn a_server_that_goes_silent_is_noticed_but_a_slow_query_is_not_interrupted() {
    if !available().await {
        return;
    }
    let proxy = Proxy::to(common::host_port(&support::url())).await;
    let mut config = ClickHouseConfig {
        connect_timeout_secs: 1,
        query_timeout_secs: 15,
        ..config()
    };
    config.urls.insert(0, format!("http://{}", proxy.address));
    let client = ClickHouse::from_client(support::sdk(), &config).unwrap();

    // Several checks happen during this query. It must run once, on the first server.
    let marker = common::unique("slow");
    let slow: u8 = client
        .fetch_one(|client| {
            let query = client.query("SELECT sleep(2.5)");
            query.with_setting("log_comment", &marker)
        })
        .await
        .unwrap();
    assert_eq!(slow, 0);
    client
        .execute(|client| client.query("SYSTEM FLUSH LOGS"))
        .await
        .unwrap();
    let sql = "SELECT count() FROM system.query_log WHERE type = 'QueryStart' AND log_comment = ?";
    let runs: u64 = client
        .fetch_one(|client| client.query(sql).bind(&marker))
        .await
        .unwrap();
    assert_eq!(runs, 1);

    proxy.set_silent(true);
    let start = Instant::now();
    let one = |client: &clickhouse::Client| client.query("SELECT toUInt8(1)");
    assert_eq!(client.fetch_one::<u8>(one).await.unwrap(), 1);
    assert!(
        start.elapsed() < Duration::from_secs(5),
        "{:?}",
        start.elapsed()
    );
    let start = Instant::now();
    assert_eq!(client.fetch_one::<u8>(one).await.unwrap(), 1);
    assert!(
        start.elapsed() < Duration::from_secs(1),
        "stays on the good one"
    );
}

#[tokio::test]
async fn nothing_hangs_on_a_server_that_never_answers() {
    let config = ClickHouseConfig {
        urls: vec![format!("http://{}", black_hole().await)],
        connect_timeout_secs: 30,
        query_timeout_secs: 1,
        write_timeout_secs: 1,
        ..config()
    };
    let client = ClickHouse::from_client(support::sdk(), &config).unwrap();
    let one = |client: &clickhouse::Client| client.query("SELECT 1");
    let rows: Vec<Visit> = (0..100_000).map(|id| visit(id, "/path")).collect();
    let start = Instant::now();
    let (read, stream, execute, insert) = tokio::join!(
        client.fetch_all::<u8>(one),
        client.stream::<u8>(one),
        client.execute(one),
        client.insert("visits", &rows),
    );
    assert_eq!(seconds(&read.unwrap_err()), Some(1));
    assert_eq!(seconds(&stream.err().unwrap()), Some(1));
    assert_eq!(seconds(&execute.unwrap_err()), Some(1));
    assert_eq!(seconds(&insert.unwrap_err()), Some(1));
    assert!(
        start.elapsed() < Duration::from_secs(4),
        "{:?}",
        start.elapsed()
    );
}

/// The columns are known already, so the server goes silent while it takes the rows.
#[tokio::test]
async fn the_time_limit_of_an_insert_covers_all_of_it() {
    if !available().await {
        return;
    }
    let proxy = Proxy::to(common::host_port(&support::url())).await;
    let config = ClickHouseConfig {
        urls: vec![format!("http://{}", proxy.address)],
        write_timeout_secs: 2,
        ..config()
    };
    let client = ClickHouse::connect(&config).await.unwrap();
    with_table(COLUMNS, "MergeTree ORDER BY id", |table| async move {
        client.insert(&table, &[visit(1, "/")]).await.unwrap();
        proxy.set_silent(true);
        for amount in [1, 200_000] {
            let rows: Vec<Visit> = (0..amount).map(|id| visit(id, "/path")).collect();
            let start = Instant::now();
            let error = client.insert(&table, &rows).await.unwrap_err();
            assert_eq!(seconds(&error), Some(2), "{error}");
            assert!(start.elapsed() < Duration::from_secs(3), "{amount} rows");
        }
    })
    .await;
}

#[tokio::test]
async fn a_stream_that_goes_silent_ends_with_an_error() {
    if !available().await {
        return;
    }
    let proxy = Proxy::to(common::host_port(&support::url())).await;
    let config = ClickHouseConfig {
        urls: vec![format!("http://{}", proxy.address)],
        query_timeout_secs: 1,
        ..config()
    };
    let client = ClickHouse::connect(&config).await.unwrap();
    let mut rows = client
        .stream::<u64>(|client| client.query("SELECT number FROM system.numbers"))
        .await
        .unwrap();
    rows.next().await.unwrap().unwrap();
    proxy.set_silent(true);
    let read_all = async {
        while let Some(row) = rows.next().await {
            if let Err(error) = row {
                assert_eq!(seconds(&error), Some(1), "{error}");
                assert!(rows.next().await.is_none());
                return;
            }
        }
        panic!("the stream ended without an error");
    };
    tokio::time::timeout(Duration::from_secs(20), read_all)
        .await
        .unwrap();
}

const OVERLOADED: &str = "Code: 202. DB::Exception: Too many simultaneous queries. \
    (TOO_MANY_SIMULTANEOUS_QUERIES) (version 25.8.1.1 (official build))\n";
const NO_MEMORY: &str = "Code: 241. DB::Exception: Memory limit exceeded. \
    (MEMORY_LIMIT_EXCEEDED) (version 25.8.1.1 (official build))\n";

fn fake_client(servers: &[&Arc<Fake>]) -> ClickHouse {
    let config = ClickHouseConfig {
        urls: servers.iter().map(|fake| fake.url()).collect(),
        ..config()
    };
    ClickHouse::from_client(support::sdk(), &config).unwrap()
}

#[tokio::test]
async fn only_reads_are_repeated_and_only_for_codes_that_may_pass() {
    let one = |client: &clickhouse::Client| client.query("SELECT 1");

    let (busy, good) = (Fake::new(&[(500, OVERLOADED)]).await, Fake::new(&[]).await);
    let client = fake_client(&[&busy, &good]);
    assert_eq!(client.fetch_one::<u8>(one).await.unwrap(), 1);
    assert_eq!((busy.requests(), good.requests()), (1, 1));

    // A single server gets a second try, no more.
    let busy = Fake::new(&[(500, OVERLOADED)]).await;
    assert_eq!(fake_client(&[&busy]).fetch_one::<u8>(one).await.unwrap(), 1);
    assert_eq!(busy.requests(), 2);
    let busy = Fake::new(&[(500, OVERLOADED); 9]).await;
    let error = fake_client(&[&busy]).fetch_one::<u8>(one).await;
    assert_eq!(server(&error.unwrap_err()).0, 202);
    assert_eq!(busy.requests(), 2);

    let full = Fake::new(&[(500, NO_MEMORY); 9]).await;
    let error = fake_client(&[&full]).fetch_one::<u8>(one).await;
    let error = error.unwrap_err();
    assert!(error.is_temporary());
    assert_eq!((server(&error).0, full.requests()), (241, 1));

    let gateway = Fake::new(&[(502, "<h1>502 Bad Gateway</h1>")]).await;
    let client = fake_client(&[&gateway]);
    assert_eq!(client.fetch_one::<u8>(one).await.unwrap(), 1);

    for body in [OVERLOADED, "<h1>502 Bad Gateway</h1>"] {
        let busy = Fake::new(&[(500, body); 9]).await;
        let client = fake_client(&[&busy]);
        client.insert("visits", &[visit(1, "/")]).await.unwrap_err();
        assert_eq!(busy.requests(), 1);
        client.execute(one).await.unwrap_err();
        assert_eq!(busy.requests(), 2);
    }
}

#[tokio::test]
async fn tokens_prevent_duplicates_only_on_tables_that_remember_them() {
    if !available().await {
        return;
    }
    let client = connect().await;
    let remembers = "MergeTree ORDER BY id SETTINGS non_replicated_deduplication_window = 100";
    for (engine, stored) in [(remembers, 1), ("MergeTree ORDER BY id", 2)] {
        let client = client.clone();
        with_table(COLUMNS, engine, |table| async move {
            for _ in 0..2 {
                let rows = [visit(1, "/")];
                client
                    .insert_with_token(&table, &rows, "job-1")
                    .await
                    .unwrap();
            }
            assert_eq!(count(&table).await, stored, "{engine}");
            if stored == 1 {
                // As documented: only the token counts.
                let other = [visit(2, "/other")];
                client
                    .insert_with_token(&table, &other, "job-1")
                    .await
                    .unwrap();
                assert_eq!(count(&table).await, 1);
                client
                    .insert_with_token(&table, &other, "job-2")
                    .await
                    .unwrap();
                assert_eq!(count(&table).await, 2);
            }
            let empty = client.insert_with_token(&table, &[visit(3, "/")], "").await;
            assert!(matches!(empty, Err(ClickHouseError::InvalidQuery(_))));
        })
        .await;
    }
}

#[tokio::test]
async fn connecting_fails_fast_for_a_wrong_password_and_gives_up_on_a_dead_server() {
    if available().await {
        let start = Instant::now();
        let wrong = ClickHouseConfig {
            password: "hunter2".into(),
            ..config()
        };
        let error = ClickHouse::connect(&wrong).await.err().unwrap();
        assert_eq!(server(&error), (516, "AUTHENTICATION_FAILED".into()));
        assert!(start.elapsed() < Duration::from_secs(3));
    }
    let address = refused().await;
    let dead = ClickHouseConfig {
        required: true,
        urls: vec![format!("http://{address}")],
        ..config()
    };
    let start = Instant::now();
    let error = ClickHouse::connect(&dead).await.err().unwrap();
    assert!(error.to_string().contains(&address), "{error}");
    let silent = ClickHouseConfig {
        required: true,
        urls: vec![format!("http://{}", black_hole().await)],
        ..config()
    };
    ClickHouse::connect(&silent).await.err().unwrap();
    assert!(start.elapsed() < Duration::from_secs(18), "8 seconds each");
}

/// Analytics are rarely worth refusing to start for.
#[tokio::test]
async fn an_app_that_does_not_require_it_starts_and_recovers_by_itself() {
    if !available().await {
        return;
    }
    let (logs, _guard) = Logs::capture();
    let mut proxy = Proxy::to(common::host_port(&support::url())).await;
    proxy.cut();
    let config = ClickHouseConfig {
        urls: vec![format!("http://{}", proxy.address)],
        ..config()
    };
    let start = Instant::now();
    let client = ClickHouse::connect(&config).await.unwrap();
    assert!(start.elapsed() < Duration::from_secs(3), "one try only");
    assert!(logs.text().contains("starting without clickhouse"));
    assert!(client.ping().await.unwrap_err().is_temporary());
    proxy.restore().await;
    client.ping().await.unwrap();
}

#[tokio::test]
async fn settings_are_checked_by_name_and_hide_secrets() {
    let urls = |url: &str| ClickHouseConfig {
        urls: vec!["http://ok:8123".into(), url.into()],
        ..config()
    };
    for (config, message) in [
        (
            ClickHouseConfig {
                urls: vec![],
                ..config()
            },
            "urls must name at least one server",
        ),
        (
            urls("ch-2:8123"),
            "urls: number 2 must start with http:// or https://",
        ),
        (
            urls("http://user:hunter2@ch-2"),
            "urls: number 2 must not hold credentials, use username and password",
        ),
        (urls("http://"), "urls: number 2 is not a server address"),
        (
            urls("http://ch?password=hunter2"),
            "urls: number 2 is not a server address",
        ),
        (
            ClickHouseConfig {
                query_timeout_secs: 0,
                ..config()
            },
            "query_timeout_secs must be from 1 to 31536000",
        ),
        (
            ClickHouseConfig {
                write_timeout_secs: u64::MAX,
                ..config()
            },
            "write_timeout_secs must be from 1 to 31536000",
        ),
    ] {
        let error = ClickHouse::connect(&config).await.err().unwrap();
        assert_eq!(
            error.to_string(),
            format!("invalid clickhouse settings: {message}")
        );
    }

    #[derive(Deserialize)]
    struct App {
        clickhouse: ClickHouseConfig,
    }
    let app: App = dayzero::config::Loader::new("APP")
        .vars([
            ("APP_CLICKHOUSE_URLS", "http://a:8123,https://b:8443"),
            ("APP_CLICKHOUSE_PASSWORD", "hunter2"),
            ("APP_CLICKHOUSE_COMPRESSION", "false"),
        ])
        .load()
        .unwrap();
    assert_eq!(app.clickhouse.urls, ["http://a:8123", "https://b:8443"]);
    assert!(!app.clickhouse.compression);
    assert_eq!(app.clickhouse.query_timeout_secs, 30);
    assert!(!format!("{:?}", app.clickhouse).contains("hunter2"));
}

/// A TLS server in front of ClickHouse. Returns its port and its certificate as PEM.
async fn tls_proxy(target: String) -> (u16, String) {
    let certified = rcgen::generate_simple_self_signed(["localhost".to_string()]).unwrap();
    let key = certified.signing_key.serialize_der();
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let tls = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![certified.cert.der().clone()], key.try_into().unwrap())
        .unwrap();
    let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(tls));
    let listener = tokio::net::TcpListener::bind("localhost:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let (acceptor, target) = (acceptor.clone(), target.clone());
            tokio::spawn(async move {
                let Ok(mut inbound) = acceptor.accept(stream).await else {
                    return;
                };
                let mut outbound = tokio::net::TcpStream::connect(target).await.unwrap();
                let _ = tokio::io::copy_bidirectional(&mut inbound, &mut outbound).await;
            });
        }
    });
    (port, certified.cert.pem())
}

/// Which certificates are trusted is a matter of the process environment, so the trusting
/// client is another run of this test.
#[tokio::test]
async fn tls_works_only_with_a_trusted_certificate() {
    const CHILD: &str = "DAYZERO_CHILD_CLICKHOUSE_URL";
    if !available().await {
        return;
    }
    if let Ok(url) = std::env::var(CHILD) {
        let config = ClickHouseConfig {
            required: true,
            urls: vec![url],
            ..config()
        };
        ClickHouse::connect(&config).await.unwrap();
        return;
    }
    let (port, certificate) = tls_proxy(common::host_port(&support::url()).into()).await;
    let url = format!("https://localhost:{port}");
    let directory = tempfile::tempdir().unwrap();
    let file = directory.path().join("ca.pem");
    std::fs::write(&file, certificate).unwrap();
    let run = |trusted: &std::path::Path| {
        let mut command = std::process::Command::new(std::env::current_exe().unwrap());
        command
            .args(["--exact", "tls_works_only_with_a_trusted_certificate"])
            .env(CHILD, &url)
            .env("SSL_CERT_FILE", trusted);
        tokio::task::spawn_blocking(move || command.output().unwrap())
    };
    let output = run(&file).await.unwrap();
    assert!(output.status.success(), "{output:?}");

    let (_, other) = tls_proxy(String::new()).await;
    std::fs::write(&file, other).unwrap();
    let output = run(&file).await.unwrap();
    let text = String::from_utf8_lossy(&output.stdout).into_owned();
    let text = text + &String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success());
    assert!(text.contains("invalid peer certificate"), "{text}");
}
