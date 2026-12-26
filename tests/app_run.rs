//! An app as a program of its own, seen from outside: every command with what it prints and how it
//! ends, and every reason not to start.
#![cfg(all(
    unix,
    feature = "axum",
    feature = "redis",
    feature = "seaorm",
    feature = "postgres"
))]

#[path = "support/clients/mod.rs"]
mod common;
#[path = "support/database/mod.rs"]
mod database;
#[path = "support/program/mod.rs"]
mod program;
#[allow(dead_code, reason = "not every part of it is needed here")]
#[path = "support/server/wire.rs"]
mod wire;

use std::net::SocketAddr;
#[cfg(feature = "metrics")]
use std::time::Duration;

use common::{available, redis_url, unique};
use database::{TestDb, count, has_table};
use dayzero::cache::Cache;
use dayzero::jobs::Attempt;
use dayzero::queue::MemoryQueue;
use dayzero::sea_orm::sea_query::Query;
use dayzero::sea_orm::{ConnectionTrait, DbConn};
use dayzero::server::adapters::{Server, Serving};
#[cfg(feature = "metrics")]
use dayzero::server::middleware::metrics_routes;
use dayzero::{Axum, prelude::*};
use program::{Setup, be_the_program};
use serde_json::Value;
use wire::{Answer, Client, ask};

const GREET: JobName<String> = JobName::new("greet");
#[cfg(feature = "sqs")]
const WAVE: JobName<String> = JobName::new("wave");

/// Not a test of its own: it is the program that the tests below start.
#[test]
fn _program_for_serve_work_migrate_check_help_retry_greet() {
    be_the_program(app);
}

fn app(name: &str) -> App {
    let app = App::new("notes");
    match name {
        "greets" => app
            .server(Axum)
            .routes(Routes::new("/greet").post("/{name}", greet_later, Access::Public))
            .jobs(Jobs::new().on(GREET, greet)),
        #[cfg(feature = "metrics")]
        "shows its metrics" => {
            let metrics = metrics_routes(Access::needs("metrics:read"));
            app.server(Axum)
                .caller(whoever_has_a_token)
                .routes(Routes::new("/greet").post("/{name}", greet_later, Access::Public))
                .routes(Routes::new("/internal").nest(metrics))
                .jobs(Jobs::new().on(GREET, greet))
        }
        "only jobs" => app.jobs(Jobs::new().on(GREET, greet)),
        #[cfg(feature = "sqs")]
        "watches its queue" => {
            let backlog = async || Err(Error::internal("too many jobs wait"));
            app.jobs(Jobs::new().on(GREET, greet))
                .health("queue", backlog)
        }
        #[cfg(feature = "sqs")]
        "has a new job" => app.jobs(Jobs::new().on(GREET, greet).on(WAVE, greet)),
        #[cfg(feature = "actix")]
        "runs on Actix" => app.server(dayzero::Actix),
        "cannot build its client" => app
            .jobs(Jobs::new().on(GREET, greet))
            .provide(async || Err::<u8, _>(Error::start("the price list is empty"))),
        "allows a variable" => app.server(Axum).ignore_variable("NOTES_BUILD_*"),
        "has no settings files" => app.server(Axum).without_settings_files(),
        "has jobs and no settings files" => app
            .without_settings_files()
            .jobs(Jobs::new().on(GREET, greet)),
        // The name `server` belongs to dayzero.
        "takes our section" => app.settings::<String>("server"),
        "has a longer name" => App::new("my-notes").jobs(Jobs::new().on(GREET, greet)),
        "has no licence" => app.on_start(async || {
            Err(Error::start("no licence").with_debug_context("the server said 402"))
        }),
        "has a broken server" => app.server(Broken),
        "has old routes" => app
            .server(Axum.with(old_routes, Access::Public))
            .jobs(Jobs::new().on(GREET, greet)),
        #[cfg(feature = "actix")]
        "has an address twice" => app
            .server(dayzero::Actix.with(health_page, Access::Public))
            .routes(Routes::new("/page").get("/", async || "", Access::Public))
            .jobs(Jobs::new().on(GREET, greet)),
        "wraps its storage" => app.provide(async |inner: Storage| Ok(inner)),
        "brings its storage" => app.provide(async || Ok(Storage::temporary())),
        #[cfg(feature = "otel")]
        "sets up its own log" => {
            tracing_subscriber::fmt().init();
            app
        }
        "watches a service" => app.health("billing", async || {
            Err(Error::internal("the invoices are away"))
        }),
        // It needs no settings for a queue, and its jobs wait in its own.
        "brings a queue" => app
            .provide(async || Ok(Queue::new(MemoryQueue::new())))
            .on_start(async |queue: Queue| queue.send(GREET, "ann".into()).await)
            .jobs(Jobs::new().on(GREET, greet)),
        "keeps notes" => {
            let ask = async |db: DbConn| -> Result<()> { Ok(db.ping().await?) };
            app.server(Axum)
                .migrations(notes::Migrator)
                .routes(Routes::new("/notes").get("/", ask, Access::Public))
        }
        #[cfg(feature = "toasty")]
        "uses both ORMs" => {
            let both = async |_: DbConn, _: dayzero::toasty::Db| "";
            app.server(Axum)
                .models(dayzero::toasty::schema::ModelSet::new())
                .routes(Routes::new("/both").get("/", both, Access::Public))
        }
        "asks for a lot" => {
            let mine = async |_: State<u8>, _: Caller| "";
            app.routes(Routes::new("/files").get("/", async |_: Storage| "", Access::Public))
                .routes(Routes::new("/mine").get("/", mine, Access::SignedIn))
                .jobs(Jobs::new().on(GREET, greet))
                .migrations(notes::Migrator)
        }
        "says what it does" => app
            .migrations(notes::Migrator)
            .provide(async || {
                println!("building its own client");
                Ok(1_u8)
            })
            .on_start(async |db: DbConn| {
                println!("first step, {} notes", count_notes(&db).await?);
                Ok(())
            }),
        "uses a cache" => {
            let look = async |_: Cache, _: DbConn| "";
            app.server(Axum)
                .routes(Routes::new("/look").get("/", look, Access::Public))
        }
        other => panic!("there is no app `{other}`"),
    }
}

async fn old_routes() -> Result<axum::Router> {
    Err(std::io::Error::other("old.json is not there"))?
}

#[cfg(feature = "actix")]
async fn health_page() -> Result<impl Fn(&mut actix_web::web::ServiceConfig) + Clone + Send> {
    use actix_web::web::{ServiceConfig, get};
    Ok(|app: &mut ServiceConfig| {
        app.route("/page", get().to(async || "native"));
    })
}

/// Takes the open port, and cannot use it.
struct Broken;

impl Server for Broken {
    const NAME: &'static str = "Broken";

    async fn serve(self, _: Serving) -> Result<()> {
        Err(std::io::Error::other("no more connections"))?
    }
}

async fn count_notes(db: &DbConn) -> Result<usize> {
    let select = Query::select().column("id").from("notes").to_owned();
    Ok(db.query_all(&select).await?.len())
}

async fn greet_later(queue: Queue, Path(name): Path<String>) -> Result<()> {
    queue.send(GREET, name).await
}

#[cfg(feature = "metrics")]
async fn whoever_has_a_token(token: Token) -> Result<Option<Caller>> {
    Ok(token
        .0
        .map(|name| Caller::new(name).permissions(["metrics:read"])))
}

/// Bob is greeted only when an operator has sent the failed job back.
async fn greet(Job(name): Job<String>, Attempt(attempt): Attempt) -> Result<()> {
    let sent_back = std::env::var("GREET_BOB").is_ok();
    if name == "bob" && !sent_back {
        return Err(Error::not_found("bob"));
    }
    println!("hello {name}, try {attempt}");
    Ok(())
}

mod notes {
    use dayzero::sea_orm_migration::{prelude::*, schema::*};

    pub struct Migrator;

    #[async_trait::async_trait]
    impl MigratorTrait for Migrator {
        fn migrations() -> Vec<Box<dyn MigrationTrait>> {
            vec![Box::new(CreateNotes)]
        }
    }

    struct CreateNotes;

    impl MigrationName for CreateNotes {
        fn name(&self) -> &str {
            "m001_notes"
        }
    }

    #[async_trait::async_trait]
    impl MigrationTrait for CreateNotes {
        async fn up(&self, manager: &SchemaManager) -> std::result::Result<(), DbErr> {
            let table = Table::create()
                .table("notes")
                .col(big_pk_auto("id"))
                .to_owned();
            manager.create_table(table).await
        }
    }
}

async fn get(address: SocketAddr, path: &str) -> Answer {
    Client::connect(address).await.get(path).await
}

async fn post(address: SocketAddr, path: &str) -> Answer {
    let mut client = Client::connect(address).await;
    assert!(client.send(&ask("POST", path, "", b"")).await);
    client.answer(false).await
}

/// An app whose jobs wait in Redis, under a name that no other test uses.
async fn with_redis(app: &str) -> Option<Setup> {
    let there = available("Redis", &redis_url()).await;
    there.then(|| {
        Setup::new(app)
            .var("REDIS_URL", redis_url())
            .var("NOTES_QUEUE_PROVIDER", "redis")
            .var("NOTES_QUEUE_KEY_PREFIX", unique("app-run"))
    })
}

#[track_caller]
fn assert_contains(text: &str, expected: &[&str]) {
    for part in expected {
        assert!(text.contains(part), "missing: {part}\nin: {text}");
    }
}

#[tokio::test]
async fn help_lists_the_commands_and_needs_no_settings() {
    let ended = Setup::new("greets").run(&["help"]).await;
    assert_eq!((ended.code, ended.err.as_str()), (Some(0), ""));
    let commands = ["serve", "work", "migrate", "check", "retry <job>"];
    assert_contains(&ended.out, &commands);
}

#[tokio::test]
async fn a_misspelt_command_starts_nothing_and_lists_the_right_ones() {
    for (words, expected) in [
        (&["serv"][..], "there is no command `serv`"),
        (&["serve", "work"][..], "expected one command"),
        (&["retry"][..], "needs the name of a job"),
    ] {
        let ended = Setup::new("greets").run(words).await;
        assert_eq!((ended.code, ended.out.as_str()), (Some(1), ""), "{words:?}");
        assert_contains(&ended.err, &[expected, "migrate"]);
    }
}

#[tokio::test]
async fn without_a_command_one_program_takes_requests_and_runs_the_jobs() {
    let setup = Setup::new("greets").var("NOTES_QUEUE_PROVIDER", "memory");
    let mut program = setup.start(&[]);
    let address = program.address().await;
    assert_eq!(post(address, "/greet/ann").await.status, Some(200));
    program.line("hello ann, try 1").await;
    let health = get(address, "/health").await.body;
    let health: Value = serde_json::from_str(&health).unwrap();
    assert_eq!(health["services"]["queue"], "ok");
    let ended = program.stopped().await;
    assert_eq!((ended.code, ended.err.as_str()), (Some(0), ""));
}

#[tokio::test]
async fn one_copy_serves_and_another_works_without_a_web_framework() {
    let Some(setup) = with_redis("greets").await else {
        return;
    };
    let mut serves = setup.start(&["serve"]);
    let address = serves.address().await;
    assert_eq!(post(address, "/greet/ann").await.status, Some(200));

    let mut works = setup.start(&["work"]);
    let health = works.address().await;
    works.line("hello ann").await;
    assert_eq!(get(health, "/health").await.status, Some(200));
    assert_eq!(get(health, "/health/ready").await.status, Some(200));
    assert_eq!(post(health, "/greet/eve").await.status, Some(404));

    let (serves, works) = tokio::join!(serves.stopped(), works.stopped());
    assert_eq!((serves.code, works.code), (Some(0), Some(0)));
    assert!(!serves.out.contains("waiting for jobs"), "{}", serves.out);
    assert_contains(&works.out, &["no web framework"]);
}

/// A failed job is counted in the copy that ran it, so no other copy can show it.
#[cfg(feature = "metrics")]
#[tokio::test]
async fn a_copy_that_only_works_shows_its_metrics_to_whoever_may_read_them() {
    let Some(setup) = with_redis("shows its metrics").await else {
        return;
    };
    let setup = setup.var("NOTES_JOBS_TRIES", 1);
    let mut serves = setup.start(&["serve"]);
    post(serves.address().await, "/greet/bob").await;
    let mut works = setup.start(&["work"]);
    let address = works.address().await;
    works.line("failed for the last time").await;

    let refused = get(address, "/internal/metrics").await;
    assert_eq!(refused.status, Some(401), "{}", refused.body);
    let read = ask(
        "GET",
        "/internal/metrics",
        "authorization: Bearer ann\r\n",
        b"",
    );
    // It is counted right after the line in the log.
    let shown = async {
        loop {
            let mut client = Client::connect(address).await;
            assert!(client.send(&read).await);
            let answer = client.answer(false).await;
            assert_eq!(answer.status, Some(200), "{}", answer.body);
            if answer.body.contains(r#"jobs_failed_total{job="greet"} 1"#) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    let shown = tokio::time::timeout(Duration::from_secs(10), shown).await;
    shown.expect("the failed job is not counted");
    // It still takes no other request.
    assert_eq!(post(address, "/greet/eve").await.status, Some(404));
}

#[tokio::test]
async fn an_app_with_nothing_but_jobs_names_no_web_framework() {
    let setup = Setup::new("only jobs").var("NOTES_QUEUE_PROVIDER", "memory");
    let mut program = setup.start(&[]);
    let address = program.address().await;
    assert_eq!(get(address, "/health/ready").await.status, Some(200));
    assert_eq!(program.stopped().await.code, Some(0));
}

#[tokio::test]
async fn jobs_wait_in_the_queue_that_the_app_brings() {
    let mut program = Setup::new("brings a queue").start(&[]);
    program.line("hello ann, try 1").await;
    let address = program.address().await;
    let health = get(address, "/health").await.body;
    assert!(health.contains(r#""queue":"ok""#), "{health}");
    assert_eq!(program.stopped().await.code, Some(0));
}

#[tokio::test]
async fn migrate_changes_the_tables_and_ends() {
    let Some(db) = TestDb::create().await else {
        return;
    };
    let setup = Setup::new("keeps notes").var("DATABASE_URL", &db.config.url);
    let first = setup.run(&["migrate"]).await;
    assert_eq!(first.code, Some(0), "{first:?}");
    assert_contains(&first.out, &["ran the migration m001_notes"]);
    assert!(has_table(&db.client().await, "notes").await);
    let second = setup.run(&["migrate"]).await;
    assert_eq!(second.code, Some(0));
    assert_contains(&second.out, &["no migration was waiting"]);

    let without = Setup::new("greets").run(&["migrate"]).await;
    assert_eq!(without.code, Some(1));
    assert_contains(&without.err, &["`App::migrations`", "`database`"]);
}

/// Every service is asked and every own client is built before the tables change, so a copy that
/// cannot start changes nothing. What reads a table comes after.
#[tokio::test]
async fn the_order_is_own_clients_then_migrations_then_first_steps() {
    let Some(db) = TestDb::create().await else {
        return;
    };
    let setup = Setup::new("says what it does").var("DATABASE_URL", &db.config.url);
    let mut program = setup.start(&[]);
    program.address().await;
    let out = program.stopped().await.out;
    let at = |text| {
        out.find(text)
            .unwrap_or_else(|| panic!("no `{text}` in:\n{out}"))
    };
    assert!(
        at("building its own client") < at("the database is up to date"),
        "{out}"
    );
    assert!(
        at("the database is up to date") < at("first step, 0 notes"),
        "{out}"
    );
}

/// A start runs the migrations too, and `check` leaves the tables alone.
#[tokio::test]
async fn check_asks_every_service_and_changes_nothing() {
    let Some(db) = TestDb::create().await else {
        return;
    };
    let setup = Setup::new("keeps notes").var("DATABASE_URL", &db.config.url);
    let good = setup.run(&["check"]).await;
    assert_eq!(good.code, Some(0), "{good:?}");
    assert_contains(&good.out, &["database: ok"]);
    assert!(!has_table(&db.client().await, "notes").await);

    let mut program = setup.start(&["serve"]);
    let address = program.address().await;
    assert_eq!(get(address, "/notes").await.status, Some(200));
    assert_eq!(
        count(&db.client().await, "SELECT count(*) FROM notes").await,
        0
    );
    assert_eq!(program.stopped().await.code, Some(0));
}

/// Also a service that the app would start without: before a release one wants to know.
#[tokio::test]
async fn check_reports_each_service_and_fails_if_one_does_not_answer() {
    if !available("Redis", &redis_url()).await {
        return;
    }
    let setup = Setup::new("uses a cache")
        .var("REDIS_URL", redis_url())
        .var("NOTES_CACHE_PROVIDER", "redis")
        .var(
            "NOTES_DATABASE_URL",
            "postgres://ann:hunter2@127.0.0.1:1/notes",
        )
        .var("NOTES_DATABASE_REQUIRED", "false");
    let ended = setup.run(&["check"]).await;
    assert_eq!(ended.code, Some(1));
    assert_contains(&ended.out, &["cache: ok", "database: "]);
    assert_contains(&ended.err, &["not ready: database"]);
    assert!(!format!("{ended:?}").contains("hunter2"), "{ended:?}");
}

/// The error ends the check, and the services before it still say how they are.
#[tokio::test]
async fn check_reports_the_services_also_when_an_own_client_cannot_be_built() {
    let setup = Setup::new("cannot build its client").var("NOTES_QUEUE_PROVIDER", "memory");
    let ended = setup.run(&["check"]).await;
    assert_eq!(ended.code, Some(1));
    assert_contains(&ended.out, &["queue: ok"]);
    assert_contains(&ended.err, &["the price list is empty"]);
}

/// Whoever asks sees the cause, and not what a caller of the app would see.
#[tokio::test]
async fn check_says_why_a_service_of_the_app_failed() {
    let ended = Setup::new("watches a service").run(&["check"]).await;
    assert_eq!(ended.code, Some(1));
    assert_contains(&ended.out, &["billing: the invoices are away"]);
}

#[tokio::test]
async fn retry_sends_the_failed_jobs_of_one_name_back() {
    let Some(setup) = with_redis("greets").await else {
        return;
    };
    let setup = setup.var("NOTES_JOBS_TRIES", 1);
    let mut program = setup.start(&[]);
    let address = program.address().await;
    post(address, "/greet/bob").await;
    program.line("failed for the last time").await;
    program.stopped().await;

    let unknown = setup.run(&["retry", "gret"]).await;
    assert_eq!(unknown.code, Some(1));
    assert_contains(&unknown.err, &["no job `gret`", "greet"]);
    let sent = setup.run(&["retry", "greet"]).await;
    assert_eq!(sent.code, Some(0), "{sent:?}");
    assert_contains(&sent.out, &["1 failed job of `greet`"]);

    let mut works = setup.var("GREET_BOB", "yes").start(&["work"]);
    works.line("hello bob, try 1").await;
    works.stopped().await;
}

/// What the app builds its own storage from is still in use.
#[tokio::test]
async fn production_takes_no_files_on_disk_unless_the_app_replaces_them() {
    let on_disk = |app| {
        Setup::new(app)
            .file("production.yaml", "")
            .var("NOTES_ENV", "production")
            .var("NOTES_STORAGE_PROVIDER", "disk")
            .var("NOTES_STORAGE_PATH", ".")
    };
    let ended = on_disk("wraps its storage").run(&["check"]).await;
    assert_eq!(ended.code, Some(1), "{ended:?}");
    assert_contains(&ended.err, &["`storage` chooses files on disk"]);

    let ended = on_disk("brings its storage").run(&["check"]).await;
    assert_eq!(ended.code, Some(0), "{ended:?}");
    // It takes the place of the main one only.
    let second = on_disk("brings its storage")
        .var("NOTES_STORAGE_NAMED_AVATARS_PROVIDER", "disk")
        .var("NOTES_STORAGE_NAMED_AVATARS_PATH", ".");
    let ended = second.run(&["check"]).await;
    let expected = "`storage.named.avatars` chooses files on disk";
    assert_contains(&ended.err, &[expected]);
}

/// A second copy on the same machine must not run jobs that nobody expects there.
#[tokio::test]
async fn a_port_in_use_is_a_clear_error_and_starts_no_job() {
    let taken = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = taken.local_addr().unwrap().port();
    let Some(setup) = with_redis("greets").await else {
        return;
    };
    let setup = setup.var("NOTES_SERVER_PORT", port);
    for command in [&[][..], &["serve"], &["work"]] {
        let ended = setup.run(command).await;
        assert_eq!(ended.code, Some(1), "{command:?}");
        assert!(!ended.out.contains("waiting for jobs"), "{}", ended.out);
        let port = format!("127.0.0.1:{port}");
        assert_contains(&ended.err, &[&port, "in use", "`server.port`"]);
    }
}

#[tokio::test]
async fn a_host_that_cannot_be_opened_is_named_with_its_setting() {
    // An address of nobody, kept free for documentation.
    let setup = Setup::new("greets").var("NOTES_SERVER_HOST", "192.0.2.1");
    let ended = setup.var("NOTES_QUEUE_PROVIDER", "memory").run(&[]).await;
    assert_eq!(ended.code, Some(1));
    assert_contains(&ended.err, &["192.0.2.1:0", "`server.host`"]);
}

/// Such a time means "no limit" for the rest of the app too. It must not end every connection,
/// those of the health check among them.
#[tokio::test]
async fn a_wait_for_requests_that_is_too_long_for_the_clock_has_no_end() {
    let mut apps = vec!["allows a variable", "only jobs"];
    if cfg!(feature = "actix") {
        apps.push("runs on Actix");
    }
    for app in apps {
        let setup = Setup::new(app)
            .var("NOTES_QUEUE_PROVIDER", "memory")
            .var("NOTES_SERVER_HEADER_TIMEOUT_SECS", u64::MAX);
        let mut program = setup.start(&[]);
        let address = program.address().await;
        let mut client = Client::connect(address).await;
        for _ in 0..2 {
            assert_eq!(client.get("/health").await.status, Some(200), "{app}");
        }
        drop(client);
        let ended = program.stopped().await;
        assert_eq!((ended.code, ended.err.as_str()), (Some(0), ""), "{app}");
    }
}

/// The setting says that the app starts without its database, and migrations cannot.
#[tokio::test]
async fn migrations_that_cannot_reach_a_database_that_is_not_required_say_what_stopped_the_start() {
    let setup = Setup::new("keeps notes")
        .var("DATABASE_URL", "postgres://ann:hunter2@127.0.0.1:1/notes")
        .var("NOTES_DATABASE_REQUIRED", "false")
        .var("NOTES_DATABASE_CONNECT_TIMEOUT_SECS", 1);
    for words in [&[][..], &["migrate"]] {
        let ended = setup.run(words).await;
        assert_eq!(ended.code, Some(1));
        let expected = ["127.0.0.1:1", "migrations", "`database.required`"];
        assert_contains(&ended.err, &expected);
        assert!(!format!("{ended:?}").contains("hunter2"), "{ended:?}");
    }
}

#[tokio::test]
async fn everything_that_is_missing_is_named_at_once() {
    let ended = Setup::new("asks for a lot").run(&[]).await;
    assert_eq!(ended.code, Some(1));
    let expected = [
        "route GET /files needs `Storage`, but the settings have no section `storage`",
        "route GET /mine asks for `State<u8>`",
        "route GET /mine has to know who is calling",
        "job `greet` needs `Queue`, but the settings have no section `queue`",
        "add `App::server`",
        "no section `database`",
        // Often the reason for all of it: the program was started somewhere else.
        "There is no folder ",
        "/config",
    ];
    assert_contains(&ended.err, &expected);

    let setup = Setup::new("greets").file(
        "base.yaml",
        "queue:\n  provider: rediss\nserver:\n  prt: 1\n",
    );
    let ended = setup.run(&["serve"]).await;
    let expected = ["queue.provider", "config/base.yaml:2", "server.prt", "port"];
    assert_contains(&ended.err, &expected);
}

/// An app whose jobs wait in SQS, in queues whose names start with the text that comes with it.
#[cfg(feature = "sqs")]
async fn with_sqs(app: &str) -> Option<(Setup, String)> {
    let (endpoint, key_prefix) = (common::aws_endpoint(), unique("app-run"));
    if !available("SQS", &endpoint).await {
        return None;
    }
    let setup = Setup::new(app)
        .var("NOTES_QUEUE_PROVIDER", "sqs")
        .var("NOTES_QUEUE_KEY_PREFIX", &key_prefix)
        .var("NOTES_AWS_ENDPOINT", endpoint)
        .var("NOTES_AWS_REGION", "us-east-1")
        .var("NOTES_AWS_ACCESS_KEY", "test")
        .var("NOTES_AWS_SECRET_KEY", "test");
    Some((setup, key_prefix))
}

/// A release that asks beforehand must not find out from the start itself.
#[cfg(feature = "sqs")]
#[tokio::test]
async fn check_names_the_queues_that_somebody_has_to_create() {
    let Some((setup, key_prefix)) = with_sqs("only jobs").await else {
        return;
    };
    let ended = setup.run(&["check"]).await;
    assert_eq!(ended.code, Some(1), "{ended:?}");
    let missing = format!("{key_prefix}-greet, {key_prefix}-greet-dlq");
    assert_contains(&ended.out, &["do not exist", &missing]);
    // The queue answers, but a second line that says so would belong to nothing.
    assert_eq!(ended.out.matches("queue: ").count(), 1, "{}", ended.out);
}

/// A check of the app's own can have any name, and says nothing about the queues of the jobs.
#[cfg(feature = "sqs")]
#[tokio::test]
async fn a_check_that_is_called_queue_does_not_hide_that_queues_are_missing() {
    let Some((setup, key_prefix)) = with_sqs("watches its queue").await else {
        return;
    };
    let missing = format!("do not exist, create them first: {key_prefix}-greet");
    let ended = setup.run(&["check"]).await;
    assert_contains(&ended.out, &["queue: too many jobs wait", &missing]);
    assert_contains(&ended.err, &["not ready: queue. "]);
    // The app can go on without its own check, but not without the queues.
    let ended = setup.run(&["work"]).await;
    assert_eq!(ended.code, Some(1), "{ended:?}");
    assert_contains(&ended.err, &[&missing]);
}

/// SQS refuses every request for a job then. The app would say that all is well, and run nothing.
#[cfg(feature = "sqs")]
#[tokio::test]
async fn a_lease_that_sqs_does_not_take_stops_the_start() {
    let Some((setup, _)) = with_sqs("only jobs").await else {
        return;
    };
    let setup = setup.var("NOTES_JOBS_LEASE_SECS", 43_201);
    for words in [&[][..], &["check"]] {
        let ended = setup.run(words).await;
        assert_eq!(ended.code, Some(1), "{ended:?}");
        assert_contains(&ended.err, &["`jobs.lease_secs` is 43201", "at most 43200"]);
    }
    // This one is fine, so the check gets as far as looking for the queues.
    let ended = setup.var("NOTES_JOBS_LEASE_SECS", 43_200);
    let ended = ended.run(&["check"]).await;
    assert_contains(&ended.out, &["do not exist"]);

    // Only SQS has such a limit, and these jobs wait in the app's own queue.
    let (own, _) = with_sqs("brings a queue").await.unwrap();
    let own = own.var("NOTES_JOBS_LEASE_SECS", 43_201);
    let ended = own.run(&["check"]).await;
    assert_eq!(ended.code, Some(0), "{ended:?}");
    let memory = Setup::new("only jobs")
        .var("NOTES_QUEUE_PROVIDER", "memory")
        .var("NOTES_JOBS_LEASE_SECS", 86_400);
    assert_eq!(memory.run(&["check"]).await.code, Some(0));
}

/// An operator who sends old jobs back cannot wait for the queues of a job that came with this
/// release.
#[cfg(feature = "sqs")]
#[tokio::test]
async fn retry_needs_no_queue_but_those_of_its_own_job() {
    use aws_sdk_sqs::config::{BehaviorVersion, Credentials, Region};

    let Some((setup, key_prefix)) = with_sqs("has a new job").await else {
        return;
    };
    let config = aws_sdk_sqs::Config::builder()
        .behavior_version(BehaviorVersion::latest())
        .region(Region::new("us-east-1"))
        .endpoint_url(common::aws_endpoint())
        .credentials_provider(Credentials::new("test", "test", None, None, "test"))
        .build();
    let client = aws_sdk_sqs::Client::from_conf(config);
    for name in ["greet", "greet-dlq"] {
        let name = format!("{key_prefix}-{name}");
        client.create_queue().queue_name(name).send().await.unwrap();
    }
    let ended = setup.run(&["retry", "greet"]).await;
    assert_eq!(ended.code, Some(0), "{ended:?}");
    assert_contains(&ended.out, &["0 failed jobs of `greet`"]);

    let ended = setup.run(&["retry", "wave"]).await;
    let missing = format!("do not exist, create them first: {key_prefix}-wave-dlq");
    assert_contains(&ended.err, &["the failed jobs of `wave`", &missing]);
}

/// The same reason twice would look like two services.
#[tokio::test]
async fn check_names_a_queue_that_does_not_answer_once() {
    let setup = Setup::new("only jobs")
        .var("REDIS_URL", "redis://127.0.0.1:1")
        .var("NOTES_QUEUE_PROVIDER", "redis")
        .var("NOTES_QUEUE_REQUIRED", "false");
    let ended = setup.run(&["check"]).await;
    assert_contains(&ended.err, &["not ready: queue. "]);
    assert_eq!(ended.out.matches("queue: ").count(), 1, "{}", ended.out);
}

/// The pools of both ORMs are called `database`.
#[cfg(feature = "toasty")]
#[tokio::test]
async fn check_names_the_database_of_both_orms_once() {
    let away = "postgres://ann@127.0.0.1:1/notes";
    let setup = Setup::new("uses both ORMs")
        .var("NOTES_DATABASE_REQUIRED", "false")
        .var("NOTES_DATABASE_CONNECT_TIMEOUT_SECS", 1);
    let ended = setup.var("DATABASE_URL", away).run(&["check"]).await;
    assert_contains(&ended.err, &["not ready: database. "]);

    let Some(db) = TestDb::create().await else {
        return;
    };
    let setup = Setup::new("uses both ORMs").var("DATABASE_URL", &db.config.url);
    let ended = setup.run(&["check"]).await;
    assert_eq!(ended.code, Some(0), "{ended:?}");
    assert_eq!(ended.out.matches("database: ").count(), 1, "{}", ended.out);
}

#[tokio::test]
async fn every_needed_service_that_does_not_answer_is_named_at_once() {
    let setup = Setup::new("uses a cache")
        .var(
            "NOTES_DATABASE_URL",
            "postgres://ann:hunter2@127.0.0.1:1/notes",
        )
        .var("NOTES_DATABASE_CONNECT_TIMEOUT_SECS", 1)
        .var("REDIS_URL", "redis://:hunter3@127.0.0.1:2")
        .var("NOTES_CACHE_PROVIDER", "redis")
        .var("NOTES_LOG_LEVEL", "trace");
    let ended = setup.run(&["serve"]).await;
    assert_eq!(ended.code, Some(1));
    let expected = [
        "database: ",
        "127.0.0.1:1",
        "cache: ",
        "127.0.0.1:2",
        // What to do if the app could go on without it.
        "`required: false`",
    ];
    assert_contains(&ended.err, &expected);
    let printed = format!("{ended:?}");
    assert!(!printed.contains("hunter"), "{printed}");
}

#[tokio::test]
async fn production_takes_no_queue_in_memory_and_neither_do_separate_roles() {
    let memory = "queue:\n  provider: memory\n";
    let setup = |environment| {
        Setup::new("greets")
            .file("base.yaml", memory)
            .file("production.yaml", "")
            .var("NOTES_ENV", environment)
    };
    // Without a name the rules of production count.
    for environment in ["production", ""] {
        let ended = setup(environment).run(&[]).await;
        assert_eq!(ended.code, Some(1));
        let expected = ["`queue` chooses a queue in memory", "Production"];
        assert_contains(&ended.err, &expected);
    }
    for words in [&["serve"][..], &["work"], &["retry", "greet"]] {
        let ended = setup("development").run(words).await;
        assert_eq!(ended.code, Some(1), "{words:?}");
        assert_contains(&ended.err, &["a queue in memory"]);
    }
}

#[tokio::test]
async fn with_json_logs_every_line_is_json_also_the_reason_not_to_start() {
    let setup = Setup::new("greets")
        .file("base.yaml", "log:\n  format: json\n")
        .var("NOTES_QUEUE_PROVIDER", "memory");
    let mut program = setup.start(&[]);
    program.address().await;
    let ended = program.stopped().await;
    let lines = ended.out.lines().map(serde_json::from_str::<Value>);
    assert!(lines.count() > 2);
    for line in ended.out.lines() {
        assert!(serde_json::from_str::<Value>(line).is_ok(), "{line}");
    }

    let taken = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = taken.local_addr().unwrap().port();
    // One reason that shows once the logs run, one in the settings themselves, and those that
    // keep the logs from starting.
    for (name, value, expected) in [
        ("NOTES_SERVER_PORT", port.to_string(), "`server.port`"),
        ("NOTES_JOBS_TRIES", "many".to_owned(), "jobs.tries"),
        ("NOTES_LOG_LEVEL", "loud".to_owned(), "log.level"),
        ("RUST_LOG", "info,=x=".to_owned(), "RUST_LOG"),
        #[cfg(feature = "otel")]
        ("NOTES_OTEL_ENDPOINT", "here:4318".to_owned(), "otel"),
        #[cfg(feature = "otel")]
        ("NOTES_OTEL_HEADERS", "hunter2".to_owned(), "otel"),
        #[cfg(feature = "otel")]
        ("NOTES_OTEL_LEVEL", "loud".to_owned(), "otel.level"),
    ] {
        let setup = Setup::new("greets")
            .file("base.yaml", "log:\n  format: json\n")
            .var("NOTES_QUEUE_PROVIDER", "memory")
            .var(name, value);
        let ended = setup.run(&[]).await;
        assert_eq!(ended.code, Some(1));
        let errors = ended.out.lines().filter(|line| line.contains("ERROR"));
        let [line] = errors.collect::<Vec<_>>()[..] else {
            panic!("not one line with the error: {ended:?}");
        };
        assert!(serde_json::from_str::<Value>(line).is_ok(), "{line}");
        assert_contains(line, &[expected]);
        assert!(!format!("{ended:?}").contains("hunter2"), "{ended:?}");
    }

    // A level that cannot be used hides no other mistake, and a person gets no JSON.
    let both = |format: &str| {
        Setup::new("greets")
            .var("NOTES_LOG_FORMAT", format)
            .var("NOTES_LOG_LEVEL", "loud")
            .var("NOTES_JOBS_TRIES", "many")
    };
    let ended = both("json").run(&[]).await;
    assert_contains(&ended.out, &["the app stops", "jobs.tries"]);
    let ended = both("pretty").run(&[]).await;
    assert_eq!((ended.code, ended.out.as_str()), (Some(1), ""));
}

/// A log collector wants JSON, and a person does not. Nobody should have to remember that.
#[tokio::test]
async fn without_a_format_the_logs_are_json_in_production_and_readable_in_development() {
    let is_json = |line: &str| serde_json::from_str::<Value>(line).is_ok();
    // The environment, `log.format` in its file, the variable, and whether the lines are JSON.
    for (environment, file, variable, json) in [
        ("production", "", "", true),
        ("staging", "", "", true),
        ("", "", "", true),
        ("development", "", "", false),
        ("test", "", "", false),
        ("production", "log: {format: pretty}", "", false),
        ("production", "", "pretty", false),
        ("development", "log: {format: json}", "", true),
        ("development", "", "json", true),
    ] {
        let setup = Setup::new("allows a variable")
            .file(&format!("{environment}.yaml"), file)
            .var("NOTES_ENV", environment)
            .var("NOTES_LOG_FORMAT", variable)
            .var("NOTES_SERVER_DRAIN_SECS", 0);
        let case = format!("`{environment}` `{file}` `{variable}`");
        let mut program = setup.start(&[]);
        program.address().await;
        let ended = program.stopped().await;
        assert_eq!((ended.code, ended.err.as_str()), (Some(0), ""), "{case}");
        assert!(ended.out.lines().count() > 1, "{case}: {}", ended.out);
        for line in ended.out.lines() {
            assert_eq!(is_json(line), json, "{case}: {line}");
        }
    }
}

/// The collector has to understand this line as well, whatever went wrong before the logs ran.
#[tokio::test]
async fn without_a_format_the_reason_not_to_start_is_json_in_production() {
    let taken = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = taken.local_addr().unwrap().port().to_string();
    let usual = "allows a variable";
    for (app, file, (name, value), expected) in [
        // Found once the logs run, when they start, and in the settings.
        (usual, "", ("NOTES_SERVER_PORT", &*port), "`server.port`"),
        (usual, "", ("NOTES_LOG_LEVEL", "loud"), "log.level"),
        (usual, "", ("NOTES_JOBS_TRIES", "many"), "jobs.tries"),
        // Here nothing says what the format is, or only half of it can be read.
        (usual, "", ("NOTES_LOG_FORMAT", "xml"), "log.format"),
        (usual, "log: loud", ("", ""), "`log`"),
        (usual, "log: {", ("", ""), "production.yaml"),
        (usual, "", ("NOTES_ENV", "prodcution"), "prodcution.yaml"),
        ("takes our section", "", ("", ""), "`server` belongs"),
    ] {
        let setup = |environment: &str| {
            let setup = Setup::new(app).file(&format!("{environment}.yaml"), file);
            let setup = setup.var("NOTES_ENV", environment);
            match name {
                "" => setup,
                name => setup.var(name, value),
            }
        };
        let ended = setup("production").run(&[]).await;
        assert_eq!(ended.code, Some(1), "{ended:?}");
        let errors = ended.out.lines().filter(|line| line.contains("ERROR"));
        let [line] = errors.collect::<Vec<_>>()[..] else {
            panic!("not one line with the error: {ended:?}");
        };
        let line = serde_json::from_str::<Value>(line).unwrap();
        assert_contains(&line.to_string(), &["the app stops", expected]);
        // `main` still prints it for a person.
        assert!(ended.err.starts_with("Error: "), "{ended:?}");
        assert_contains(&ended.err, &[expected]);

        // On a developer's machine, and for somebody who asks for it, that is all.
        if name == "NOTES_ENV" {
            continue;
        }
        let ended = setup("development").run(&[]).await;
        assert!(!ended.out.contains("the app stops"), "{ended:?}");
        if name != "NOTES_LOG_FORMAT" && file.is_empty() {
            let pretty = setup("production").var("NOTES_LOG_FORMAT", "pretty");
            let ended = pretty.run(&[]).await;
            assert_eq!(ended.code, Some(1), "{ended:?}");
            assert!(!ended.out.contains("the app stops"), "{ended:?}");
        }
    }
}

/// Many deployments set the variable, because other programs read it too.
#[tokio::test]
async fn an_app_without_settings_files_starts_in_every_environment() {
    for environment in ["production", "staging", "prodcution", "", "development"] {
        let setup = Setup::new("has no settings files")
            // It would stop the start if it was read.
            .file("base.yaml", "server: {")
            .var("NOTES_ENV", environment)
            .var("NOTES_SERVER_DRAIN_SECS", 0);
        let mut program = setup.start(&[]);
        program.address().await;
        let ended = program.stopped().await;
        assert_eq!((ended.code, ended.err.as_str()), (Some(0), ""));
        let ended = setup.run(&["check"]).await;
        assert_eq!(ended.code, Some(0), "{ended:?}");
    }

    // Any other app may have a misspelt name there, and learns how to say that it has not.
    let ended = Setup::new("allows a variable")
        .var("NOTES_ENV", "prodcution")
        .run(&[])
        .await;
    assert_eq!(ended.code, Some(1));
    let expected = [
        "the environment `prodcution` needs a file config/prodcution.yaml",
        "`App::without_settings_files`",
    ];
    assert_contains(&ended.err, &expected);
}

/// The rules of production still count, and nobody is sent to a file that the app never reads.
#[tokio::test]
async fn an_app_without_settings_files_is_refused_without_a_word_about_files() {
    let app = "has jobs and no settings files";
    for environment in ["production", "prodcution", "developement", ""] {
        let setup = Setup::new(app).var("NOTES_ENV", environment);
        let missing = setup.run(&[]).await;
        assert_contains(&missing.err, &["no section `queue`"]);
        let incomplete = Setup::new(app).var("NOTES_ENV", environment);
        let incomplete = incomplete.var("NOTES_STORAGE_PROVIDER", "s3");
        let incomplete = incomplete.run(&[]).await;
        let hint = "missing setting `storage.bucket`: set NOTES_STORAGE_BUCKET\n";
        assert_contains(&incomplete.err, &[hint]);
        let in_memory = setup.var("NOTES_QUEUE_PROVIDER", "memory").run(&[]).await;
        assert_contains(&in_memory.err, &["`queue` chooses a queue in memory"]);
        // Only this mistake would be none in development.
        for (ended, is_a_rule) in [(missing, false), (incomplete, false), (in_memory, true)] {
            assert_eq!(ended.code, Some(1));
            let named = format!(
                "The environment is `{environment}`: only `development` and `test` have other rules"
            );
            let is_named = is_a_rule && !["production", ""].contains(&environment);
            assert_eq!(ended.err.contains(&named), is_named, "{}", ended.err);
            for word in ["yaml", "folder", "settings file"] {
                assert!(!ended.err.contains(word), "{word}: {}", ended.err);
            }
            let unnamed = "No environment was named, so the rules of production apply. On your own \
                           machine, set NOTES_ENV=development. The file `.env` ";
            assert_eq!(ended.err.contains(unnamed), environment.is_empty());
        }
    }
}

/// Such as the number of the build, which many build servers hand over.
#[tokio::test]
async fn a_variable_that_is_no_setting_is_refused_unless_the_app_allows_it() {
    let run = async |app: &str| {
        let setup = Setup::new(app).var("NOTES_QUEUE_PROVIDER", "memory");
        setup.var("NOTES_BUILD_SHA", "abc").run(&["check"]).await
    };
    let refused = run("greets").await;
    assert_eq!(refused.code, Some(1));
    assert_contains(&refused.err, &["NOTES_BUILD_SHA", "`App::ignore_variable`"]);
    let allowed = run("allows a variable").await;
    assert_eq!(allowed.code, Some(0), "{allowed:?}");
}

/// The guide of the starter tells a new developer to copy its example. The tests can also be built
/// with `--release`, as an app on a server is: then a file that was left behind changes nothing.
#[tokio::test]
async fn only_a_debug_build_reads_the_file_with_variables_beside_the_settings() {
    const EXAMPLE: &str = include_str!("../examples/starter/.env.example");
    let check = async |dotenv: &str, provider: &str| {
        let setup = Setup::new("greets").file("development.yaml", "queue: {provider: redis}\n");
        std::fs::write(setup.folder.path().join(".env"), dotenv).unwrap();
        // A blank variable is as good as none.
        let setup = setup.var("NOTES_ENV", "");
        setup
            .var("NOTES_QUEUE_PROVIDER", provider)
            .run(&["check"])
            .await
    };
    let example = check(EXAMPLE, "memory").await;
    let other = check(&format!("{EXAMPLE}\nNOTES_QUEUE_PROVIDER=memory\n"), "").await;
    let both = check(&format!("{EXAMPLE}\nNOTES_QUEUE_PROVIDER=sqs\n"), "memory").await;
    let broken = check("NOTES_ENV=development\nNOTES_REDIS_URL hunter2\n", "memory").await;
    let hidden = check("NOTES_REDIS_URL hunter2\nNOTES_ENV=development\n", "memory").await;
    if cfg!(debug_assertions) {
        for ended in [&example, &other, &both] {
            assert_eq!(ended.code, Some(0), "{ended:?}");
        }
        let place = ".env: cannot parse the line after NOTES_ENV";
        assert_contains(&broken.err, &[place]);
        // Its name is in the file, so nobody is told to put it there.
        assert_contains(&hidden.err, &[".env: cannot parse the first line"]);
        assert!(!hidden.err.contains("No environment"), "{hidden:?}");
    } else {
        for ended in [&example, &other, &both] {
            assert_contains(
                &ended.err,
                &["No environment was named", "`.env` does not count"],
            );
        }
        assert!(!broken.err.contains("cannot parse"), "{broken:?}");
    }
    for ended in [broken, hidden] {
        assert_eq!(ended.code, Some(1));
        assert!(!ended.err.contains("hunter2"), "{ended:?}");
    }
}

/// Without a name the rules of production apply, and the file of the developer's machine is not
/// read. That explains most of what a newcomer sees.
#[tokio::test]
async fn a_refused_start_says_that_no_environment_was_named() {
    let setup = |app: &str| {
        Setup::new(app)
            .file("base.yaml", "log:\n  level: info\n")
            .file("development.yaml", "queue:\n  provider: memory\n")
            .file("production.yaml", "")
    };
    let hint = |variable: &str| {
        format!(
            "No environment was named, so the rules of production apply, and no file such as \
             `development.yaml` is read. On your own machine, set {variable}=development. The \
             file `.env` {}",
            match cfg!(debug_assertions) {
                true => "can hold it",
                false => "does not count, because this build is not a debug build",
            }
        )
    };
    // Something is missing, a setting cannot be read, and there is nothing to migrate.
    let unnamed = setup("greets").var("NOTES_ENV", "");
    let missing = unnamed.run(&[]).await;
    assert_contains(&missing.err, &["no section `queue`", &hint("NOTES_ENV")]);
    let migrates = unnamed.run(&["migrate"]).await;
    assert_contains(&migrates.err, &["`database`", &hint("NOTES_ENV")]);
    let unreadable = unnamed.var("NOTES_SERVER_PORT", "http").run(&[]).await;
    assert_contains(&unreadable.err, &["server.port", &hint("NOTES_ENV")]);
    // This one is only found when the log starts.
    let log = setup("greets").var("NOTES_ENV", "");
    let log = log.var("NOTES_LOG_LEVEL", "loud").run(&[]).await;
    assert_contains(&log.err, &["log.level", &hint("NOTES_ENV")]);
    let longer = setup("has a longer name").run(&[]).await;
    assert_contains(&longer.err, &["no section `queue`", &hint("MY_NOTES_ENV")]);

    let named = setup("greets").var("NOTES_ENV", "production");
    for named in [named, setup("greets").var("NOTES_SERVER_PORT", "http")] {
        let ended = named.run(&[]).await;
        assert_eq!(ended.code, Some(1));
        assert!(!ended.err.contains("No environment"), "{}", ended.err);
    }
}

/// The web framework comes last, and its errors are as much for the person who starts the app.
#[tokio::test]
async fn a_web_framework_that_fails_is_named_with_the_cause() {
    for (app, expected) in [
        (
            "has a broken server",
            "Error: Broken failed: no more connections\n",
        ),
        (
            "has old routes",
            "Error: the native routes `old_routes` failed: old.json is not there\n",
        ),
    ] {
        let ended = Setup::new(app)
            .var("NOTES_QUEUE_PROVIDER", "memory")
            .run(&[])
            .await;
        assert_eq!((ended.code, ended.err.as_str()), (Some(1), expected));
    }
}

/// A release that cannot start must not take a job first, and `check` says so before.
#[tokio::test]
async fn native_routes_that_cannot_be_built_show_before_any_job_runs() {
    let mut apps = vec![("has old routes", "old.json is not there")];
    if cfg!(feature = "actix") {
        apps.push(("has an address twice", "two routes have the same address"));
    }
    for (app, expected) in apps {
        let setup = Setup::new(app).var("NOTES_QUEUE_PROVIDER", "memory");
        for words in [&["check"][..], &[]] {
            let ended = setup.run(words).await;
            assert_eq!(ended.code, Some(1), "{app} {words:?}");
            assert_contains(&ended.err, &[expected]);
            assert!(!ended.out.contains("waiting for jobs"), "{}", ended.out);
        }
    }
}

/// A warning, because nothing else would say why no trace arrives.
#[cfg(feature = "otel")]
#[tokio::test]
async fn an_app_with_a_log_of_its_own_is_told_that_it_sends_no_traces() {
    let setup = Setup::new("sets up its own log");
    // An empty text in a file is how to turn the traces off.
    let off = Setup::new("sets up its own log").file("base.yaml", "otel:\n  endpoint: ''\n");
    for without in [&setup, &off] {
        let without = without.run(&["check"]).await;
        assert_eq!(without.code, Some(0), "{without:?}");
        assert!(!without.out.contains("no traces"), "{}", without.out);
    }
    let setup = setup.var("NOTES_OTEL_ENDPOINT", "http://127.0.0.1:1");
    let ended = setup.run(&["check"]).await;
    assert_contains(&ended.out, &["WARN", "no traces are sent"]);
}

/// `main` prints only the message, so what the app adds for developers has to be in the log.
#[tokio::test]
async fn an_error_that_stops_the_app_leaves_its_details_in_the_log() {
    let ended = Setup::new("has no licence").run(&[]).await;
    assert_eq!(
        (ended.code, ended.err.as_str()),
        (Some(1), "Error: no licence\n")
    );
    let lines = ended.out.matches("the server said 402").count();
    assert_eq!(lines, 1, "{}", ended.out);
}

/// The service that is away may be why the jobs failed.
#[tokio::test]
async fn retry_needs_nothing_but_the_queue() {
    let Some(setup) = with_redis("greets").await else {
        return;
    };
    let setup = setup
        .var("NOTES_CACHE_PROVIDER", "redis")
        .var("NOTES_CACHE_REDIS_URL", "redis://127.0.0.1:1");
    let ended = setup.run(&["retry", "greet"]).await;
    assert_eq!(ended.code, Some(0), "{ended:?}");
    assert_contains(&ended.out, &["0 failed jobs of `greet`"]);
    // The app itself does not start without it.
    let ended = setup.run(&["check"]).await;
    assert_contains(&ended.err, &["not ready: cache"]);

    let setup = with_redis("cannot build its client").await.unwrap();
    let ended = setup.run(&["retry", "greet"]).await;
    assert_eq!(ended.code, Some(0), "{ended:?}");
    assert_contains(&ended.out, &["0 failed jobs of `greet`"]);
}

#[tokio::test]
async fn retry_says_why_it_could_not_send_the_jobs_back() {
    let setup = Setup::new("greets")
        .var("REDIS_URL", "redis://:hunter2@127.0.0.1:1")
        .var("NOTES_QUEUE_PROVIDER", "redis")
        .var("NOTES_QUEUE_REQUIRED", "false");
    let ended = setup.run(&["retry", "greet"]).await;
    assert_eq!(ended.code, Some(1));
    let expected = "the failed jobs of `greet` cannot run again: the queue is not available";
    assert_contains(&ended.err, &[expected]);
    assert!(!format!("{ended:?}").contains("hunter2"), "{ended:?}");
}
