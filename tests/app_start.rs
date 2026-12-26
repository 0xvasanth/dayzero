//! What stops the start of an app, and what does not.

#[path = "support/clients/mod.rs"]
mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use async_trait::async_trait;
use common::Logs;
use dayzero::cdn::{Cdn, CdnError, CdnProvider};
use dayzero::config::Config;
use dayzero::jobs::{Job, Jobs};
use dayzero::queue::{JobName, MemoryQueue, Queue};
use dayzero::runtime::Shutdown;
use dayzero::server::adapters::Plain;
#[cfg(feature = "redis")]
use dayzero::server::middleware::Layer;
use dayzero::server::middleware::{IdempotencyConfig, Per, idempotency};
use dayzero::storage::Storage;
use dayzero::testing::TestApp;
use dayzero::{Access, App, Error, Name, Named, Result, Routes, State};
use serde::Deserialize;
use serde_json::Value;

struct Avatars;

struct Reports;

impl Name for Avatars {
    const NAME: &'static str = "avatars";
}

impl Name for Reports {
    const NAME: &'static str = "reports";
}

#[derive(Clone, Deserialize)]
struct Limits {
    max_notes: u32,
}

async fn limit(State(limits): State<Limits>) -> String {
    limits.max_notes.to_string()
}

async fn avatar(files: Storage<Avatars>) -> Result<String> {
    let file = files.get("ann", 100).await?;
    Ok(String::from_utf8_lossy(&file).into_owned())
}

fn app(routes: Routes) -> App {
    App::new("notes").server(Plain).routes(routes)
}

async fn error_of(app: TestApp) -> String {
    app.start().await.err().unwrap().to_string()
}

#[tokio::test]
async fn a_section_of_the_app_reaches_its_handlers() {
    let routes = Routes::new("/limit").get("/", limit, Access::Public);
    let app = || TestApp::new(app(routes.clone()).settings::<Limits>("limits"));
    let started = app().set("limits.max_notes", 5).start().await.unwrap();
    assert_eq!(started.get("/limit").await.text(), "5");

    let error = error_of(app()).await;
    assert!(error.contains("limits"), "{error}");
}

#[tokio::test]
async fn a_storage_with_a_name_comes_from_the_settings_or_from_the_test() {
    let folder = tempfile::tempdir().unwrap();
    std::fs::create_dir(folder.path().join("avatars")).unwrap();
    let path = |name: &str| folder.path().join(name).display().to_string();
    let routes = Routes::new("/avatar").get("/", avatar, Access::Public);
    let settings = || {
        TestApp::new(app(routes.clone()))
            .set("storage.provider", "disk")
            .set("storage.path", path("main"))
    };
    let error = error_of(settings()).await;
    let expected =
        "route GET /avatar needs `Storage`, but the settings have no `storage.named.avatars`";
    assert!(error.contains(expected), "{error}");

    let own: Storage<Avatars> = Storage::temporary().named();
    own.put("ann", "a face").await.unwrap();
    let started = settings().replace(own.clone()).start().await.unwrap();
    assert_eq!(started.get("/avatar").await.text(), "a face");

    // Nobody asks the bucket that it replaces, which this app could not start without.
    #[cfg(feature = "s3")]
    {
        let away = settings()
            .set("aws.endpoint", "http://127.0.0.1:1")
            .set("storage.named.avatars.provider", "s3")
            .set("storage.named.avatars.bucket", "faces")
            .set("storage.named.avatars.required", true);
        let started = away.replace(own).start().await.unwrap();
        assert_eq!(started.get("/avatar").await.text(), "a face");
        let health: Value = started.get("/health").await.json();
        let services = health["services"].as_object().unwrap();
        assert!(!services.contains_key("storage.named.avatars"), "{health}");
    }
}

/// Production refuses the stand-in for Redis, and the settings that count are those of the app.
#[tokio::test]
async fn settings_that_a_test_hands_to_the_handlers_do_not_change_the_rules_of_the_start() {
    let once = idempotency(IdempotencyConfig::default(), Per::client());
    let app = || {
        let app = app(Routes::default()).layer(once.clone());
        TestApp::new(app).replace(Config::default())
    };
    app().start().await.unwrap();

    // The keys in Redis start with the name that the app has, also if these settings have none.
    #[cfg(feature = "redis")]
    {
        let away = app().set("redis.url", "redis://127.0.0.1:1");
        let started = away.set("redis.required", false).start().await.unwrap();
        let config: Config = started.clients().get().unwrap();
        assert!(!config.server.key_prefix.is_empty());
    }
}

/// The settings have room for one queue, so a hint at another section would end at a refused key.
#[tokio::test]
async fn a_second_queue_can_only_come_from_the_app() {
    async fn count(_: Named<Reports, Queue>) -> &'static str {
        "one more"
    }
    let app = || app(Routes::new("/x").get("/", count, Access::Public));
    let error = error_of(TestApp::new(app())).await;
    let expected = "route GET /x needs `Queue` with the name `reports`, which the settings cannot \
                    give: add it with `App::provide`";
    assert!(error.contains(expected), "{error}");

    let own = async || Ok(Named::<Reports, _>::new(Queue::new(MemoryQueue::new())));
    let started = TestApp::new(app().provide(own)).start().await.unwrap();
    assert_eq!(started.get("/x").await.text(), "one more");
}

/// A rate limit works without Redis, so an app may want to start without it.
#[cfg(feature = "redis")]
#[tokio::test]
async fn an_app_can_start_without_a_redis_that_it_does_not_need() {
    use dayzero::redis::Redis;

    let routes = || Routes::new("/x").get("/", async |_: Redis| "", Access::Public);
    let away = || TestApp::new(app(routes())).set("redis.url", "redis://127.0.0.1:1");
    let started = away().set("redis.required", false).start().await.unwrap();
    let health: Value = started.get("/health").await.json();
    assert_eq!(health["services"]["redis"], "failing");

    let error = error_of(away()).await;
    assert!(error.contains("redis: "), "{error}");
    assert!(error.contains("`required: false`"), "{error}");
}

/// Without its Redis, each copy of the app would count alone, and all together allow more.
#[cfg(feature = "redis")]
#[tokio::test]
async fn a_rate_limit_gets_the_redis_of_the_settings_and_starts_without_one() {
    use dayzero::server::middleware::{RateLimit, rate_limit};

    let limit = || rate_limit("all", RateLimit::default(), Per::client());
    let routes = || Routes::new("/x").get("/", async || "", Access::Public);
    let apps: [fn(Routes, Layer) -> App; 2] = [
        |routes, limit| app(routes.layer(limit)),
        |routes, limit| app(routes).layer(limit),
    ];
    for limited in apps {
        let limited = || TestApp::new(limited(routes(), limit()));
        let away = limited().set("redis.url", "redis://127.0.0.1:1");
        let started = away.set("redis.required", false).start().await.unwrap();
        let health: Value = started.get("/health").await.json();
        assert_eq!(health["services"]["redis"], "failing", "{health}");
        // Requests go on while it is away.
        started.get("/x").await.expect_status(200);

        let started = limited().start().await.unwrap();
        let health: Value = started.get("/health").await.json();
        assert!(health["services"].get("redis").is_none(), "{health}");
    }
}

#[tokio::test]
async fn a_needed_service_that_does_not_answer_stops_the_start_and_another_does_not() {
    const JOB: JobName<u8> = JobName::new("job");
    async fn send(queue: Queue) -> Result<()> {
        queue.send(JOB, 1).await
    }
    let routes = Routes::new("/send").post("/", send, Access::Public);
    let error = error_of(TestApp::new(app(routes))).await;
    assert!(error.contains("no section `queue`"), "{error}");

    let answers = Arc::new(AtomicBool::new(false));
    let billing = {
        let answers = Arc::clone(&answers);
        move || {
            let answers = answers.load(Ordering::Relaxed);
            async move {
                answers
                    .then_some(())
                    .ok_or(Error::not_found("the invoices"))
            }
        }
    };
    let watched = app(Routes::default()).health("billing", billing);
    let started = TestApp::new(watched).start().await.unwrap();
    let health: Value = started.get("/health").await.json();
    assert_eq!(health["services"]["billing"], "failing");
    // A copy without its billing service can still take requests, and so can the others.
    started.get("/health/ready").await.expect_status(200);
}

/// A provider of the app's own, whose service is away.
struct Away;

#[async_trait]
impl CdnProvider for Away {
    async fn forget(&self, _: &[&str]) -> Result<(), CdnError> {
        self.ping().await
    }

    async fn ping(&self) -> Result<(), CdnError> {
        Err(CdnError::InvalidConfig("no such site".into()))
    }
}

#[tokio::test]
async fn a_client_that_the_app_brings_is_asked_like_one_of_the_settings() {
    let brings = || app(Routes::default()).provide(async || Ok(Cdn::new(Away)));
    let started = TestApp::new(brings()).start().await.unwrap();
    let health: Value = started.get("/health").await.json();
    assert_eq!(health["services"]["cdn"], "failing");

    let needs = TestApp::new(brings())
        .set("cdn.provider", "cloudfront")
        .set("cdn.required", true);
    let error = error_of(needs).await;
    assert!(error.contains("cdn: "), "{error}");
    assert!(error.contains("no such site"), "{error}");
    assert!(error.contains("`required: false`"), "{error}");
}

#[cfg(all(feature = "seaorm", feature = "postgres"))]
#[tokio::test]
async fn a_database_that_the_app_opens_itself_is_asked_and_closed_like_one_of_the_settings() {
    use std::future::ready;

    use dayzero::config::DatabaseConfig;
    use dayzero::database::seaorm::connect;
    use dayzero::sea_orm::DbConn;

    let url = "postgres://ann@127.0.0.1:1/notes";
    let away = DatabaseConfig {
        required: false,
        connect_timeout_secs: 1,
        ..DatabaseConfig::new(url)
    };
    let brings = |db: DbConn| {
        let app = app(Routes::default()).provide(move || ready(dayzero::Result::Ok(db.clone())));
        TestApp::new(app).set("database.url", url)
    };
    // The section says that the app needs it, unless told otherwise.
    let error = error_of(brings(connect(&away).await.unwrap())).await;
    assert!(error.contains("\ndatabase: "), "{error}");

    let db = connect(&away).await.unwrap();
    let settings = brings(db.clone());
    let started = settings.set("database.required", false);
    let started = started.start().await.unwrap();
    let health: Value = started.get("/health").await.json();
    assert_eq!(health["services"]["database"], "failing");
    let pool = db.get_postgres_connection_pool();
    assert!(!pool.is_closed());
    started.stop().await;
    assert!(pool.is_closed());

    // One that belongs to the test is left to the test.
    let db = connect(&away).await.unwrap();
    let app = TestApp::new(app(Routes::default())).replace(db.clone());
    app.start().await.unwrap().stop().await;
    assert!(!db.get_postgres_connection_pool().is_closed());
}

/// The tasks that the start has begun are not left to the rest of the test.
#[tokio::test]
async fn a_start_that_fails_half_way_ends_what_it_has_begun() {
    let (sender, mut ended) = tokio::sync::mpsc::unbounded_channel();
    let app = app(Routes::default())
        .on_start(move |shutdown: Shutdown| {
            let sender = sender.clone();
            shutdown.spawn("watcher", |shutdown| async move {
                shutdown.triggered().await;
                sender.send(()).unwrap();
            });
            async { Ok(()) }
        })
        .on_start(async || Err(Error::start("no licence")));
    assert_eq!(error_of(TestApp::new(app)).await, "no licence");
    assert!(ended.try_recv().is_ok());
}

#[tokio::test]
async fn missing_files_with_settings_are_named_because_that_explains_the_rest() {
    async fn read(files: Storage) -> Result<()> {
        files.get("ann", 100).await?;
        Ok(())
    }
    let routes = Routes::new("/x").get("/", read, Access::Public);
    let in_folder =
        |folder: &std::path::Path| TestApp::new(app(routes.clone())).config_dir(folder.to_owned());
    let folder = tempfile::tempdir().unwrap();
    let missing = folder.path().join("nowhere");
    let error = error_of(in_folder(&missing)).await;
    assert!(error.contains("no section `storage`"), "{error}");
    assert!(error.contains(&missing.display().to_string()), "{error}");

    // A folder of this name that belongs to something else, or files with another ending.
    std::fs::write(folder.path().join("base.yml"), "").unwrap();
    let error = error_of(in_folder(folder.path())).await;
    assert!(!error.contains("There is no folder"), "{error}");
    let place = folder.path().display();
    let expected = format!("The folder {place} has no `base.yaml` and no `test.yaml`");
    assert!(error.contains(&expected), "{error}");

    let own = folder.path().join("test.yaml");
    std::fs::write(&own, "").unwrap();
    let error = error_of(in_folder(folder.path())).await;
    assert!(error.contains("no section `storage`"), "{error}");
    assert!(!error.contains("The folder"), "{error}");
    std::fs::remove_file(own).unwrap();

    let files = folder.path().join("files");
    std::fs::create_dir(&files).unwrap();
    let settings = format!("storage: {{ provider: disk, path: {} }}", files.display());
    std::fs::write(folder.path().join("base.yaml"), settings).unwrap();
    in_folder(folder.path()).start().await.unwrap();
}

/// A test reads what the program reads: no settings file, and the one with variables.
#[tokio::test]
async fn an_app_without_settings_files_has_none_in_a_test_either() {
    let place = tempfile::tempdir().unwrap();
    let config = place.path().join("config");
    std::fs::create_dir(&config).unwrap();
    std::fs::write(config.join("base.yaml"), "limits: {max_notes: 1}").unwrap();
    let app = || {
        let routes = Routes::new("/limit").get("/", limit, Access::Public);
        let app = app(routes).without_settings_files();
        TestApp::new(app.settings::<Limits>("limits")).config_dir(&config)
    };
    let missing = "missing setting `limits.max_notes`: set NOTES_LIMITS_MAX_NOTES";
    assert_eq!(error_of(app()).await, missing);

    std::fs::write(place.path().join(".env"), "NOTES_LIMITS_MAX_NOTES=2").unwrap();
    // Only a debug build reads it.
    if cfg!(debug_assertions) {
        let started = app().start().await.unwrap();
        assert_eq!(started.get("/limit").await.text(), "2");
    } else {
        assert_eq!(error_of(app()).await, missing);
    }
}

/// The variables of the developer's machine must not turn a test into something else.
#[tokio::test]
async fn a_test_counts_more_than_the_file_with_variables_beside_its_settings() {
    let place = tempfile::tempdir().unwrap();
    let write = |name: &str, text: &str| std::fs::write(place.path().join(name), text).unwrap();
    std::fs::create_dir(place.path().join("config")).unwrap();
    write("config/base.yaml", "limits: {max_notes: 1}");
    write("config/development.yaml", "a test must not read this");
    write(
        ".env",
        "NOTES_ENV=development\nNOTES__LIMITS__MAX_NOTES=2\n",
    );

    let routes = Routes::new("/limit").get("/", limit, Access::Public);
    let app = || {
        let app = app(routes.clone()).settings::<Limits>("limits");
        TestApp::new(app).config_dir(place.path().join("config"))
    };
    let of_the_file = if cfg!(debug_assertions) { "2" } else { "1" };
    for (app, expected) in [
        (app(), of_the_file),
        (app().set("limits.max_notes", 5), "5"),
    ] {
        let started = app.start().await.unwrap();
        assert_eq!(started.get("/limit").await.text(), expected);
    }
}

/// A test that clears a setting must not go on with what the files say.
#[tokio::test]
async fn an_empty_text_in_a_test_is_an_empty_text_as_in_a_file() {
    #[derive(Clone, Debug, PartialEq, Deserialize)]
    struct Greeting {
        text: String,
        to: Option<String>,
    }
    let folder = tempfile::tempdir().unwrap();
    let app = |file: &str| {
        std::fs::write(folder.path().join("base.yaml"), file).unwrap();
        let app = app(Routes::default()).settings::<Greeting>("greeting");
        TestApp::new(app).config_dir(folder.path())
    };
    let greeting = async |app: TestApp| {
        let started = app.start().await.unwrap();
        started.clients().get::<Greeting>().unwrap()
    };
    let full = "greeting: {text: hello, to: ann}";
    let in_the_file = greeting(app("greeting: {text: '', to: ''}")).await;
    let in_the_test = app(full).set("greeting.text", "").set("greeting.to", "");
    assert_eq!(greeting(in_the_test).await, in_the_file);
    assert_eq!(in_the_file.to.as_deref(), Some(""));
    let spaces = greeting(app(full).set("greeting.text", "  ")).await;
    assert_eq!(spaces.text, "  ");

    // Where it makes no sense, or belongs to nothing, it is refused.
    let error = error_of(app(full).set("server.port", "")).await;
    assert!(error.contains("server.port"), "{error}");
    let error = error_of(app(full).set("greeting.txt", "")).await;
    assert!(error.contains("NOTES__GREETING__TXT"), "{error}");
}

#[tokio::test]
async fn everything_that_is_missing_is_named_at_once() {
    async fn count(_: State<u64>, _: Job<u8>) -> Result<()> {
        Ok(())
    }
    const COUNT: JobName<u8> = JobName::new("count");
    let routes = Routes::new("/x")
        .get("/", async |_: State<u32>| "", Access::Public)
        .get("/me", async || "", Access::SignedIn);
    let app = App::new("notes")
        .routes(routes)
        .jobs(Jobs::new().on(COUNT, count).on(COUNT, count));
    let error = error_of(TestApp::new(app)).await;
    for expected in [
        "route GET /x asks for `State<u32>`",
        "route GET /x/me has to know who is calling",
        "job `count` is in the list twice",
        "job `count` asks for `State<u64>`",
        "job `count` needs `Queue`, but the settings have no section `queue`",
        "names no web framework",
    ] {
        assert!(error.contains(expected), "missing: {expected}\nin: {error}");
    }
}

#[tokio::test]
async fn settings_and_the_stop_are_there_for_the_first_steps() {
    let stopped = Arc::new(AtomicBool::new(false));
    let seen = Arc::clone(&stopped);
    let app = app(Routes::default())
        .on_start(async |config: Config| {
            assert_eq!(config.environment.name(), "test");
            Ok(())
        })
        .on_stop(move || {
            seen.store(true, Ordering::Relaxed);
            async { Ok(()) }
        });
    let started = TestApp::new(app).start().await.unwrap();
    assert!(!stopped.load(Ordering::Relaxed));
    started.stop().await;
    assert!(stopped.load(Ordering::Relaxed));
}

/// What the docs of `dayzero::metrics` promise: the app counts by itself, and shows the counts only
/// at an address that it adds.
#[cfg(feature = "metrics")]
#[tokio::test]
async fn an_app_that_adds_the_address_shows_its_metrics() {
    use dayzero::server::middleware::metrics_routes;

    let hidden = TestApp::new(app(Routes::default())).start().await.unwrap();
    hidden.get("/metrics").await.expect_status(404);
    let shows = app(metrics_routes(Access::Public));
    let shows = TestApp::new(shows).start().await.unwrap();
    shows.get("/health").await.expect_status(200);
    let metrics = shows.get("/metrics").await;
    let text = metrics.text();
    assert!(text.contains("http_requests_total"), "{text}");
}

#[tokio::test]
async fn a_function_without_a_name_is_found_by_its_place() {
    let app = app(Routes::default())
        .health("billing", async |_: State<u8>| Ok(()))
        .on_start(async || Ok(()))
        .on_start(async |_: State<u16>| Ok(()))
        .on_stop(async |_: State<u32>| Ok(()));
    let error = error_of(TestApp::new(app)).await;
    for expected in [
        "the check of `billing`, given to `App::health`, asks for `State<u8>`",
        "function 2, given to `App::on_start`, asks for `State<u16>`",
        "function 1, given to `App::on_stop`, asks for `State<u32>`",
    ] {
        assert!(error.contains(expected), "missing: {expected}\nin: {error}");
    }
}

/// The app is about to end, so nobody else tells what went wrong.
#[tokio::test]
async fn a_last_step_that_fails_is_logged_with_its_name_and_its_cause() {
    async fn say_goodbye() -> Result<()> {
        Err(Error::new("GOODBYE", "Nobody listens").with_debug_context("the line is dead"))
    }
    let app = app(Routes::default()).on_stop(say_goodbye);
    let started = TestApp::new(app).start().await.unwrap();
    let (logs, _guard) = Logs::capture();
    started.stop().await;
    let logs = logs.text();
    let expected = "`say_goodbye`, given to `App::on_stop`, failed";
    let mut lines = logs.lines().filter(|line| line.contains(expected));
    let line = lines.next().unwrap_or_else(|| panic!("{logs}"));
    let cause = "Nobody listens: the line is dead";
    assert!(line.contains("ERROR") && line.contains(cause), "{line}");
}

/// Such as the one that sends what is still waiting, after one with a mistake in it.
#[tokio::test]
async fn a_last_step_that_panics_does_not_keep_the_next_one_from_running() {
    async fn say_goodbye() -> Result<()> {
        panic!("nobody listens")
    }
    let ran = Arc::new(AtomicBool::new(false));
    let runs = Arc::clone(&ran);
    let app = app(Routes::default())
        .on_stop(say_goodbye)
        .on_stop(move || {
            runs.store(true, Ordering::Relaxed);
            async { Ok(()) }
        });
    let started = TestApp::new(app).start().await.unwrap();
    let (logs, _guard) = Logs::capture();
    started.stop().await;
    assert!(ran.load(Ordering::Relaxed));
    let logs = logs.text();
    let expected = "`say_goodbye`, given to `App::on_stop`, failed";
    let mut lines = logs.lines().filter(|line| line.contains(expected));
    let line = lines.next().unwrap_or_else(|| panic!("{logs}"));
    let cause = "it panicked: nobody listens";
    assert!(line.contains("ERROR") && line.contains(cause), "{line}");
}
