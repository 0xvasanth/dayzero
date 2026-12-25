//! Toasty's files and steps in Rust against a real Postgres.
#![cfg(all(feature = "toasty", feature = "postgres"))]

#[path = "support/clients/mod.rs"]
mod common;
#[path = "support/database/mod.rs"]
mod database;

use common::Logs;
use database::{TestDb, count, has_table, turns};
use dayzero::database::toasty::{MigrationList, Step};
use dayzero::database::{DatabaseError, Migrations, Orm, Plan};
use dayzero::sea_query::{
    ColumnDef, ConditionalStatement, Expr, ExprTrait, Index, Query, Table,
    extension::postgres::Type,
};
use dayzero::toasty::migration::{MigrationFile, MigrationSet};

const CREATE_A: MigrationFile = MigrationFile::new(1, "0001_a.sql", "CREATE TABLE a (id INT);");
const CREATE_B: MigrationFile = MigrationFile::new(2, "0002_b.sql", "CREATE TABLE b (id INT);");

fn slow() -> Plan {
    MigrationSet::new(
        const {
            &[
                MigrationFile::new(1, "0001_slow.sql", turns::SLOW),
                MigrationFile::new(2, "0002_last.sql", "CREATE TABLE last (id INT)"),
            ]
        },
    )
    .plan()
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

/// The table at the first release, and two more files of Toasty's tool.
const RELEASES: &[MigrationFile] = &[
    MigrationFile::new(
        11,
        "0000_init.sql",
        "CREATE TABLE actions (id BIGINT PRIMARY KEY, value TEXT, mfa TEXT NOT NULL);
         -- #[toasty::breakpoint]
         CREATE TYPE unused AS ENUM ('x');",
    ),
    MigrationFile::new(
        12,
        "0001_target.sql",
        "ALTER TABLE actions ADD COLUMN target TEXT;",
    ),
    MigrationFile::new(
        13,
        "0002_no_value.sql",
        "ALTER TABLE actions DROP COLUMN value;",
    ),
];

/// The kinds of change that Toasty's tool cannot write.
fn whole_list() -> MigrationList {
    let move_value = Step::new().run(
        Query::update()
            .table("actions")
            .value("target", Expr::col("value")),
    );
    let index = Index::create()
        .name("actions_target")
        .table("actions")
        .col("target")
        .and_where(Expr::col("target").is_not_null())
        .take();
    let known = Expr::col("mfa_checked").is_in(["off", "everyone"]);
    let checked = ColumnDef::new("mfa_checked")
        .text()
        .not_null()
        .default("off")
        .check(known)
        .take();
    let check_mfa = Step::new()
        .run(Table::alter().table("actions").add_column(checked))
        .run(
            Query::update()
                .table("actions")
                .value("mfa_checked", Expr::col("mfa")),
        )
        .run(Table::alter().table("actions").drop_column("mfa"))
        .run(
            Table::alter()
                .table("actions")
                .rename_column("mfa_checked", "mfa"),
        );
    MigrationList::new(MigrationSet::new(RELEASES))
        .after("0001_target.sql", "move_value", move_value)
        .after("0001_target.sql", "index_target", Step::new().run(&index))
        .after("0002_no_value.sql", "check_mfa", check_mfa)
        .after(
            "0002_no_value.sql",
            "drop_unused",
            Step::new().run(Type::drop().name("unused")),
        )
}

#[tokio::test]
async fn files_and_steps_run_in_one_order_on_a_database_that_is_two_releases_behind() {
    let Some(db) = TestDb::create().await else {
        return;
    };
    // The first release, applied by Toasty's own function, as an app did before dayzero.
    let mut builder = toasty::Db::builder();
    let toasty = builder.connect(&db.config.url).await.unwrap();
    MigrationSet::new(&RELEASES[..1])
        .apply(&toasty)
        .await
        .unwrap();
    let client = db.client().await;
    client
        .batch_execute("INSERT INTO actions VALUES (1, '#a', 'everyone')")
        .await
        .unwrap();

    let plan = whole_list().plan();
    assert_eq!(plan.orm(), Orm::Toasty);
    let applied = plan.run(&db.config).await.unwrap();
    let expected = [
        "0001_target.sql",
        "move_value",
        "index_target",
        "0002_no_value.sql",
        "check_mfa",
        "drop_unused",
    ];
    assert_eq!(applied, expected);
    let row = client
        .query_one("SELECT target, mfa FROM actions", &[])
        .await
        .unwrap();
    assert_eq!(
        (row.get(0), row.get(1)),
        ("#a", "everyone"),
        "the data was kept"
    );
    let refused = client
        .batch_execute("UPDATE actions SET mfa = 'nonsense'")
        .await;
    assert!(refused.is_err(), "the check works");
    assert!(plan.run(&db.config).await.unwrap().is_empty());
}

#[tokio::test]
async fn a_new_database_gets_the_same_tables() {
    let Some(db) = TestDb::create().await else {
        return;
    };
    assert_eq!(whole_list().plan().run(&db.config).await.unwrap().len(), 7);
    let names = "SELECT count(*) FROM __toasty_migrations";
    assert_eq!(count(&db.client().await, names).await, 7);
}

#[tokio::test]
async fn a_text_in_a_step_arrives_as_it_was_written() {
    const TEXT: &str = "it's; \\' DROP TABLE a;\n-- #[toasty::breakpoint]\n\"x\" $1 ?";
    let Some(db) = TestDb::create().await else {
        return;
    };
    let table = Table::create()
        .table("texts")
        .col(ColumnDef::new("text").text())
        .take();
    let step = Step::new().run(&table).run(
        Query::insert()
            .into_table("texts")
            .columns(["text"])
            .values_panic([TEXT.into()]),
    );
    let list = MigrationList::new(MigrationSet::new(&[CREATE_A])).after("0001_a.sql", "text", step);
    list.plan().run(&db.config).await.unwrap();
    let row = db
        .client()
        .await
        .query_one("SELECT text FROM texts", &[])
        .await
        .unwrap();
    assert_eq!(row.get::<_, &str>(0), TEXT);
}

#[tokio::test]
async fn a_failed_file_or_step_names_itself_and_leaves_nothing() {
    let Some(db) = TestDb::create().await else {
        return;
    };
    let broken = Step::new()
        .run(
            Table::alter()
                .table("a")
                .add_column(ColumnDef::new("extra").text()),
        )
        .run(Table::drop().table("missing"));
    let files = MigrationSet::new(&[CREATE_A, CREATE_B]);
    let list = MigrationList::new(files).after("0001_a.sql", "broken_step", broken);
    let error = list.plan().run(&db.config).await.unwrap_err();
    assert!(matches!(&error, DatabaseError::Migration { name, .. } if name == "broken_step"));
    assert!(error.to_string().contains("missing"), "{error}");

    let client = db.client().await;
    assert!(has_table(&client, "a").await && !has_table(&client, "b").await);
    assert!(client.query("SELECT extra FROM a", &[]).await.is_err());
    assert_eq!(files.plan().run(&db.config).await.unwrap(), ["0002_b.sql"]);
}

#[tokio::test]
async fn an_error_shows_no_stored_value() {
    let Some(db) = TestDb::create().await else {
        return;
    };
    let fill =
        "CREATE TABLE people (email TEXT); INSERT INTO people VALUES ('ann@b.c'), ('ann@b.c')";
    db.client().await.batch_execute(fill).await.unwrap();
    let unique = Index::create()
        .name("one_each")
        .table("people")
        .col("email")
        .unique()
        .take();
    let list = MigrationList::new(MigrationSet::new(&[CREATE_A])).after(
        "0001_a.sql",
        "unique_email",
        Step::new().run(&unique),
    );
    let error = list.plan().run(&db.config).await.unwrap_err();
    assert!(error.to_string().contains("one_each"), "{error}");
    assert!(
        !format!("{error} {error:?}").contains("ann@b.c"),
        "{error:?}"
    );
}

#[tokio::test]
async fn a_mistake_in_the_list_is_found_before_anything_runs() {
    let list =
        MigrationList::new(MigrationSet::new(&[CREATE_A])).after("0009.sql", "x", Step::new());
    // Nothing listens there, and it does not matter.
    let config = dayzero::config::DatabaseConfig::new("postgres://127.0.0.1:1/app");
    let error = list.plan().run(&config).await.unwrap_err();
    assert!(matches!(error, DatabaseError::MigrationList(_)), "{error}");
}

#[tokio::test]
async fn an_older_program_starts_on_a_newer_database() {
    let Some(db) = TestDb::create().await else {
        return;
    };
    MigrationSet::new(&[CREATE_A, CREATE_B])
        .plan()
        .run(&db.config)
        .await
        .unwrap();
    let (logs, _guard) = Logs::capture();
    let older = MigrationSet::new(&[CREATE_A]).plan();
    assert!(older.run(&db.config).await.unwrap().is_empty());
    assert!(
        logs.text().contains("a newer version has run before"),
        "{}",
        logs.text()
    );
}
