//! SeaORM's migrations against a real Postgres.
#![cfg(all(feature = "seaorm", feature = "postgres"))]

#[path = "support/clients/mod.rs"]
mod common;
#[path = "support/database/mod.rs"]
mod database;

use common::Logs;
use database::{TestDb, count, has_table, turns};
use dayzero::database::{DatabaseError, Migrations, Orm, Plan};
use dayzero::sea_orm::{self, ConnectionTrait, DbErr, DeriveIden, sea_query::Table};
use dayzero::sea_orm_migration::{self, prelude::*, schema::pk_auto};

/// A migration made of SQL text, which only a test may use.
struct Text(&'static str, &'static str);

impl MigrationName for Text {
    fn name(&self) -> &str {
        self.0
    }
}

#[async_trait::async_trait]
impl MigrationTrait for Text {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .get_connection()
            .execute_unprepared(self.1)
            .await
            .map(drop)
    }
}

fn migrations(list: &[(&'static str, &'static str)]) -> Vec<Box<dyn MigrationTrait>> {
    let mut all: Vec<Box<dyn MigrationTrait>> = Vec::new();
    for (name, sql) in list {
        all.push(Box::new(Text(name, sql)));
    }
    all
}

macro_rules! migrator {
    ($name:ident, $list:expr) => {
        struct $name;

        #[async_trait::async_trait]
        impl MigratorTrait for $name {
            fn migrations() -> Vec<Box<dyn MigrationTrait>> {
                migrations(&$list)
            }
        }
    };
}

const CREATE_A: (&str, &str) = ("m01_a", "CREATE TABLE a (id INT)");
const CREATE_B: (&str, &str) = ("m02_b", "CREATE TABLE b (id INT)");

migrator!(
    Slow,
    [
        ("m01_slow", turns::SLOW),
        ("m02_last", "CREATE TABLE last (id INT)")
    ]
);

fn slow() -> Plan {
    Slow.plan()
}

#[tokio::test]
async fn six_copies_that_start_together_take_turns() {
    turns::six_copies_take_turns(slow).await;
}

#[tokio::test]
async fn waiting_for_the_turn_has_a_limit() {
    turns::the_wait_has_a_limit_and_a_log_line(slow).await;
}

#[tokio::test]
async fn times_that_are_too_long_for_the_clock_mean_no_limit() {
    turns::times_that_are_too_long_for_the_clock_mean_no_limit(slow).await;
}

#[tokio::test]
async fn a_killed_copy_gives_up_its_turn() {
    turns::a_killed_copy_gives_up_its_turn(slow, "run_as_copy").await;
}

#[tokio::test]
async fn a_cancelled_run_gives_up_its_turn() {
    turns::a_cancelled_run_gives_up_its_turn(slow).await;
}

#[tokio::test]
async fn a_database_that_is_away_is_an_error() {
    turns::a_database_that_is_away_is_an_error(slow).await;
}

#[tokio::test]
#[ignore = "the test above starts it as a program of its own"]
async fn run_as_copy() {
    turns::run_as_copy(slow).await;
}

/// Written as SeaORM's guide shows, with only dayzero's names.
mod as_in_the_guide {
    use super::*;

    #[derive(DeriveMigrationName)]
    pub struct Migration;

    #[async_trait::async_trait]
    impl MigrationTrait for Migration {
        async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
            let table = Table::create()
                .table(Notes::Table)
                .col(pk_auto(Notes::Id))
                .take();
            manager.create_table(table).await
        }
    }

    #[derive(DeriveIden)]
    enum Notes {
        Table,
        Id,
    }

    pub struct Migrator;

    #[async_trait::async_trait]
    impl MigratorTrait for Migrator {
        fn migrations() -> Vec<Box<dyn MigrationTrait>> {
            vec![Box::new(Migration)]
        }

        fn migration_table_name() -> sea_orm::DynIden {
            "own_list".into_iden()
        }
    }
}

#[tokio::test]
async fn the_builder_and_a_table_of_ones_own_work() {
    let Some(db) = TestDb::create().await else {
        return;
    };
    let plan = as_in_the_guide::Migrator.plan();
    assert_eq!(plan.orm(), Orm::SeaOrm);
    assert_eq!(plan.run(&db.config).await.unwrap().len(), 1);
    assert_eq!(plan.run(&db.config).await.unwrap().len(), 0);
    let client = db.client().await;
    assert!(has_table(&client, "notes").await);
    assert_eq!(count(&client, "SELECT count(*) FROM own_list").await, 1);
}

#[tokio::test]
async fn seaorm_itself_recognises_what_ran() {
    migrator!(Both, [CREATE_A, CREATE_B]);
    let Some(db) = TestDb::create().await else {
        return;
    };
    assert_eq!(
        Both.plan().run(&db.config).await.unwrap(),
        ["m01_a", "m02_b"]
    );
    let sea = sea_orm::Database::connect(&db.config.url).await.unwrap();
    assert!(Both::get_pending_migrations(&sea).await.unwrap().is_empty());
}

#[tokio::test]
async fn a_failed_migration_names_itself_and_leaves_nothing() {
    migrator!(
        Broken,
        [
            CREATE_A,
            ("m02_b", "CREATE TABLE b (id INT); SELECT * FROM missing")
        ]
    );
    migrator!(Fixed, [CREATE_A, CREATE_B]);
    let Some(db) = TestDb::create().await else {
        return;
    };
    let error = Broken.plan().run(&db.config).await.unwrap_err();
    assert!(matches!(&error, DatabaseError::Migration { name, .. } if name == "m02_b"));
    let text = error.to_string();
    assert!(text.contains("m02_b") && text.contains("missing"), "{text}");
    let client = db.client().await;
    assert!(has_table(&client, "a").await && !has_table(&client, "b").await);

    assert_eq!(Fixed.plan().run(&db.config).await.unwrap(), ["m02_b"]);
}

/// Swallows an error, after which Postgres saves nothing more.
struct Careless;

impl MigrationName for Careless {
    fn name(&self) -> &str {
        "m01_careless"
    }
}

#[async_trait::async_trait]
impl MigrationTrait for Careless {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        let _ = manager
            .get_connection()
            .execute_unprepared("SELECT * FROM missing")
            .await;
        Ok(())
    }
}

#[tokio::test]
async fn a_migration_that_ignores_an_error_is_not_counted_as_done() {
    struct Migrator;

    #[async_trait::async_trait]
    impl MigratorTrait for Migrator {
        fn migrations() -> Vec<Box<dyn MigrationTrait>> {
            vec![Box::new(Careless)]
        }
    }
    let Some(db) = TestDb::create().await else {
        return;
    };
    let error = Migrator.plan().run(&db.config).await.unwrap_err();
    assert!(error.to_string().contains("m01_careless"), "{error}");
}

#[tokio::test]
async fn an_older_program_starts_on_a_newer_database() {
    migrator!(Newer, [CREATE_A, CREATE_B]);
    migrator!(Older, [CREATE_A]);
    let Some(db) = TestDb::create().await else {
        return;
    };
    Newer.plan().run(&db.config).await.unwrap();
    let (logs, _guard) = Logs::capture();
    assert!(Older.plan().run(&db.config).await.unwrap().is_empty());
    let logs = logs.text();
    let warning = logs
        .lines()
        .find(|line| line.contains("WARN"))
        .expect("a warning");
    assert!(
        warning.contains("m02_b") && !warning.contains("m01_a"),
        "{warning}"
    );
}

/// Postgres builds such an index only outside a transaction.
struct Concurrent;

impl MigrationName for Concurrent {
    fn name(&self) -> &str {
        "m02_index"
    }
}

#[async_trait::async_trait]
impl MigrationTrait for Concurrent {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        let sql = "CREATE INDEX CONCURRENTLY a_id ON a (id)";
        manager
            .get_connection()
            .execute_unprepared(sql)
            .await
            .map(drop)
    }

    fn use_transaction(&self) -> Option<bool> {
        Some(false)
    }
}

#[tokio::test]
async fn a_migration_can_ask_to_run_without_a_transaction() {
    struct Migrator;

    #[async_trait::async_trait]
    impl MigratorTrait for Migrator {
        fn migrations() -> Vec<Box<dyn MigrationTrait>> {
            let mut all = migrations(&[CREATE_A]);
            all.push(Box::new(Concurrent));
            all
        }
    }
    let Some(db) = TestDb::create().await else {
        return;
    };
    assert_eq!(Migrator.plan().run(&db.config).await.unwrap().len(), 2);
    assert_eq!(Migrator.plan().run(&db.config).await.unwrap().len(), 0);
}

#[tokio::test]
async fn a_lost_connection_ends_the_migrations_instead_of_going_on_without_the_turn() {
    migrator!(
        Cut,
        [
            ("m01_cut", "SELECT pg_terminate_backend(pg_backend_pid())"),
            CREATE_B
        ]
    );
    let Some(mut db) = TestDb::create().await else {
        return;
    };
    db.config.connect_timeout_secs = 2;
    let error = database::soon(Cut.plan().run(&db.config))
        .await
        .unwrap_err();
    assert!(error.to_string().contains("m01_cut"), "{error}");
    assert!(!has_table(&db.client().await, "b").await);
}
