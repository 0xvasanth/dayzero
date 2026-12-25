//! A whole app, started by `TestApp` with a real database, on both ORMs.
#![cfg(all(feature = "seaorm", feature = "toasty", feature = "postgres"))]
// Toasty's macro asks for a feature of the app.
#![allow(unexpected_cfgs)]

#[path = "support/clients/mod.rs"]
mod common;
#[path = "support/database/mod.rs"]
mod database;

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::time::{Duration, Instant};

use common::{Proxy, available, black_hole, breaking_at, host_port, postgres_url, unique};
use database::{Login, TestDb};
use dayzero::config::{Config, DatabaseConfig};
use dayzero::database::seaorm::connect;
use dayzero::jobs::{Job, Jobs};
use dayzero::queue::{JobName, Queue};
use dayzero::sea_orm::DbConn;
use dayzero::server::adapters::Plain;
use dayzero::storage::Storage;
use dayzero::testing::{RunningApp, TestApp};
use dayzero::{Access, App, Caller, Error, Json, Name, Named, Path, Result, Routes, Token, Upload};
use serde_json::{Value, json};
use tokio::time::{sleep, timeout};

const PREVIEW: JobName<i64> = JobName::new("make-preview");

async fn who_is_calling(token: Token) -> Result<Option<Caller>> {
    Ok(
        (token.0.as_deref() == Some("ann"))
            .then(|| Caller::new("ann").permissions(["notes:write"])),
    )
}

async fn add_picture(
    files: Storage,
    queue: Queue,
    Path(id): Path<i64>,
    mut form: Upload,
) -> Result<()> {
    files
        .put(&format!("pictures/{id}"), form.file("picture").await?)
        .await?;
    queue.send(PREVIEW, id).await
}

async fn preview(files: Storage, Job(id): Job<i64>) -> Result<()> {
    let picture = files.get(&format!("pictures/{id}"), 1024).await?;
    files.put(&format!("previews/{id}"), picture).await?;
    Ok(())
}

mod with_seaorm {
    use dayzero::sea_orm::{ActiveModelTrait, DbConn, EntityTrait, Set};
    use dayzero::sea_orm_migration::{prelude::*, schema::*};
    use dayzero::{Json, Path};
    use serde_json::Value;

    use super::*;

    mod note {
        use dayzero::sea_orm::{self, entity::prelude::*};

        #[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
        #[sea_orm(table_name = "notes")]
        pub struct Model {
            #[sea_orm(primary_key)]
            pub id: i64,
            pub title: String,
        }

        #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
        pub enum Relation {}

        impl ActiveModelBehavior for ActiveModel {}
    }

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
        async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
            let table = Table::create()
                .table("notes")
                .col(big_pk_auto("id"))
                .col(string("title"))
                .to_owned();
            manager.create_table(table).await
        }
    }

    async fn create(db: DbConn, Json(new): Json<Value>) -> crate::Result<Json<i64>> {
        let title = Set(new["title"].as_str().unwrap_or_default().to_owned());
        let note = note::ActiveModel {
            title,
            ..Default::default()
        };
        Ok(Json(note.insert(&db).await?.id))
    }

    async fn show(db: DbConn, Path(id): Path<i64>) -> crate::Result<Json<String>> {
        let note = note::Entity::find_by_id(id).one(&db).await?;
        Ok(Json(note.ok_or(Error::not_found("note"))?.title))
    }

    pub fn app() -> App {
        let routes = Routes::new("/notes")
            .post("/", create, Access::needs("notes:write"))
            .get("/{id}", show, Access::Public)
            .put("/{id}/picture", add_picture, Access::needs("notes:write"));
        App::new("notes")
            .server(Plain)
            .migrations(Migrator)
            .caller(who_is_calling)
            .routes(routes)
            .jobs(Jobs::new().on(PREVIEW, preview))
    }
}

mod with_toasty {
    use dayzero::toasty::{self, Db};

    use super::*;

    #[derive(Debug, toasty::Model)]
    #[table = "notes"]
    struct Note {
        #[key]
        #[auto]
        id: i64,
        title: String,
    }

    async fn create(mut db: Db, Json(new): Json<Value>) -> Result<Json<i64>> {
        let title = new["title"].as_str().unwrap_or_default();
        let note = toasty::create!(Note { title }).exec(&mut db).await?;
        Ok(Json(note.id))
    }

    async fn show(mut db: Db, Path(id): Path<i64>) -> Result<Json<String>> {
        Ok(Json(Note::get_by_id(&mut db, id).await?.title))
    }

    pub fn app() -> App {
        let routes = Routes::new("/notes")
            .post("/", create, Access::needs("notes:write"))
            .get("/{id}", show, Access::Public)
            .put("/{id}/picture", add_picture, Access::needs("notes:write"));
        App::new("notes")
            .server(Plain)
            // Both ORMs read the same tables, so one set of migrations is enough here.
            .migrations(super::with_seaorm::Migrator)
            .models(toasty::models!(Note))
            .caller(who_is_calling)
            .routes(routes)
            .jobs(Jobs::new().on(PREVIEW, preview))
    }
}

async fn start(app: App) -> Option<RunningApp> {
    start_on(app, &postgres_url()).await
}

async fn start_on(app: App, database: &str) -> Option<RunningApp> {
    if !available("Postgres", &postgres_url()).await {
        return None;
    }
    let app = TestApp::new(app)
        .replace(Storage::temporary())
        .set("database.url", database)
        .set("queue.provider", "memory");
    Some(app.start().await.unwrap())
}

/// Names of the databases that tests made on this server and that are still there.
async fn is_there(app_database: &str) -> bool {
    let (client, connection) = tokio_postgres::connect(&postgres_url(), tokio_postgres::NoTls)
        .await
        .unwrap();
    tokio::spawn(connection);
    let query = "SELECT 1 FROM pg_database WHERE datname = $1";
    let rows = client.query(query, &[&app_database]).await.unwrap();
    !rows.is_empty()
}

async fn database_of(app: &RunningApp) -> String {
    let config: Config = app.clients().get().unwrap();
    name_in(&config.database.unwrap().url)
}

fn name_in(address: &str) -> String {
    address.rsplit_once('/').unwrap().1.to_owned()
}

async fn creates_shows_and_previews(app: App) {
    let Some(app) = start(app).await else { return };
    let new = json!({ "title": "Buy milk" });
    let refused = app.post("/notes").json(&new).await.expect_status(401);
    assert!(refused.header("x-request-id").is_some(), "the layers run");

    let created = app.post("/notes").bearer("ann").json(&new).await;
    let id: i64 = created.expect_status(200).json();
    let shown = app.get(&format!("/notes/{id}")).await.expect_status(200);
    assert_eq!(shown.json::<String>(), "Buy milk");
    app.get("/notes/99").await.expect_status(404);

    let picture = app.put(&format!("/notes/{id}/picture")).bearer("ann");
    let picture = picture.file("picture", "milk.png", "image/png", "white");
    picture.await.expect_status(200);
    let files: Storage = app.clients().get().unwrap();
    let preview = format!("previews/{id}");
    assert!(
        files.get(&preview, 100).await.is_err(),
        "the job still waits"
    );
    assert_eq!(app.finish_jobs().await.unwrap(), 1);
    assert_eq!(files.get(&preview, 100).await.unwrap(), "white");

    let health: Value = app.get("/health").await.expect_status(200).json();
    assert_eq!(health["services"]["database"], "ok");
    app.get("/health/ready").await.expect_status(200);
}

#[tokio::test]
async fn an_app_on_seaorm_works_in_a_test() {
    creates_shows_and_previews(with_seaorm::app()).await;
}

#[tokio::test]
async fn an_app_on_toasty_works_in_a_test() {
    creates_shows_and_previews(with_toasty::app()).await;
}

/// Such a time means "no limit" for the rest of the app too, and must not stop the start, the
/// migrations or a request.
#[tokio::test]
async fn a_wait_for_the_database_that_is_too_long_for_the_clock_has_no_end() {
    if !available("Postgres", &postgres_url()).await {
        return;
    }
    for app in [with_seaorm::app(), with_toasty::app()] {
        let app = TestApp::new(app)
            .replace(Storage::temporary())
            .set("database.url", postgres_url())
            .set("database.connect_timeout_secs", u64::MAX)
            .set("queue.provider", "memory");
        let app = app.start().await.unwrap();
        let new = json!({ "title": "Wait" });
        let created = app.post("/notes").bearer("ann").json(&new).await;
        let id: i64 = created.expect_status(200).json();
        app.get(&format!("/notes/{id}")).await.expect_status(200);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn each_test_has_a_database_of_its_own_and_leaves_none_behind() {
    let (one, two) = tokio::join!(start(with_seaorm::app()), start(with_toasty::app()));
    let (Some(one), Some(two)) = (one, two) else {
        return;
    };
    let new = json!({ "title": "only in one" });
    let created = one.post("/notes").bearer("ann").json(&new).await;
    let id: i64 = created.expect_status(200).json();
    two.get(&format!("/notes/{id}")).await.expect_status(404);

    let (first, second) = (database_of(&one).await, database_of(&two).await);
    assert!(is_there(&first).await && is_there(&second).await);
    one.stop().await;
    assert!(!is_there(&first).await);

    let failed = catch_unwind(AssertUnwindSafe(move || {
        let _app = two;
        panic!("as a failing test does");
    }));
    assert!(failed.is_err());
    assert!(!is_there(&second).await);
}

/// One lost connection at the wrong moment, and the database would stay on the server for good.
#[tokio::test(flavor = "multi_thread")]
async fn the_database_goes_even_if_the_connection_breaks_while_it_is_deleted() {
    let url = postgres_url();
    let server = host_port(&url);
    let broken = breaking_at(server, "DROP DATABASE", 2).await;
    let Some(app) = start_on(with_seaorm::app(), &url.replace(server, &broken)).await else {
        return;
    };
    let name = database_of(&app).await;
    assert!(is_there(&name).await);
    app.stop().await;
    assert!(!is_there(&name).await);
}

/// Otherwise the server notices only later that nobody uses these connections any more.
#[tokio::test(flavor = "multi_thread")]
async fn every_database_is_closed_when_the_app_stops() {
    struct Reports;
    impl Name for Reports {
        const NAME: &'static str = "reports";
    }
    async fn copy(_: DbConn, _: Named<Reports, DbConn>) -> Result<()> {
        Ok(())
    }
    if !available("Postgres", &postgres_url()).await {
        return;
    }
    let routes = Routes::new("/copy").post("/", copy, Access::Public);
    let app = App::new("notes").server(Plain).routes(routes);
    let app = TestApp::new(app)
        .set("database.url", postgres_url())
        .set("database.named.reports.url", postgres_url());
    let app = app.start().await.unwrap();
    let main: DbConn = app.clients().get().unwrap();
    let reports: DbConn = app.clients().named("reports").unwrap();
    for db in [&main, &reports] {
        db.ping().await.unwrap();
    }
    app.stop().await;
    for db in [main, reports] {
        assert!(db.get_postgres_connection_pool().is_closed());
    }
}

#[tokio::test]
async fn a_job_that_fails_shows_its_error_in_the_test() {
    let Some(app) = start(with_seaorm::app()).await else {
        return;
    };
    let queue: Queue = app.clients().get().unwrap();
    queue.send(PREVIEW, 7).await.unwrap();
    // There is no picture 7.
    assert!(app.finish_jobs().await.is_err());
}

/// The settings of a developer lead to databases that no test may change.
#[tokio::test]
async fn every_database_in_the_settings_is_replaced_by_a_new_one() {
    if !available("Postgres", &postgres_url()).await {
        return;
    }
    let address = postgres_url();
    let (server, _) = address.rsplit_once('/').unwrap();
    let app = TestApp::new(App::new("notes").migrations(with_seaorm::Migrator))
        .set("database.url", postgres_url())
        // The same database as the main one, with other settings.
        .set(
            "database.named.reports.url",
            format!("{}?application_name=reports", postgres_url()),
        )
        .set("database.named.archive.url", format!("{server}/postgres"))
        .start()
        .await
        .unwrap();
    let config: Config = app.clients().get().unwrap();
    let main = config.database.unwrap();
    let (reports, archive) = (&main.named["reports"].url, &main.named["archive"].url);
    let names = [name_in(&main.url), name_in(archive)];
    assert_eq!(name_in(reports), names[0]);
    assert!(
        names.iter().all(|name| name.starts_with("test_")),
        "{names:?}"
    );
    assert_ne!(names[0], names[1]);

    let health: Value = app.get("/health").await.json();
    let services = health["services"].as_object().unwrap();
    let opened: Vec<_> = services
        .iter()
        .map(|(name, state)| (name.as_str(), state.as_str()))
        .collect();
    let expected = [
        "database",
        "database.named.archive",
        "database.named.reports",
    ];
    assert_eq!(opened, expected.map(|name| (name, Some("ok"))));
    drop(app);
    for name in names {
        assert!(!is_there(&name).await, "{name}");
    }
}

/// Both are called `database`, and that does not make them the same.
#[tokio::test]
async fn a_database_of_the_app_is_asked_also_next_to_the_other_orm_of_the_settings() {
    use dayzero::toasty::{Db, schema::ModelSet};

    async fn ping(db: DbConn) -> Result<()> {
        Ok(db.ping().await?)
    }
    if !available("Postgres", &postgres_url()).await {
        return;
    }
    let app = |required: bool| {
        let own = async || -> Result<Db> {
            let mut away = DatabaseConfig::new("postgres://ann@127.0.0.1:1/notes");
            (away.required, away.connect_timeout_secs) = (false, 1);
            Ok(dayzero::database::toasty::connect(&away, ModelSet::new()).await?)
        };
        let routes = Routes::new("/ping").get("/", ping, Access::Public);
        let app = App::new("notes").server(Plain).routes(routes).provide(own);
        let app = TestApp::new(app).set("database.url", postgres_url());
        app.set("database.required", required)
    };
    let started = app(false).start().await.unwrap();
    started.get("/ping").await.expect_status(200);
    let health: Value = started.get("/health").await.json();
    assert_eq!(health["services"], json!({ "database": "failing" }));

    // The section says that the app needs its database, and this is one.
    let error = app(true).start().await.err().unwrap().to_string();
    assert!(error.contains("\ndatabase: "), "{error}");
}

/// It may be on a server that no test can reach.
#[tokio::test]
async fn a_database_that_the_test_replaces_is_not_created() {
    struct Reports;
    impl Name for Reports {
        const NAME: &'static str = "reports";
    }
    async fn copy(_: DbConn, _: Named<Reports, DbConn>) -> Result<()> {
        Ok(())
    }

    if !available("Postgres", &postgres_url()).await {
        return;
    }
    let app = || {
        let routes = Routes::new("/copy").post("/", copy, Access::Public);
        App::new("notes").server(Plain).routes(routes)
    };
    let away = "postgres://ann@127.0.0.1:1/reports";
    let started = TestApp::new(app())
        .set("database.url", postgres_url())
        .set("database.named.reports.url", away)
        .set("database.named.reports.connect_timeout_secs", 1)
        .replace(Named::<Reports, _>::new(DbConn::default()))
        .start()
        .await
        .unwrap();
    started.post("/copy").await.expect_status(200);
    let config: Config = started.clients().get().unwrap();
    let main = config.database.unwrap();
    assert!(name_in(&main.url).starts_with("test_"), "{}", main.url);
    assert_eq!(main.named["reports"].url, away);

    // An app that opens it itself takes the address from the settings, so it has to be a new one.
    let opens = async |config: Config| {
        let main = config.database.unwrap();
        let db = connect(&main.named["reports"]).await?;
        Ok(Named::<Reports, _>::new(db))
    };
    let started = TestApp::new(app().provide(opens))
        .set("database.url", postgres_url())
        .set("database.named.reports.url", postgres_url())
        .start()
        .await
        .unwrap();
    let config: Config = started.clients().get().unwrap();
    let reports = &config.database.unwrap().named["reports"].url;
    assert!(name_in(reports).starts_with("test_"), "{reports}");
}

#[tokio::test]
async fn a_user_who_may_not_create_databases_is_told_what_to_do() {
    let Some(db) = TestDb::create().await else {
        return;
    };
    let login = Login::create(&db).await;
    let app = TestApp::new(with_seaorm::app()).set("database.url", &login.url);
    let error = app.set("queue.provider", "memory").start().await;
    login.remove().await;
    let error = error.err().unwrap().to_string();
    assert!(error.contains("permission denied"), "{error}");
    assert!(error.contains("ALTER USER"), "{error}");
}

#[tokio::test]
async fn a_start_that_fails_or_panics_leaves_no_database_behind() {
    if !available("Postgres", &postgres_url()).await {
        return;
    }
    for panics in [false, true] {
        let (sender, mut names) = tokio::sync::mpsc::unbounded_channel();
        let ends = move |config: Config| {
            sender.send(name_in(&config.database.unwrap().url)).unwrap();
            async move {
                assert!(!panics, "expected");
                Err(Error::start("no licence"))
            }
        };
        let app = App::new("notes").migrations(with_seaorm::Migrator);
        let app = TestApp::new(app.on_start(ends)).set("database.url", postgres_url());
        let started = tokio::spawn(app.start()).await;
        assert_eq!(started.is_err(), panics);
        assert!(started.is_ok_and(|started| started.is_err()) || panics);
        let name = names.try_recv().unwrap();
        assert!(
            name.starts_with("test_") && !is_there(&name).await,
            "{name}"
        );
    }
}

/// A test can put a time limit around the start. The server creates the database all the same, when
/// nobody waits for it any more.
#[tokio::test]
async fn a_start_that_is_cut_short_leaves_no_database_behind() {
    if !available("Postgres", &postgres_url()).await {
        return;
    }
    let (admin, connection) = tokio_postgres::connect(&postgres_url(), tokio_postgres::NoTls)
        .await
        .unwrap();
    tokio::spawn(connection);
    let role = unique("dayzero-cut").replace('-', "_");
    let create = format!("CREATE ROLE {role} LOGIN CREATEDB PASSWORD 'cut'");
    admin.batch_execute(&create).await.unwrap();
    let begins = async |start: &str| {
        let query = "SELECT 1 FROM pg_stat_activity WHERE usename = $1 AND query LIKE $2 || '%'";
        !admin
            .query(query, &[&role, &start])
            .await
            .unwrap()
            .is_empty()
    };

    let address = postgres_url();
    let (_, server) = address.rsplit_once('@').unwrap();
    let app = TestApp::new(App::new("notes").migrations(with_seaorm::Migrator));
    let app = app.set("database.url", format!("postgres://{role}:cut@{server}"));
    let creating = async { while !begins("CREATE DATABASE").await {} };
    tokio::select! {
        _ = app.start() => panic!("it was ready before it was cut short"),
        () = creating => {}
    }
    // What the server has begun, it ends.
    while begins("").await {}
    let query = "SELECT datname FROM pg_database JOIN pg_roles r ON r.oid = datdba \
                 WHERE rolname = $1";
    let rows = admin.query(query, &[&role]).await.unwrap();
    let left: Vec<String> = rows.iter().map(|row| row.get(0)).collect();
    for name in &left {
        let drop = format!("DROP DATABASE IF EXISTS {name} WITH (FORCE)");
        admin.batch_execute(&drop).await.unwrap();
    }
    let drop = format!("DROP ROLE {role}");
    admin.batch_execute(&drop).await.unwrap();
    assert!(left.is_empty(), "{left:?}");
}

/// Nothing has begun on a server that does not answer, so nobody has to wait for it.
#[tokio::test]
async fn a_start_that_is_cut_short_does_not_go_on_waiting_for_a_server_that_is_away() {
    let silent = format!("postgres://ann:x@{}/notes", black_hole().await);
    for address in [silent, "postgres://ann:x@127.0.0.1:1/notes".into()] {
        let app = App::new("notes").migrations(with_seaorm::Migrator);
        let app = TestApp::new(app).set("database.url", &address);
        let began = Instant::now();
        let started = timeout(Duration::from_millis(100), app.start()).await;
        assert!(started.is_err(), "{address}");
        let took = began.elapsed();
        assert!(took < Duration::from_secs(10), "{address}: {took:?}");
    }
}

/// As in a pipeline that starts the server together with the tests. Longer than one try may take.
#[tokio::test(flavor = "multi_thread")]
async fn a_server_that_comes_up_late_is_waited_for() {
    if !available("Postgres", &postgres_url()).await {
        return;
    }
    let url = postgres_url();
    let mut server = Proxy::to(host_port(&url)).await;
    let address = url.replace(host_port(&url), &server.address);
    server.cut();
    let comes_up = async {
        sleep(Duration::from_secs(6)).await;
        server.restore().await;
    };
    let app = App::new("notes").migrations(with_seaorm::Migrator);
    let app = TestApp::new(app).set("database.url", address);
    let (app, ()) = tokio::join!(app.start(), comes_up);
    app.unwrap().stop().await;
}

/// The last traces are sent after this, and need some of the time too.
#[tokio::test]
async fn every_database_is_closed_at_the_end_and_a_forgotten_connection_does_not_hold_it_up() {
    use dayzero::sea_orm::{DbConn, TransactionTrait};

    if !available("Postgres", &postgres_url()).await {
        return;
    }
    let app = TestApp::new(App::new("notes").migrations(with_seaorm::Migrator))
        .set("database.url", postgres_url())
        .set("database.named.reports.url", postgres_url())
        .set("server.cleanup_secs", 20)
        .start()
        .await
        .unwrap();
    let main: DbConn = app.clients().get().unwrap();
    let reports: DbConn = app.clients().named("reports").unwrap();
    let forgotten = main.begin().await.unwrap();
    let start = Instant::now();
    app.stop().await;
    assert!(start.elapsed().as_secs() < 10, "{:?}", start.elapsed());
    drop(forgotten);
    assert!(main.ping().await.is_err() && reports.ping().await.is_err());
}
