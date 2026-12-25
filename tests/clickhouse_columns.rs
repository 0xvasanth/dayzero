//! Tables that change while the app runs. The `clickhouse` crate asks for the columns of a
//! table once and remembers them, so an insert can meet columns it does not know yet.
#![cfg(feature = "clickhouse")]

#[path = "support/clients/mod.rs"]
mod common;
#[path = "support/clickhouse/mod.rs"]
mod support;

use std::sync::{Arc, Mutex};

use clickhouse::Row;
use dayzero::clickhouse::{ClickHouse, ClickHouseError, InserterConfig};
use dayzero::config::ClickHouseConfig;
use dayzero::runtime::{Shutdown, ShutdownTimings};
use serde::{Deserialize, Serialize};
use support::{Fake, available, columns, config, connect, count, server, with_table};

#[derive(Debug, Clone, PartialEq, Row, Serialize)]
struct Visit {
    id: u64,
    path: String,
    country: String,
    size: u32,
}

const COLUMNS: &str = "id UInt64, path String, country String, size UInt32";
const ENGINE: &str = "MergeTree ORDER BY id";
/// One row, and enough rows for several packets, which the server refuses while more follow.
const AMOUNTS: [u64; 2] = [1, 60_000];

fn visit(id: u64) -> Visit {
    Visit {
        id,
        path: format!("/{id}"),
        country: format!("c{id}"),
        size: 7,
    }
}

fn visits(ids: std::ops::Range<u64>) -> Vec<Visit> {
    ids.map(visit).collect()
}

async fn alter(table: &str, change: &str) {
    let sql = format!("ALTER TABLE {table} {change}");
    let client = connect().await;
    client.execute(|client| client.query(&sql)).await.unwrap();
}

/// How many rows hold exactly what `visit` made, each value in its own column.
async fn intact(table: &str) -> u64 {
    let sql = format!(
        "SELECT uniqExactIf(id, path = concat('/', toString(id)) \
         AND country = concat('c', toString(id)) AND size = 7) FROM {table}"
    );
    let client = connect().await;
    client.fetch_one(|client| client.query(&sql)).await.unwrap()
}

#[tokio::test]
async fn a_change_that_the_rows_still_fit_does_not_disturb_a_running_app() {
    if !available().await {
        return;
    }
    for change in [
        "ADD COLUMN extra String DEFAULT 'none'",
        "ADD COLUMN extra Nullable(String)",
        "ADD COLUMN shout String MATERIALIZED upper(path)",
        "MODIFY COLUMN country LowCardinality(String)",
        "MODIFY COLUMN country String DEFAULT 'none'",
        "MODIFY COLUMN size UInt32 FIRST",
    ] {
        for amount in AMOUNTS {
            with_table(COLUMNS, ENGINE, |table| async move {
                let client = connect().await;
                client.insert(&table, &visits(0..1)).await.unwrap();
                alter(&table, change).await;
                let rows = visits(1..amount + 1);
                let result = client.insert(&table, &rows).await;
                assert_eq!(result, Ok(()), "{change}, {amount} rows");
                assert_eq!(count(&table).await, amount + 1, "{change}");
                assert_eq!(intact(&table).await, amount + 1, "{change}");
            })
            .await;
        }
    }
}

#[tokio::test]
async fn a_change_that_the_rows_do_not_fit_is_refused_only_until_it_is_undone() {
    if !available().await {
        return;
    }
    for (change, undo) in [
        ("DROP COLUMN country", "ADD COLUMN country String"),
        (
            "RENAME COLUMN country TO land",
            "RENAME COLUMN land TO country",
        ),
        ("MODIFY COLUMN size UInt64", "MODIFY COLUMN size UInt32"),
        (
            "MODIFY COLUMN country Nullable(String)",
            "MODIFY COLUMN country String",
        ),
        (
            "MODIFY COLUMN country String MATERIALIZED 'x'",
            "MODIFY COLUMN country REMOVE MATERIALIZED",
        ),
    ] {
        for amount in AMOUNTS {
            with_table(COLUMNS, ENGINE, |table| async move {
                let client = connect().await;
                client.insert(&table, &visits(0..1)).await.unwrap();
                alter(&table, change).await;
                let rows = visits(1..amount + 1);
                for _ in 0..2 {
                    let error = client.insert(&table, &rows).await.unwrap_err();
                    assert!(!error.is_temporary(), "{change}: {error}");
                }
                assert_eq!(count(&table).await, 1, "{change}");
                alter(&table, undo).await;
                let result = client.insert(&table, &rows).await;
                assert_eq!(result, Ok(()), "{undo}, {amount} rows");
                assert_eq!(count(&table).await, amount + 1, "{change}");
            })
            .await;
        }
    }
}

/// Both hold text, so the server could not notice a mix-up.
#[tokio::test]
async fn columns_that_trade_their_names_get_the_values_for_their_new_name() {
    if !available().await {
        return;
    }
    with_table(COLUMNS, ENGINE, |table| async move {
        let client = connect().await;
        client.insert(&table, &visits(0..1)).await.unwrap();
        alter(&table, "RENAME COLUMN path TO other").await;
        alter(&table, "RENAME COLUMN country TO path").await;
        alter(&table, "RENAME COLUMN other TO country").await;
        assert_eq!(intact(&table).await, 0, "the first row is swapped");
        client.insert(&table, &visits(1..11)).await.unwrap();
        assert_eq!(intact(&table).await, 10);
    })
    .await;
}

#[tokio::test]
async fn a_table_created_anew_with_its_columns_in_another_order_gets_every_value_right() {
    if !available().await {
        return;
    }
    with_table(COLUMNS, ENGINE, |table| async move {
        let client = connect().await;
        client.insert(&table, &visits(0..1)).await.unwrap();
        for sql in [
            format!("DROP TABLE {table}"),
            format!(
                "CREATE TABLE {table} (size UInt32, country String, path String, id UInt64) \
                 ENGINE = {ENGINE}"
            ),
        ] {
            client.execute(|client| client.query(&sql)).await.unwrap();
        }
        client.insert(&table, &visits(1..11)).await.unwrap();
        assert_eq!(intact(&table).await, 10);
    })
    .await;
}

/// A copy of the app that starts after the change knows the new columns from the start.
#[tokio::test]
async fn a_column_without_a_default_that_the_rows_lack_is_named() {
    if !available().await {
        return;
    }
    with_table(COLUMNS, ENGINE, |table| async move {
        alter(&table, "ADD COLUMN filled String DEFAULT 'none'").await;
        alter(&table, "ADD COLUMN open Nullable(String)").await;
        alter(&table, "ADD COLUMN bare UInt8").await;
        let client = connect().await;
        let error = client.insert(&table, &visits(0..1)).await.unwrap_err();
        assert_eq!(
            error.to_string(),
            "the clickhouse columns do not fit the row type: While processing struct Visit: \
             these columns have no DEFAULT and are missing: open: Nullable(String), bare: UInt8"
        );
        assert!(!error.is_temporary());

        alter(&table, "MODIFY COLUMN open Nullable(String) DEFAULT NULL").await;
        alter(&table, "MODIFY COLUMN bare UInt8 DEFAULT 3").await;
        client.insert(&table, &visits(0..1)).await.unwrap();
        let sql = format!("SELECT filled, open, bare FROM {table}");
        let row: (String, Option<String>, u8) =
            client.fetch_one(|client| client.query(&sql)).await.unwrap();
        assert_eq!(row, ("none".into(), None, 3));
    })
    .await;
}

/// The app is released first, and its table changed afterwards.
#[tokio::test]
async fn a_new_row_type_works_as_soon_as_the_table_has_its_column() {
    #[derive(Debug, Clone, Row, Serialize)]
    struct Tagged {
        id: u64,
        tag: Option<u32>,
    }
    if !available().await {
        return;
    }
    with_table(COLUMNS, ENGINE, |table| async move {
        // Every other column needs a default, since `Tagged` lacks them.
        for column in ["path String", "country String", "size UInt32"] {
            let kind = column.split(' ').nth(1).unwrap();
            let change = format!("MODIFY COLUMN {column} DEFAULT default_value_of('{kind}')");
            alter(
                &table,
                &change.replace("default_value_of", "defaultValueOfTypeName"),
            )
            .await;
        }
        let client = connect().await;
        client.insert(&table, &visits(0..1)).await.unwrap();
        let tagged = |id| Tagged {
            id,
            tag: (id % 2 == 0).then_some(1),
        };
        let error = client.insert(&table, &[tagged(1)]).await.unwrap_err();
        assert!(error.to_string().contains("no column named tag"), "{error}");
        alter(&table, "ADD COLUMN tag Nullable(UInt64) DEFAULT NULL").await;
        // The type is wrong, which only a row with a value shows.
        let error = client.insert(&table, &[tagged(1), tagged(2)]).await;
        let error = error.unwrap_err();
        assert!(matches!(error, ClickHouseError::Row(_)), "{error}");
        assert_eq!(count(&table).await, 1);
        alter(&table, "MODIFY COLUMN tag Nullable(UInt32) DEFAULT NULL").await;
        client
            .insert(&table, &[tagged(1), tagged(2)])
            .await
            .unwrap();
        assert_eq!(count(&table).await, 3);
    })
    .await;
}

#[tokio::test]
async fn the_inserter_loses_no_batch_over_a_changed_table() {
    if !available().await {
        return;
    }
    with_table(COLUMNS, ENGINE, |table| async move {
        let client = connect().await;
        let shutdown = Shutdown::new(ShutdownTimings::default());
        let limits = InserterConfig {
            max_rows: 10,
            max_delay_ms: 60_000,
            ..Default::default()
        };
        let failed = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&failed);
        let inserter = client
            .inserter(&table, &limits, &shutdown, move |batch| {
                sink.lock().unwrap().extend(batch.rows);
                std::future::ready(())
            })
            .unwrap();
        let mut next = 0;
        for change in [
            "MODIFY COLUMN country LowCardinality(String)",
            "ADD COLUMN extra String DEFAULT 'none'",
            // The only one that the rows do not fit.
            "MODIFY COLUMN size UInt64",
            "MODIFY COLUMN size UInt32",
        ] {
            for id in next..next + 10 {
                inserter.write(visit(id)).await.unwrap();
            }
            next += 10;
            while count(&table).await + failed.lock().unwrap().len() as u64 != next {
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
            alter(&table, change).await;
        }
        for id in next..next + 10 {
            inserter.write(visit(id)).await.unwrap();
        }
        inserter.close().await;
        assert_eq!(*failed.lock().unwrap(), visits(30..40), "handed back");
        assert_eq!(intact(&table).await, 40, "stored");
        assert_eq!(count(&table).await, 40, "once each");
    })
    .await;
}

/// The crate must read every column of a table, even those the rows do not use.
#[tokio::test]
async fn a_table_with_a_type_the_crate_cannot_read_is_refused_by_name() {
    if !available().await {
        return;
    }
    for (column, shown) in [
        (
            "other AggregateFunction(uniq, UInt64) \
             DEFAULT initializeAggregation('uniqState', id)",
            "AggregateFunction(uniq, UInt64)",
        ),
        (
            "other Tuple(name String, size UInt8) DEFAULT ('', 0)",
            "name String",
        ),
    ] {
        with_table(
            &format!("{COLUMNS}, {column}"),
            ENGINE,
            |table| async move {
                let client = connect().await;
                let error = client.insert(&table, &visits(0..1)).await.unwrap_err();
                assert!(matches!(error, ClickHouseError::Columns(_)), "{error}");
                assert!(error.to_string().contains(shown), "{error}");

                // The way out that the documentation names.
                let unchecked = client.client().clone().with_validation(false);
                let mut insert = unchecked.insert::<Visit>(&table).await.unwrap();
                insert.write(&visit(0)).await.unwrap();
                insert.end().await.unwrap();
                assert_eq!(intact(&table).await, 1);
            },
        )
        .await;
    }
}

/// The crate announces the type of each column in its own spelling, which the server compares
/// with its own.
#[tokio::test]
async fn the_server_accepts_how_the_crate_spells_the_types_of_columns() {
    #[derive(Debug, Clone, PartialEq, Row, Serialize, Deserialize)]
    struct Typed {
        id: u64,
        kind: i8,
        at: u32,
        exact: i64,
        price: i32,
        code: [u8; 3],
        plan: Option<String>,
        labels: Vec<(String, u32)>,
        tags: Vec<Option<String>>,
        pair: (String, u8),
    }
    if !available().await {
        return;
    }
    let columns = "id UInt64, kind Enum8('it''s' = 1, 'a\\\\b' = 2), at DateTime('Europe/Berlin'), \
        exact DateTime64(3, 'UTC'), price Decimal(9, 2), code FixedString(3), \
        plan LowCardinality(Nullable(String)), labels Map(String, UInt32), \
        tags Array(Nullable(String)), pair Tuple(String, UInt8)";
    with_table(columns, ENGINE, |table| async move {
        let row = Typed {
            id: 1,
            kind: 2,
            at: 1_700_000_000,
            exact: 1_700_000_000_123,
            price: 1999,
            code: *b"abc",
            plan: Some("free".into()),
            labels: vec![("a".into(), 1)],
            tags: vec![None, Some("x".into())],
            pair: ("p".into(), 3),
        };
        let client = connect().await;
        let rows = [row];
        client.insert(&table, &rows).await.unwrap();
        let sql = format!("SELECT ?fields FROM {table}");
        let read = client.fetch_all::<Typed>(|client| client.query(&sql));
        assert_eq!(read.await.unwrap(), rows);
    })
    .await;
}

const OTHER_TYPE: &str = "Code: 117. DB::Exception: Type of 'size' must be UInt64, not UInt32: \
    (while reading header): While executing BinaryRowInputFormat. (INCORRECT_DATA) \
    (version 25.8.1.1 (official build))\n";
const BAD_ROW: &str = "Code: 117. DB::Exception: Cannot parse hunter2: (at row 5). \
    (INCORRECT_DATA) (version 25.8.1.1 (official build))\n";
const NO_MEMORY: &str = "Code: 241. DB::Exception: Memory limit exceeded. \
    (MEMORY_LIMIT_EXCEEDED) (version 25.8.1.1 (official build))\n";

/// Rows are sent a second time only if the server cannot have stored any of them.
#[tokio::test]
async fn an_insert_is_repeated_only_after_its_columns_were_refused() {
    let known = columns(&[
        ("id", "UInt64"),
        ("path", "String"),
        ("country", "String"),
        ("size", "UInt32"),
    ]);
    let client = |fake: &Fake| {
        let config = ClickHouseConfig {
            urls: vec![fake.url()],
            ..config()
        };
        ClickHouse::from_client(support::sdk(), &config).unwrap()
    };
    let rows = visits(0..10);

    let changed = Fake::new(&[(200, &known), (500, OTHER_TYPE), (200, &known), (200, "")]).await;
    client(&changed).insert("t", &rows).await.unwrap();
    assert_eq!(changed.requests(), 4);

    // The columns are asked for again before the next insert, but this one is not repeated.
    let bad = Fake::new(&[(200, &known), (500, BAD_ROW), (200, &known), (200, "")]).await;
    let on_bad = client(&bad);
    let error = on_bad.insert("t", &rows).await.unwrap_err();
    assert_eq!(server(&error), (117, "INCORRECT_DATA".into()));
    assert!(!format!("{error} {error:?}").contains("hunter2"));
    assert_eq!(bad.requests(), 2);
    on_bad.insert("t", &rows).await.unwrap();
    assert_eq!(bad.requests(), 4);

    // Nothing to do with the columns, so they stay known.
    let full = Fake::new(&[(200, &known), (500, NO_MEMORY), (200, "")]).await;
    let on_full = client(&full);
    let error = on_full.insert("t", &rows).await.unwrap_err();
    assert_eq!(server(&error).0, 241);
    on_full.insert("t", &rows).await.unwrap();
    assert_eq!(full.requests(), 3);

    // A table that keeps refusing gets two tries, no more.
    let answers = [(200, known.as_str()), (500, OTHER_TYPE)].repeat(4);
    let stubborn = Fake::new(&answers).await;
    let error = client(&stubborn).insert("t", &rows).await.unwrap_err();
    let text = "Type of 'size' must be UInt64, not UInt32";
    assert_eq!(error, ClickHouseError::Columns(text.into()));
    assert_eq!(stubborn.requests(), 4);
}
