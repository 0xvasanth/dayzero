//! Opening the database for SeaORM: the pool, its limits, outages and the password.
#![cfg(all(feature = "seaorm", feature = "postgres"))]

#[path = "support/clients/mod.rs"]
mod common;
#[path = "support/database/mod.rs"]
mod database;

use database::connections::{self, Orm};
use dayzero::config::DatabaseConfig;
use dayzero::database::{DatabaseError, seaorm};
use dayzero::runtime::HealthCheck;
use dayzero::sea_orm::{
    ConnectionTrait, DatabaseTransaction, DbBackend, DbConn, DbErr, Statement, TransactionTrait,
};

struct SeaOrm;

impl Orm for SeaOrm {
    type Pool = DbConn;
    type Held = DatabaseTransaction;

    async fn open(config: &DatabaseConfig) -> Result<DbConn, DatabaseError> {
        seaorm::connect(config).await
    }

    fn health(pool: &DbConn) -> HealthCheck {
        seaorm::health(pool)
    }

    async fn ask(pool: &DbConn) -> dayzero::Result<()> {
        assert_eq!(run(pool, "SELECT 1").await?, 1);
        Ok(())
    }

    async fn backend(pool: &DbConn) -> String {
        let id = run(pool, "SELECT pg_backend_pid()").await;
        id.unwrap().to_string()
    }

    async fn hold(pool: &DbConn) -> DatabaseTransaction {
        pool.begin().await.unwrap()
    }

    async fn sleep(pool: &DbConn, secs: u32) -> dayzero::Result<()> {
        let query = format!("SELECT 1 FROM pg_sleep({secs})");
        assert_eq!(run(pool, &query).await?, 1);
        Ok(())
    }
}

async fn run(db: &DbConn, sql: &str) -> Result<i32, DbErr> {
    let row = db
        .query_one_raw(Statement::from_string(DbBackend::Postgres, sql))
        .await?;
    row.unwrap().try_get_by_index(0)
}

#[tokio::test]
async fn a_used_up_pool_is_temporarily_unavailable() {
    connections::a_used_up_pool_is_temporarily_unavailable::<SeaOrm>().await;
}

#[tokio::test]
async fn times_that_are_too_long_for_the_clock_mean_no_limit() {
    connections::times_that_are_too_long_for_the_clock_mean_no_limit::<SeaOrm>().await;
}

#[tokio::test]
async fn connections_are_replaced_after_their_idle_or_life_time_unless_that_is_0() {
    connections::connections_are_replaced_after_their_idle_or_life_time_unless_that_is_0::<SeaOrm>(
    )
    .await;
}

#[tokio::test]
async fn a_password_with_special_characters_works() {
    connections::a_password_with_special_characters_works::<SeaOrm>().await;
}

#[tokio::test]
async fn an_address_that_asks_for_protection_never_goes_on_without_it() {
    connections::an_address_that_asks_for_protection_never_goes_on_without_it::<SeaOrm>().await;
}

#[tokio::test]
async fn neither_an_error_nor_a_log_shows_the_password() {
    connections::neither_an_error_nor_a_log_shows_the_password::<SeaOrm>().await;
}

#[tokio::test]
async fn a_wrong_password_is_reported_at_once_and_a_silent_server_after_the_limit() {
    connections::a_wrong_password_is_reported_at_once_and_a_silent_server_after_the_limit::<SeaOrm>(
    )
    .await;
}

#[tokio::test]
async fn a_database_that_is_not_required_can_come_later() {
    connections::a_database_that_is_not_required_can_come_later::<SeaOrm>().await;
}

#[tokio::test]
async fn a_silent_network_fails_the_health_check_and_does_not_keep_the_pool() {
    let silenced = connections::a_silent_network_fails_the_health_check::<SeaOrm>();
    let Some((_db, proxy, pool)) = silenced.await else {
        return;
    };
    proxy.set_silent(false);
    SeaOrm::ask(&pool)
        .await
        .expect("the only connection was replaced");
}

#[tokio::test]
async fn a_cancelled_query_gives_its_connection_back() {
    connections::a_cancelled_query_gives_its_connection_back::<SeaOrm>(60).await;
}

#[tokio::test]
async fn queries_in_a_silent_network_do_not_keep_a_pool_of_one() {
    connections::queries_in_a_silent_network_do_not_keep_the_pool::<SeaOrm>(1).await;
}

#[tokio::test]
async fn queries_in_a_silent_network_do_not_keep_a_pool_of_three() {
    connections::queries_in_a_silent_network_do_not_keep_the_pool::<SeaOrm>(3).await;
}
