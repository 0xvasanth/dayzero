//! Opening the database for Toasty: the pool, its limits, outages and the password.
#![cfg(all(feature = "toasty", feature = "postgres"))]
// `toasty::Model` expands to a `target_os` check that this compiler does not know.
#![allow(unexpected_cfgs)]

#[path = "support/clients/mod.rs"]
mod common;
#[path = "support/database/mod.rs"]
mod database;

use std::time::{Duration, Instant};

use common::{Logs, run_check};
use database::connections::{self, Orm};
use database::{TestDb, soon};
use dayzero::Error;
use dayzero::config::DatabaseConfig;
use dayzero::database::toasty::{connect, health};
use dayzero::database::{DatabaseError, Migrations};
use dayzero::runtime::HealthCheck;
use dayzero::toasty::{self, Connection, Db};

#[derive(Debug, toasty::Model)]
#[table = "notes"]
struct Note {
    #[key]
    id: String,
    body: String,
    archived: bool,
}

/// This and `letter` do not fit together: two enums of one name are one type in Postgres.
mod bill {
    use dayzero::toasty;

    #[derive(Debug, toasty::Embed)]
    pub enum Status {
        Open,
        Paid,
    }

    #[derive(Debug, toasty::Model)]
    pub struct Bill {
        #[key]
        id: i64,
        status: Status,
    }
}

mod letter {
    use dayzero::toasty;

    #[derive(Debug, toasty::Embed)]
    pub enum Status {
        Draft,
        Sent,
    }

    #[derive(Debug, toasty::Model)]
    pub struct Letter {
        #[key]
        id: i64,
        status: Status,
    }
}

struct Toasty;

impl Orm for Toasty {
    type Pool = Db;
    type Held = Connection;

    async fn open(config: &DatabaseConfig) -> Result<Db, DatabaseError> {
        connect(config, toasty::models!(Note)).await
    }

    fn health(pool: &Db) -> HealthCheck {
        health(pool)
    }

    async fn ask(pool: &Db) -> dayzero::Result<()> {
        Ok(pool.clone().transaction().await?.commit().await?)
    }

    async fn backend(pool: &Db) -> String {
        let query = ::toasty::sql::query("SELECT pg_backend_pid()");
        format!("{:?}", query.exec(&mut pool.clone()).await.unwrap())
    }

    async fn hold(pool: &Db) -> Connection {
        pool.connection().await.unwrap()
    }

    async fn sleep(pool: &Db, secs: u32) -> dayzero::Result<()> {
        let query = ::toasty::sql::query(format!("SELECT 1 FROM pg_sleep({secs})"));
        query.exec(&mut pool.clone()).await?;
        Ok(())
    }
}

/// A database that is away, and that the app can start without.
fn nowhere() -> DatabaseConfig {
    DatabaseConfig {
        required: false,
        ..DatabaseConfig::new("postgres://app:hunter2@127.0.0.1:1/db")
    }
}

#[tokio::test]
async fn models_work_on_tables_built_by_embedded_migrations() {
    let Some(db) = TestDb::create().await else {
        return;
    };
    let files = toasty::embed_migrations!("tests/fixtures/app");
    assert_eq!(files.plan().run(&db.config).await.unwrap().len(), 2);
    let mut db = Toasty::open(&db.config).await.unwrap();

    toasty::create!(Note {
        id: "a",
        body: "first",
        archived: false
    })
    .exec(&mut db)
    .await
    .unwrap();
    let mut note = Note::get_by_id(&mut db, "a").await.unwrap();
    toasty::update!(note { archived: true })
        .exec(&mut db)
        .await
        .unwrap();
    let note = Note::get_by_id(&mut db, "a").await.unwrap();
    assert_eq!((note.body.as_str(), note.archived), ("first", true));
}

#[tokio::test]
async fn models_that_do_not_fit_together_are_named_as_the_cause() {
    for alone in [toasty::models!(bill::Bill), toasty::models!(letter::Letter)] {
        connect(&nowhere(), alone).await.expect("fine alone");
    }
    let all = toasty::models!(crate::*);
    let error = connect(&nowhere(), all).await.unwrap_err();
    assert!(matches!(error, DatabaseError::Models(_)), "{error:?}");
    assert!(!error.is_temporary());
    let text = error.to_string();
    assert!(
        text.starts_with("the database models cannot be used: ") && text.contains("`status`"),
        "{text}"
    );
}

#[tokio::test]
async fn a_model_that_is_listed_twice_does_no_harm() {
    let (once, twice) = (toasty::models!(crate::*), toasty::models!(Note, crate::*));
    assert_eq!(once.len(), twice.len());
    connect(&nowhere(), toasty::models!(Note, Note))
        .await
        .unwrap();
}

#[tokio::test]
async fn a_used_up_pool_is_temporarily_unavailable() {
    connections::a_used_up_pool_is_temporarily_unavailable::<Toasty>().await;
}

#[tokio::test]
async fn times_that_are_too_long_for_the_clock_mean_no_limit() {
    connections::times_that_are_too_long_for_the_clock_mean_no_limit::<Toasty>().await;
}

#[tokio::test]
async fn connections_are_replaced_after_their_idle_or_life_time_unless_that_is_0() {
    connections::connections_are_replaced_after_their_idle_or_life_time_unless_that_is_0::<Toasty>(
    )
    .await;
}

#[tokio::test]
async fn a_password_with_special_characters_works() {
    connections::a_password_with_special_characters_works::<Toasty>().await;
}

#[tokio::test]
async fn an_address_that_asks_for_protection_never_goes_on_without_it() {
    connections::an_address_that_asks_for_protection_never_goes_on_without_it::<Toasty>().await;
}

#[tokio::test]
async fn neither_an_error_nor_a_log_shows_the_password() {
    connections::neither_an_error_nor_a_log_shows_the_password::<Toasty>().await;
}

#[tokio::test]
async fn neither_the_connection_nor_a_log_about_it_shows_the_password() {
    let (logs, _guard) = Logs::capture();
    let pool = Toasty::open(&nowhere()).await.unwrap();
    let printed = format!(
        "{pool:?} {:?} {:?} {}",
        pool.pool(),
        pool.driver(),
        pool.driver().url()
    );
    assert!(!printed.contains("hunter2"), "{printed}");
    assert!(!logs.text().contains("hunter2"), "{}", logs.text());
}

#[tokio::test]
async fn a_wrong_password_is_reported_at_once_and_a_silent_server_after_the_limit() {
    connections::a_wrong_password_is_reported_at_once_and_a_silent_server_after_the_limit::<Toasty>(
    )
    .await;
}

#[tokio::test]
async fn a_database_that_is_not_required_can_come_later() {
    connections::a_database_that_is_not_required_can_come_later::<Toasty>().await;
}

#[tokio::test]
async fn a_silent_network_fails_the_health_check_and_does_not_keep_the_pool() {
    let silenced = connections::a_silent_network_fails_the_health_check::<Toasty>();
    let Some((_db, proxy, pool)) = silenced.await else {
        return;
    };
    // The check also gets rid of the connection, so a small pool that is busy recovers too.
    proxy.set_silent(false);
    soon(async { while run_check(health(&pool)).await.1.is_some() {} }).await;

    // A query on a connection that went silent while it was unused fails instead of hanging.
    proxy.set_silent(true);
    tokio::time::sleep(Duration::from_millis(1200)).await;
    let query = ::toasty::sql::query("SELECT 1");
    let error = soon(query.exec(&mut pool.clone())).await.unwrap_err();
    assert_eq!(Error::from(error).status, 503);
}

/// Toasty keeps the connection until the query has ended, so this one is short.
#[tokio::test]
async fn a_cancelled_query_gives_its_connection_back() {
    connections::a_cancelled_query_gives_its_connection_back::<Toasty>(3).await;
}

#[tokio::test]
async fn queries_in_a_silent_network_do_not_keep_a_pool_of_one() {
    connections::queries_in_a_silent_network_do_not_keep_the_pool::<Toasty>(1).await;
}

#[tokio::test]
async fn queries_in_a_silent_network_do_not_keep_a_pool_of_three() {
    connections::queries_in_a_silent_network_do_not_keep_the_pool::<Toasty>(3).await;
}

#[tokio::test]
async fn only_a_query_over_the_limit_is_ended_and_the_log_names_the_setting() {
    let (logs, _guard) = Logs::capture();
    let Some(db) = TestDb::create().await else {
        return;
    };
    for (limit, secs, is_ended) in [(2, 1, false), (2, 20, true), (0, 1, false)] {
        let config = DatabaseConfig {
            pool_size: 1,
            query_timeout_secs: limit,
            ..db.config.clone()
        };
        let pool = Toasty::open(&config).await.unwrap();
        let started = Instant::now();
        let status = Toasty::sleep(&pool, secs)
            .await
            .map_err(|error| error.status);
        let case = format!("{secs} s with a limit of {limit}: {:?}", started.elapsed());
        assert_eq!(status, if is_ended { Err(503) } else { Ok(()) }, "{case}");
        assert!(started.elapsed() < Duration::from_secs(10), "{case}");
        Toasty::ask(&pool).await.expect("the pool still works");
    }
    let logs = logs.text();
    let failures = logs
        .lines()
        .filter(|line| line.contains("service call failed"));
    let failures: Vec<_> = failures.collect();
    assert!(
        failures.len() == 1 && failures[0].contains("raise `query_timeout_secs`"),
        "{failures:?}"
    );
}
