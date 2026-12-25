//! Time limits, body limits, caching headers and client addresses.

#[path = "support/middleware/mod.rs"]
mod support;

use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use dayzero::config::ServerConfig;
use dayzero::prelude::*;
use dayzero::server::middleware::{ClientIp, body_limit, no_store, time_limit};
use dayzero::server::routes::Peer;
use http::header;
use support::{app, app_with, call, request, send};
use tokio::time::{Instant, sleep};

#[tokio::test(start_paused = true)]
async fn a_slow_handler_is_dropped_and_a_slow_stream_is_not() {
    let dropped = Arc::new(());
    let held = Arc::clone(&dropped);
    let slow = move || {
        let held = Arc::clone(&held);
        async move {
            sleep(Duration::from_secs(60)).await;
            drop(held);
        }
    };
    let stream = async || {
        let chunks = futures::stream::once(async {
            sleep(Duration::from_secs(60)).await;
            Ok::<_, std::io::Error>("late".into())
        });
        Response::new(Body::from_stream(chunks))
    };
    let routes =
        Routes::default()
            .get("/slow", slow, Access::Public)
            .get("/stream", stream, Access::Public);
    let app = app(routes);
    let start = Instant::now();
    let reply = call(&app, "GET", "/slow", &[("x-request-id", "req-1")]).await;
    assert_eq!(start.elapsed(), Duration::from_secs(30), "the default");
    assert_eq!(reply.refusal(), (504, "TIMEOUT".into()));
    assert_eq!(reply.error()["request_id"], "req-1");
    assert_eq!(
        Arc::strong_count(&dropped),
        2,
        "only the route still holds it"
    );
    assert_eq!(call(&app, "GET", "/stream", &[]).await.body, "late");
}

#[tokio::test(start_paused = true)]
async fn the_innermost_time_limit_wins() {
    let work = async || sleep(Duration::from_secs(60)).await;
    let limited = |base, limit| {
        let routes = Routes::new(base).get("/", work, Access::Public);
        routes.layer(time_limit(Duration::from_secs(limit)))
    };
    let routes = || {
        Routes::default()
            .nest(limited("/faster", 5))
            .nest(limited("/longer", 90))
            .nest(limited("/none", 0))
            // Three limits: the one around the group does not count either.
            .nest(limited("/twice", 90).layer(time_limit(Duration::from_secs(10))))
            .get("/default", work, Access::Public)
    };
    let without = ServerConfig {
        time_limit_secs: 0,
        ..Default::default()
    };
    let without = app_with(without, Clients::default(), routes());
    let with = app(routes());
    for (app, path, status, seconds) in [
        (&with, "/faster", 504, 5),
        (&with, "/longer", 200, 60),
        (&with, "/none", 200, 60),
        (&with, "/twice", 200, 60),
        (&with, "/default", 504, 30),
        (&without, "/default", 200, 60),
        (&without, "/faster", 504, 5),
    ] {
        let start = Instant::now();
        assert_eq!(call(app, "GET", path, &[]).await.status, status, "{path}");
        assert_eq!(start.elapsed(), Duration::from_secs(seconds), "{path}");
    }
}

#[tokio::test]
async fn the_innermost_body_limit_wins() {
    let read = async |body: Bytes| body.len().to_string();
    let large = Routes::new("/large").post("/", read, Access::Public);
    let routes = Routes::default()
        .post("/small", read, Access::Public)
        .nest(large.layer(body_limit(100)))
        .layer(body_limit(10))
        .post("/setting", read, Access::Public);
    let server = ServerConfig {
        body_limit_bytes: 50,
        ..Default::default()
    };
    let app = app_with(server, Clients::default(), routes);
    for (path, size, status) in [
        ("/small", 10, 200),
        ("/small", 11, 413),
        ("/large", 100, 200),
        ("/large", 101, 413),
        ("/setting", 50, 200),
        ("/setting", 51, 413),
    ] {
        let reply = send(&app, request("POST", path, &[], &"a".repeat(size))).await;
        assert_eq!(reply.status, status, "{path} with {size}");
    }
}

#[tokio::test]
async fn a_raw_body_is_left_to_the_handler() {
    // The limit is for arguments that collect the body.
    let routes =
        Routes::default().post("/", async |body: Body| Response::new(body), Access::Public);
    let app = app(routes.layer(body_limit(1)));
    let reply = send(&app, request("POST", "/", &[], "long")).await;
    assert_eq!(reply.body, "long");
}

#[tokio::test]
async fn no_store_keeps_a_header_from_the_handler() {
    let own = async || {
        let mut response = Response::default();
        let value = "max-age=60".parse().unwrap();
        response.headers_mut().insert(header::CACHE_CONTROL, value);
        response
    };
    let routes = Routes::default()
        .get("/plain", async || {}, Access::Public)
        .get("/own", own, Access::Public)
        .layer(no_store());
    let app = app(routes);
    for (path, expected) in [("/plain", "no-store"), ("/own", "max-age=60")] {
        let reply = call(&app, "GET", path, &[]).await;
        assert_eq!(reply.header("cache-control"), expected);
    }
}

#[tokio::test]
async fn the_client_is_whoever_the_trusted_proxies_say() {
    let show = async |ClientIp(address): ClientIp| format!("{address:?}");
    for (trusted_proxies, expected) in [(0, "10.0.0.1"), (1, "1.1.1.1"), (2, "6.6.6.6")] {
        let server = ServerConfig {
            trusted_proxies,
            ..Default::default()
        };
        let routes = Routes::default().get("/", show, Access::Public);
        let app = app_with(server, Clients::default(), routes);
        let mut request = request("GET", "/", &[("x-forwarded-for", "6.6.6.6, 1.1.1.1")], "");
        let peer = Peer("10.0.0.1:5000".parse().unwrap());
        request.extensions_mut().insert(peer);
        assert_eq!(send(&app, request).await.body, format!("Some({expected})"));
    }
}
