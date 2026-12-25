//! Copies of an app that start together, for the migrations of either ORM.
//!
//! The plan has two migrations. The first is `SLOW`, and the second creates the table `last`.

use std::process::{Command, Stdio};
use std::time::Duration;

use dayzero::config::DatabaseConfig;
use dayzero::database::{DatabaseError, Plan};
use tokio_postgres::Client;

use super::{TestDb, count, has_table, soon};
use crate::common::Logs;

/// Slow enough for the others to arrive.
pub const SLOW: &str = "CREATE TABLE slow (id INT); SELECT pg_sleep(2)";

const TURNS: &str = "SELECT count(*) FROM pg_locks WHERE locktype = 'advisory' AND granted
     AND database = (SELECT oid FROM pg_database WHERE datname = current_database())";

/// Set for the copy that is a program of its own.
const URL: &str = "DAYZERO_TEST_COPY_URL";

pub async fn six_copies_take_turns(plan: fn() -> Plan) {
    let Some(db) = TestDb::create().await else {
        return;
    };
    let copies: Vec<_> = (0..6).map(|_| plan()).collect();
    let runs = futures::future::join_all(copies.iter().map(|copy| copy.run(&db.config)));
    let mut applied: Vec<usize> = Vec::new();
    for result in soon(runs).await {
        applied.push(result.expect("every copy starts").len());
    }
    applied.sort_unstable();
    assert_eq!(
        applied,
        [0, 0, 0, 0, 0, 2],
        "one copy runs all, the others nothing"
    );
    assert!(has_table(&db.client().await, "last").await);
}

pub async fn the_wait_has_a_limit_and_a_log_line(plan: fn() -> Plan) {
    let Some(db) = TestDb::create().await else {
        return;
    };
    let first = tokio::spawn({
        let config = db.config.clone();
        async move { plan().run(&config).await }
    });
    let client = db.client().await;
    somebody_has_the_turn(&client).await;

    let (logs, _guard) = Logs::capture();
    let impatient = DatabaseConfig {
        migration_wait_secs: 1,
        ..db.config.clone()
    };
    let error = soon(plan().run(&impatient)).await.unwrap_err();
    assert!(matches!(error, DatabaseError::MigrationTurn(_)), "{error}");
    assert!(error.is_temporary() && error.to_string().contains("migration_wait_secs"));
    assert_eq!(logs.text().matches("waiting for another copy").count(), 1);
    assert!(!logs.text().contains(&db.config.url), "{}", logs.text());
    assert_eq!(first.await.unwrap().unwrap().len(), 2);
}

/// Settings that are built by hand get no check, and the clock cannot hold every number.
pub async fn times_that_are_too_long_for_the_clock_mean_no_limit(plan: fn() -> Plan) {
    let Some(db) = TestDb::create().await else {
        return;
    };
    let patient = DatabaseConfig {
        connect_timeout_secs: u64::MAX,
        migration_wait_secs: u64::MAX,
        ..db.config.clone()
    };
    assert_eq!(soon(plan().run(&patient)).await.unwrap().len(), 2);
}

/// As a time limit around the start of the app does it.
pub async fn a_cancelled_run_gives_up_its_turn(plan: fn() -> Plan) {
    let Some(db) = TestDb::create().await else {
        return;
    };
    let run = tokio::spawn({
        let config = db.config.clone();
        async move { plan().run(&config).await }
    });
    let client = db.client().await;
    somebody_has_the_turn(&client).await;
    run.abort();
    assert!(run.await.unwrap_err().is_cancelled());
    let next = soon(plan().run(&db.config)).await.unwrap();
    assert_eq!(next.len(), 2, "nothing of it stayed");
}

pub async fn a_database_that_is_away_is_an_error(plan: fn() -> Plan) {
    let config = DatabaseConfig {
        connect_timeout_secs: 1,
        // Tables have to be there before the app starts, whatever this says.
        required: false,
        ..DatabaseConfig::new("postgres://127.0.0.1:1/app")
    };
    let error = soon(plan().run(&config)).await.unwrap_err();
    assert!(
        matches!(
            error,
            DatabaseError::Connect {
                temporary: true,
                ..
            }
        ),
        "{error}"
    );
}

/// `copy` is the name of an ignored test that calls `run_as_copy`.
pub async fn a_killed_copy_gives_up_its_turn(plan: fn() -> Plan, copy: &str) {
    let Some(db) = TestDb::create().await else {
        return;
    };
    let mut killed = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", copy, "--ignored"])
        .env(URL, &db.config.url)
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let client = db.client().await;
    somebody_has_the_turn(&client).await;
    killed.kill().unwrap();
    killed.wait().unwrap();

    assert_eq!(
        soon(plan().run(&db.config)).await.unwrap().len(),
        2,
        "nothing of it stayed"
    );
    assert!(has_table(&client, "last").await);
}

pub async fn run_as_copy(plan: fn() -> Plan) {
    // Without the address, somebody runs the ignored tests by hand.
    if let Ok(url) = std::env::var(URL) {
        plan().run(&DatabaseConfig::new(url)).await.unwrap();
    }
}

async fn somebody_has_the_turn(client: &Client) {
    soon(async {
        while count(client, TURNS).await == 0 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
}
