//! Prometheus metrics. There is one recorder per process, so each test has its own routes.
#![cfg(feature = "metrics")]

#[path = "support/middleware/mod.rs"]
mod support;

use std::{sync::LazyLock, time::Duration};

use dayzero::config::MetricsConfig;
use dayzero::metrics::{Metrics, MetricsError};
use dayzero::prelude::*;
use dayzero::server::middleware::metrics_routes;
use http::StatusCode;
use support::{app, call};
use tokio::time::{sleep, timeout};

static METRICS: LazyLock<Metrics> =
    LazyLock::new(|| Metrics::install(&MetricsConfig::default()).unwrap());

/// The value of the one series that starts like this.
#[track_caller]
fn value(series: &str) -> f64 {
    let text = METRICS.render();
    let mut found = text.lines().filter_map(|line| line.strip_prefix(series));
    let value = found
        .next()
        .unwrap_or_else(|| panic!("no {series} in:\n{text}"));
    assert!(found.next().is_none(), "{series} is there twice");
    value.trim().parse().unwrap()
}

#[tokio::test]
async fn requests_are_counted_by_route_template() {
    LazyLock::force(&METRICS);
    let items = Routes::new("/items/{id}")
        .get("/", async || {}, Access::Public)
        .post("/", async || StatusCode::CREATED, Access::Public)
        .delete("/", async || {}, Access::needs("items:delete"));
    let mut clients = Clients::default();
    clients.caller(async |token: Token| Ok(token.0.map(Caller::new)));
    let app = support::app_with(Default::default(), clients, Routes::new("/a").nest(items));
    for id in 0..5 {
        call(&app, "GET", &format!("/a/items/{id}?secret=1"), &[]).await;
    }
    call(&app, "POST", "/a/items/9", &[]).await;
    call(&app, "PUT", "/a/items/9", &[]).await;
    call(&app, "DELETE", "/a/items/9", &[]).await;

    let total = |method: &str, status: u16| {
        value(&format!(
            r#"http_requests_total{{method="{method}",route="/a/items/{{id}}",status="{status}"}}"#
        ))
    };
    assert_eq!(
        (total("GET", 200), total("POST", 201), total("PUT", 405)),
        (5.0, 1.0, 1.0)
    );
    assert_eq!(total("DELETE", 401), 1.0, "a refused caller counts too");
    let labels = r#"{method="GET",route="/a/items/{id}""#;
    let count = value(&format!("http_request_duration_seconds_count{labels}}}"));
    let bucket = value(&format!(
        r#"http_request_duration_seconds_bucket{labels},le="10"}}"#
    ));
    assert_eq!((count, bucket), (5.0, 5.0));
    assert!(!METRICS.render().contains("secret"));
}

#[tokio::test]
async fn clients_cannot_create_series() {
    LazyLock::force(&METRICS);
    let app = app(Routes::default().get("/b", async || {}, Access::Public));
    let count = || {
        METRICS
            .render()
            .lines()
            .filter(|line| line.contains(r#"route="unmatched",status="404""#))
            .count()
    };
    for index in 0..500 {
        call(&app, "GET", &format!("/random/{index}"), &[]).await;
        call(&app, &format!("ODD{index}"), "/random", &[]).await;
    }
    assert_eq!(count(), 2);
    let total = |method: &str| {
        let labels = format!(r#"{{method="{method}",route="unmatched",status="404"}}"#);
        value(&format!("http_requests_total{labels}"))
    };
    assert_eq!((total("GET"), total("other")), (500.0, 500.0));
}

#[tokio::test]
async fn a_request_the_client_gave_up_on_is_still_recorded() {
    LazyLock::force(&METRICS);
    let routes = Routes::default()
        .post(
            "/c",
            async || sleep(Duration::from_secs(60)).await,
            Access::Public,
        )
        .post(
            "/panics",
            async || -> () { panic!("expected") },
            Access::Public,
        );
    let app = app(routes);
    let gave_up = timeout(Duration::from_millis(20), call(&app, "POST", "/c", &[])).await;
    assert!(gave_up.is_err());
    let labels = r#"{method="POST",route="/c",status="cancelled"}"#;
    assert_eq!(value(&format!("http_requests_total{labels}")), 1.0);

    assert_eq!(call(&app, "POST", "/panics", &[]).await.status, 500);
    let labels = r#"{method="POST",route="/panics",status="500"}"#;
    assert_eq!(value(&format!("http_requests_total{labels}")), 1.0);
    assert!(METRICS.render().contains("http_requests_in_flight "));
}

#[tokio::test]
async fn the_apps_own_metrics_are_served_too() {
    LazyLock::force(&METRICS);
    metrics::counter!("orders_total", "plan" => "free").increment(2);
    metrics::histogram!("import_seconds").record(0.3);
    metrics::histogram!("import_bytes").record(1234.0);
    let mut clients = Clients::default();
    clients.insert(METRICS.clone());
    let app = support::app_with(Default::default(), clients, metrics_routes(Access::Public));
    let reply = call(&app, "GET", "/metrics", &[]).await;
    assert_eq!(reply.header("content-type"), "text/plain; version=0.0.4");
    for line in [
        r#"orders_total{plan="free"} 2"#,
        r#"import_seconds_bucket{le="0.25"} 0"#,
        r#"import_seconds_bucket{le="0.5"} 1"#,
        r#"import_bytes_count 1"#,
    ] {
        assert!(
            reply.body.contains(line),
            "{line} missing from {}",
            reply.body
        );
    }
}

#[test]
fn the_address_for_metrics_needs_metrics_and_follows_its_access_rule() {
    let routes = metrics_routes(Access::needs("metrics:read"));
    assert_eq!(routes.table()[0].access, Access::needs("metrics:read"));
    let error = routes.connect(&Clients::default()).err().unwrap();
    assert!(
        error.message.contains("State<Metrics>"),
        "{}",
        error.message
    );
}

#[test]
fn a_second_install_and_wrong_buckets_are_errors() {
    LazyLock::force(&METRICS);
    let again = Metrics::install(&MetricsConfig::default());
    assert_eq!(again.unwrap_err(), MetricsError::AlreadyInitialized);
    for buckets in [
        vec![],
        vec![2.0, 1.0],
        vec![1.0, 1.0],
        vec![f64::NAN],
        vec![f64::INFINITY],
    ] {
        let error = Metrics::install(&MetricsConfig { buckets }).unwrap_err();
        assert!(matches!(&error, MetricsError::InvalidConfig(text) if text.contains("buckets")));
    }
}

/// Prints the memory use of this process after each million requests. Run it alone, in
/// release mode: `cargo test --release --features metrics --test middleware_metrics
/// memory -- --ignored --nocapture`
#[cfg(unix)]
#[tokio::test]
#[ignore = "takes a minute; a measurement"]
async fn memory_stays_flat() {
    use dayzero::server::middleware::{Per, RateLimit, no_store, rate_limit};

    LazyLock::force(&METRICS);
    let by_path = Per::key(|request| Some(request.uri().path().to_owned()));
    let routes = Routes::default()
        .get("/items/{id}", async || {}, Access::Public)
        .layer(rate_limit("path", RateLimit::default(), by_path))
        .layer(no_store());
    let app = app(routes);
    let rss = || {
        let pid = std::process::id().to_string();
        let ps = std::process::Command::new("ps")
            .args(["-o", "rss=", "-p", &pid])
            .output();
        let text = String::from_utf8(ps.unwrap().stdout).unwrap();
        text.trim().parse::<u64>().unwrap() / 1024
    };
    let mut readings = Vec::new();
    for round in 0..8 {
        for index in 0..1_000_000 {
            call(&app, "GET", &format!("/items/{round}-{index}"), &[]).await;
        }
        // Until the next upkeep.
        sleep(Duration::from_secs(6)).await;
        readings.push(rss());
        println!("{} million requests: {} MB", round + 1, readings[round]);
    }
    assert!(readings[7] < readings[1] + 10, "{readings:?}");
}
