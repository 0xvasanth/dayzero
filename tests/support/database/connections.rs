//! Opening the database with either ORM: the pool, its limits, outages and the password.

use std::time::{Duration, Instant};

use dayzero::config::DatabaseConfig;
use dayzero::database::DatabaseError;
use dayzero::runtime::HealthCheck;
use futures::future::join_all;
use tokio::time::{sleep, timeout};

use super::{Eavesdropper, Login, TestDb, count, soon};
use crate::common::{Logs, Proxy, black_hole, run_check};

/// What these tests do with an ORM.
pub trait Orm {
    type Pool;
    /// Keeps one connection of the pool in use.
    type Held;

    async fn open(config: &DatabaseConfig) -> Result<Self::Pool, DatabaseError>;
    fn health(pool: &Self::Pool) -> HealthCheck;
    /// Ask the database for something, whatever tables it has.
    async fn ask(pool: &Self::Pool) -> dayzero::Result<()>;
    /// Which connection answers.
    async fn backend(pool: &Self::Pool) -> String;
    async fn hold(pool: &Self::Pool) -> Self::Held;
    /// A query that takes this long.
    async fn sleep(pool: &Self::Pool, secs: u32) -> dayzero::Result<()>;
}

pub async fn a_used_up_pool_is_temporarily_unavailable<O: Orm>() {
    let Some(db) = TestDb::create().await else {
        return;
    };
    let config = DatabaseConfig {
        pool_size: 2,
        connect_timeout_secs: 1,
        ..db.config.clone()
    };
    let pool = O::open(&config).await.unwrap();
    let (first, _second) = (O::hold(&pool).await, O::hold(&pool).await);
    let started = Instant::now();
    assert_eq!(O::ask(&pool).await.unwrap_err().status, 503);
    assert!(
        started.elapsed() < Duration::from_secs(4),
        "{:?}",
        started.elapsed()
    );
    drop(first);
    O::ask(&pool)
        .await
        .expect("a connection that came back is used again");
}

/// Settings that are built by hand get no check, and the clock cannot hold every number.
pub async fn times_that_are_too_long_for_the_clock_mean_no_limit<O: Orm>() {
    let Some(db) = TestDb::create().await else {
        return;
    };
    let config = DatabaseConfig {
        connect_timeout_secs: u64::MAX,
        query_timeout_secs: u64::MAX,
        idle_timeout_secs: u64::MAX,
        max_lifetime_secs: u64::MAX,
        ..db.config.clone()
    };
    let pool = O::open(&config).await.unwrap();
    O::ask(&pool).await.unwrap();
}

pub async fn connections_are_replaced_after_their_idle_or_life_time_unless_that_is_0<O: Orm>() {
    let Some(db) = TestDb::create().await else {
        return;
    };
    for (idle, life, replaced) in [(0, 0, false), (1, 0, true), (0, 1, true)] {
        let config = DatabaseConfig {
            pool_size: 1,
            idle_timeout_secs: idle,
            max_lifetime_secs: life,
            ..db.config.clone()
        };
        let pool = O::open(&config).await.unwrap();
        let before = O::backend(&pool).await;
        // The pool of SeaORM looks for unused connections only once a second.
        tokio::time::sleep(Duration::from_millis(2500)).await;
        assert_eq!(
            O::backend(&pool).await != before,
            replaced,
            "idle {idle}, life {life}"
        );
    }
}

pub async fn a_password_with_special_characters_works<O: Orm>() {
    let Some(db) = TestDb::create().await else {
        return;
    };
    let login = Login::create(&db).await;
    let opened = O::open(&DatabaseConfig::new(&login.url)).await;
    let answer = O::ask(&opened.unwrap()).await;
    // As a file or a shell can hand it over.
    let with_blanks = DatabaseConfig::new(format!(" {}\n", login.url));
    let opened = O::open(&with_blanks).await;
    login.remove().await;
    answer.unwrap();
    opened.expect("blanks around an address do not count");
}

/// Whatever the spelling, and also when the ORM does not know the parameter.
pub async fn an_address_that_asks_for_protection_never_goes_on_without_it<O: Orm>() {
    let server = Eavesdropper::start().await;
    let refused = async |parameters: &str| {
        let url = format!("postgres://app:hunter2@{}/db?{parameters}", server.address);
        let config = DatabaseConfig {
            connect_timeout_secs: 1,
            ..DatabaseConfig::new(url)
        };
        O::open(&config).await.err().unwrap().to_string()
    };
    for parameters in [
        "sslmode=require",
        "ssl-mode=require",
        "ssl-mode=verify-full",
        "ssl-mode=require&ssl-ca=/nowhere.pem",
        "ssl_mode=require",
        "SSLMODE=require",
        "ssl=true",
        "channel_binding=require",
        "channel_binding=REQUIRE",
        "sslmode=prefer&channel_binding=disable&channel_binding=require",
    ] {
        let error = refused(parameters).await;
        assert!(!server.has_heard("hunter2"), "{parameters}: {error}");
        assert!(!error.contains("hunter2"), "{error}");
    }
    refused("sslmode=prefer").await;
    assert!(server.has_heard("hunter2"), "the test hears nothing");
}

pub async fn neither_an_error_nor_a_log_shows_the_password<O: Orm>() {
    let (logs, _guard) = Logs::capture();
    let mut urls = vec![
        "postgres://app:hunter2@127.0.0.1:x/db".to_owned(),
        "postgres://app:hunter2@127.0.0.1:1/db".to_owned(),
        "postgres://app:hunter2@127.0.0.1/db?sslmode=wrong".to_owned(),
        // Toasty itself wants a certificate for this one.
        "postgres://app:hunter2@127.0.0.1:1/db?sslmode=verify-ca".to_owned(),
        "postgres://app:hun/ter2@127.0.0.1/db".to_owned(),
        "postgres://app@127.0.0.1:1/db?password=hun&ter2".to_owned(),
        "app:hunter2@127.0.0.1".to_owned(),
    ];
    let db = TestDb::create().await;
    if let Some(db) = &db {
        // The server refuses this one, and that is final.
        let (_, server) = db.config.url.rsplit_once('@').unwrap();
        urls.push(format!(
            "postgres://nobody:hunter2@{server}?unknown=hunter2"
        ));
    }
    for url in urls {
        let config = DatabaseConfig {
            connect_timeout_secs: 1,
            ..DatabaseConfig::new(&url)
        };
        let error = O::open(&config).await.err().unwrap();
        assert!(
            !format!("{error} {error:?} {error:#?}").contains("ter2"),
            "{error:?}"
        );
    }
    assert!(!logs.text().contains("ter2"), "{}", logs.text());
}

pub async fn a_wrong_password_is_reported_at_once_and_a_silent_server_after_the_limit<O: Orm>() {
    if let Some(db) = TestDb::create().await {
        let url = db.config.url.replace("dayzero:dayzero@", "dayzero:wrong@");
        let started = Instant::now();
        let error = O::open(&DatabaseConfig::new(url)).await.err().unwrap();
        assert!(
            error.to_string().contains("password authentication failed"),
            "{error}"
        );
        assert!(!error.is_temporary() && started.elapsed() < Duration::from_secs(5));
    }

    let server = black_hole().await;
    let config = DatabaseConfig {
        connect_timeout_secs: 1,
        ..DatabaseConfig::new(format!("postgres://{server}/app"))
    };
    let started = Instant::now();
    let error = O::open(&config).await.err().unwrap();
    assert!(matches!(
        error,
        DatabaseError::Connect {
            temporary: true,
            ..
        }
    ));
    assert!(error.to_string().contains(&server), "{error}");
    assert!(started.elapsed() < Duration::from_secs(4));
}

pub async fn a_database_that_is_not_required_can_come_later<O: Orm>() {
    let Some(db) = TestDb::create().await else {
        return;
    };
    let (mut proxy, mut config) = db.through_proxy().await;
    config.connect_timeout_secs = 1;
    proxy.cut();
    assert!(O::open(&config).await.is_err());

    config.required = false;
    let pool = O::open(&config).await.expect("the app starts");
    assert!(run_check(O::health(&pool)).await.1.is_some());
    assert_eq!(O::ask(&pool).await.unwrap_err().status, 503);

    proxy.restore().await;
    soon(O::ask(&pool)).await.unwrap();
    assert_eq!(run_check(O::health(&pool)).await, ("database".into(), None));

    // A server that accepts and stays silent is limited as well.
    let silent = DatabaseConfig {
        required: false,
        connect_timeout_secs: 1,
        ..DatabaseConfig::new(format!("postgres://{}/app", black_hole().await))
    };
    let pool = O::open(&silent).await.unwrap();
    assert_eq!(soon(O::ask(&pool)).await.unwrap_err().status, 503);
}

/// Returns the pool of one connection, and the proxy that is still silent. How the pool recovers
/// is different for each ORM.
pub async fn a_silent_network_fails_the_health_check<O: Orm>() -> Option<(TestDb, Proxy, O::Pool)> {
    let db = TestDb::create().await?;
    let (proxy, mut config) = db.through_proxy().await;
    config.pool_size = 1;
    let pool = O::open(&config).await.unwrap();
    assert_eq!(run_check(O::health(&pool)).await.1, None);

    proxy.set_silent(true);
    let started = Instant::now();
    assert!(run_check(O::health(&pool)).await.1.is_some());
    assert!(started.elapsed() < Duration::from_secs(4));
    Some((db, proxy, pool))
}

/// `secs` is how long the query would take.
pub async fn a_cancelled_query_gives_its_connection_back<O: Orm>(secs: u32) {
    let Some(db) = TestDb::create().await else {
        return;
    };
    let config = DatabaseConfig {
        pool_size: 1,
        ..db.config.clone()
    };
    let pool = O::open(&config).await.unwrap();
    let slow = tokio::time::timeout(Duration::from_millis(300), O::sleep(&pool, secs));
    assert!(slow.await.is_err());
    soon(O::ask(&pool)).await.unwrap();
}

/// The network goes silent while each connection of the pool runs a query, and works again soon
/// after, but only for new connections.
pub async fn queries_in_a_silent_network_do_not_keep_the_pool<O: Orm>(pool_size: u32) {
    /// How many queries wait in `pg_sleep`.
    const RUNNING: &str = "SELECT count(*) FROM pg_stat_activity WHERE state = 'active' \
         AND datname = current_database() AND query LIKE 'SELECT 1 FROM pg_sleep%'";
    /// Without a limit, Toasty finds such a connection only by chance, after 15 seconds at least.
    const LIMIT: Duration = Duration::from_secs(12);

    let Some(db) = TestDb::create().await else {
        return;
    };
    let (proxy, mut config) = db.through_proxy().await;
    (config.pool_size, config.query_timeout_secs) = (pool_size, 2);
    let pool = O::open(&config).await.unwrap();
    let observer = db.client().await;
    let silence = async {
        while count(&observer, RUNNING).await < pool_size.into() {
            sleep(Duration::from_millis(20)).await;
        }
        proxy.set_silent(true);
        sleep(Duration::from_millis(500)).await;
    };
    tokio::select! {
        ended = join_all((0..pool_size).map(|_| O::sleep(&pool, 10))) => {
            panic!("the network is not silent: {ended:?}")
        }
        () = soon(silence) => {}
    }
    proxy.set_silent(false);

    // The app has steady traffic, so the pool never finds a connection that nobody waits for.
    let started = Instant::now();
    loop {
        let asked = (0..pool_size).map(|_| timeout(Duration::from_secs(3), O::ask(&pool)));
        let answers = join_all(asked).await;
        if answers.iter().all(|answer| matches!(answer, Ok(Ok(())))) {
            return;
        }
        assert!(
            started.elapsed() < LIMIT,
            "still stuck after {:?}: {answers:?}",
            started.elapsed()
        );
        sleep(Duration::from_millis(200)).await;
    }
}
