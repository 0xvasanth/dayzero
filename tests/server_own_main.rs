//! An app that keeps its own `main`: `Clients::connect`, the routes and the jobs, without `App`.

use std::time::Duration;

use dayzero::config::{Config, Environment, Loader, ServerConfig};
use dayzero::runtime::{Shutdown, ShutdownTimings};
use dayzero::server::adapters::{Plain, Server, Serving};
use dayzero::server::middleware::{ClientIp, Per, RateLimit, rate_limit};
use dayzero::server::routes::Sse;
use dayzero::{Clients, prelude::*};
use futures::stream;
use http_body_util::BodyExt;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};
use tokio::time::{sleep, timeout};

const GREET: JobName<String> = JobName::new("greet");

async fn whoami(ClientIp(address): ClientIp, text: String) -> String {
    format!("{address:?} {text}")
}

#[tokio::test]
async fn the_routes_follow_the_section_server() {
    let settings = [
        ("NOTES_ENV", "test"),
        ("NOTES_SERVER_BODY_LIMIT_BYTES", "10"),
        ("NOTES_SERVER_HSTS", "true"),
        ("NOTES_SERVER_TRUSTED_PROXIES", "1"),
    ];
    let config = Loader::new("NOTES").vars(settings).load_config().unwrap();
    let clients = Clients::connect(&config).await.unwrap();
    let routes = Routes::new("/whoami").post("/", whoami, Access::Public);
    let limit = rate_limit("all", RateLimit::default(), Per::client());

    // A layer around the app comes on top of the standard ones, and not in their place.
    for service in [
        routes.connect(&clients).unwrap(),
        routes.connect_with(&clients, &[limit]).unwrap(),
    ] {
        let send = |text: &'static str| {
            let request = http::Request::post("/whoami").header("x-forwarded-for", "203.0.113.7");
            service.handle(request.body(Body::from(text)).unwrap())
        };
        let answer = send("hello").await;
        assert!(answer.headers().contains_key("strict-transport-security"));
        assert!(answer.headers().contains_key("x-request-id"));
        let text = answer.into_body().collect().await.unwrap().to_bytes();
        assert_eq!(text, "Some(203.0.113.7) hello");
        assert_eq!(send("more than ten bytes").await.status(), 413);
    }
}

#[test]
fn the_time_to_stop_comes_from_the_section_server() {
    let timings = |environment, drain| {
        ShutdownTimings::from(&Config {
            environment: Environment::new(environment),
            server: ServerConfig {
                drain_secs: drain,
                grace_secs: 300,
                cleanup_secs: 7,
                ..Default::default()
            },
            ..Default::default()
        })
    };
    let secs = Duration::from_secs;
    let set = timings("test", Some(9));
    assert_eq!((set.drain_delay, set.grace_period), (secs(9), secs(300)));
    assert_eq!(set.cleanup_timeout, secs(7));
    // Without a load balancer there is nobody to wait for.
    assert_eq!(timings("test", None).drain_delay, Duration::ZERO);
    assert_eq!(timings("staging", None).drain_delay, secs(5));
}

/// The steps that the docs of `Serving` show.
#[tokio::test]
async fn open_live_events_do_not_hold_up_the_stop() {
    let shutdown = Shutdown::new(ShutdownTimings {
        drain_delay: Duration::ZERO,
        ..Default::default()
    });
    let mut clients = Clients::default();
    clients.insert(shutdown.clone());
    let news = async || Sse::new(stream::pending());
    let routes = Routes::new("/news").get("/", news, Access::Public);
    let service = routes.connect(&clients).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let served = tokio::spawn(Plain.serve(Serving::new(listener, service, shutdown.clone())));

    let mut client = TcpStream::connect(address).await.unwrap();
    client
        .write_all(b"GET /news HTTP/1.1\r\nhost: a\r\n\r\n")
        .await
        .unwrap();
    // The head of the answer. No event follows.
    let mut head = [0; 64];
    client.read_exact(&mut head).await.unwrap();
    assert!(head.starts_with(b"HTTP/1.1 200"));
    shutdown.trigger();
    // The open answer would have 30 seconds.
    let ended = timeout(Duration::from_secs(5), served).await;
    ended.unwrap().unwrap().unwrap();
}

/// `required` means the same with `App` and without it.
#[cfg(feature = "s3")]
#[tokio::test]
async fn a_service_that_the_settings_need_has_to_answer() {
    let connect = |required: Option<&'static str>| {
        let mut settings = vec![
            ("NOTES_ENV", "test"),
            ("NOTES_STORAGE_PROVIDER", "s3"),
            ("NOTES_STORAGE_BUCKET", "notes"),
            ("NOTES_AWS_ENDPOINT", "http://127.0.0.1:1"),
            ("NOTES_AWS_ACCESS_KEY", "test"),
            ("NOTES_AWS_SECRET_KEY", "test"),
        ];
        settings.extend(required.map(|required| ("NOTES_STORAGE_REQUIRED", required)));
        let config = Loader::new("NOTES").vars(settings).load_config().unwrap();
        async move { Clients::connect(&config).await }
    };
    let error = connect(Some("true")).await.err().unwrap().to_string();
    assert!(error.contains("\nstorage: "), "{error}");
    // Without a word about it, the app can do without its files.
    let clients = connect(None).await.unwrap();
    assert!(clients.try_get::<dayzero::storage::Storage>().is_some());
}

async fn greet_later(queue: Queue, name: String) -> Result<()> {
    queue.send(GREET, name).await
}

/// Goes on until the app stops, and a little longer.
async fn greet(
    State(config): State<Config>,
    State(shutdown): State<Shutdown>,
    State(says): State<UnboundedSender<String>>,
    Job(name): Job<String>,
) -> Result<()> {
    let limit = config.server.body_limit_bytes;
    says.send(format!("hello {name}, {limit}")).unwrap();
    shutdown.triggered().await;
    sleep(Duration::from_secs(3)).await;
    says.send(format!("goodbye {name}")).unwrap();
    Ok(())
}

/// The steps that the docs of `Jobs::start` show.
#[tokio::test(start_paused = true)]
async fn jobs_run_beside_the_routes_and_may_finish_when_the_app_stops() {
    let settings = [
        ("NOTES_ENV", "test"),
        ("NOTES_QUEUE_PROVIDER", "memory"),
        ("NOTES_SERVER_BODY_LIMIT_BYTES", "10"),
    ];
    let config = Loader::new("NOTES").vars(settings).load_config().unwrap();
    let shutdown = Shutdown::new(ShutdownTimings::default());
    let (says, mut said) = unbounded_channel::<String>();
    let mut clients = Clients::connect(&config).await.unwrap();
    clients.insert(shutdown.clone());
    clients.insert(says);
    let jobs = Jobs::new().on(GREET, greet);
    let queue = clients.get::<Queue>().unwrap();
    queue.check(&jobs.names()).await.unwrap();
    jobs.start(&clients, &config.jobs, &shutdown).unwrap();

    let routes = Routes::new("/greet").post("/", greet_later, Access::Public);
    let request = http::Request::post("/greet").body(Body::from("Ann"));
    let service = routes.connect(&clients).unwrap();
    assert_eq!(service.handle(request.unwrap()).await.status(), 200);
    assert_eq!(said.recv().await.unwrap(), "hello Ann, 10");
    shutdown.trigger();
    shutdown.run_cleanup().await;
    assert_eq!(said.try_recv().unwrap(), "goodbye Ann");
}

/// `App` does not start like this either.
#[cfg(feature = "redis")]
#[tokio::test]
async fn production_needs_the_redis_that_only_the_app_can_open() {
    use dayzero::server::middleware::{IdempotencyConfig, idempotency};

    let once = idempotency(IdempotencyConfig::default(), Per::client());
    let pay = Routes::new("/pay").post("/", async || "paid", Access::Public);
    let routes = pay.layer(once.clone());
    let settings = |environment| Config {
        environment: Environment::new(environment),
        ..Default::default()
    };
    let test = Clients::connect(&settings("test")).await.unwrap();
    routes.connect(&test).unwrap();

    let production = Clients::connect(&settings("production")).await.unwrap();
    let around = Routes::default().connect_with(&production, &[once]);
    for (who, refused) in [
        ("route POST /pay", routes.connect(&production)),
        ("layer idempotency", around),
    ] {
        let error = refused.err().unwrap().to_string();
        let expected = format!(
            "{who} has no `Redis` and uses answers to repeated requests, kept in this process: \
             add the section `redis`. Production does not accept that\n\
             The environment is `production`: only `development` and `test` have other rules\n\
             `Clients::connect` opens neither a database nor `Redis` or `Gcp` itself: call their \
             own `connect`, and add them with `Clients::insert`, or with `Clients::insert_named` \
             if they have a name"
        );
        assert_eq!(error, expected);
    }
    // A limit that each copy counts alone is still a limit.
    let limit = rate_limit("all", RateLimit::default(), Per::client());
    let limited = Routes::default().get("/", async || "", Access::Public);
    limited.layer(limit).connect(&production).unwrap();
}

#[cfg(feature = "seaorm")]
#[tokio::test]
async fn a_database_with_a_name_goes_in_under_it() {
    use dayzero::sea_orm::DbConn;
    use dayzero::{Name, Named};

    struct Reports;
    impl Name for Reports {
        const NAME: &'static str = "reports";
    }
    let count = async |_: Named<Reports, DbConn>| "3";
    let routes = Routes::default().get("/", count, Access::Public);
    let mut clients = Clients::default();
    let error = routes.connect(&clients).err().unwrap().to_string();
    assert!(error.contains("no `database.named.reports`"), "{error}");
    assert!(error.contains("`Clients::insert_named`"), "{error}");
    clients.insert(DbConn::default());
    assert!(routes.connect(&clients).is_err(), "that is the main one");
    clients.insert_named("reports", DbConn::default());
    routes.connect(&clients).unwrap();
}
