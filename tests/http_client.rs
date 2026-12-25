//! The outgoing HTTP client against a local server.
#![cfg(feature = "http")]

#[path = "support/http/mod.rs"]
mod support;

use std::time::{Duration, Instant};

use dayzero::config::HttpConfig;
use dayzero::context::RequestId;
use dayzero::http::{Http, HttpError};
use dayzero::runtime::Health;
use futures::{StreamExt, TryStreamExt};
use support::{Reply, Server};

fn client(config: HttpConfig) -> Http {
    Http::connect(&config).unwrap()
}

fn quick(timeout_secs: u64) -> Http {
    client(HttpConfig {
        timeout_secs,
        ..Default::default()
    })
}

/// Fails with `status` twice, then succeeds.
async fn flaky(status: u16) -> Server {
    Server::start(move |_, before| {
        if before < 2 {
            Reply::status(status)
        } else {
            Reply::status(200).body("done")
        }
    })
    .await
}

#[tokio::test]
async fn retries_temporary_statuses_when_the_method_is_idempotent() {
    for status in [429, 502, 503, 504] {
        let server = flaky(status).await;
        let response = quick(10).get(&server.url).send().await.unwrap();
        assert_eq!(response.text().await.unwrap(), "done", "{status}");
        assert_eq!(server.count(), 3);
    }
    for status in [400, 404, 409, 500, 501] {
        let server = flaky(status).await;
        let response = quick(10).get(&server.url).send().await.unwrap();
        assert_eq!(response.status().as_u16(), status);
        assert_eq!(server.count(), 1, "{status}");
    }
}

#[tokio::test]
async fn a_post_is_repeated_only_with_an_idempotency_key_or_consent() {
    let server = flaky(503).await;
    let http = quick(10);
    let response = http.post(&server.url).body("a").send().await.unwrap();
    assert_eq!(response.status(), 503);
    assert_eq!(server.count(), 1);

    let server = flaky(503).await;
    let request = http.post(&server.url).idempotency_key("order-1").body("a");
    assert_eq!(request.send().await.unwrap().status(), 200);
    let requests = server.requests();
    assert_eq!(requests.len(), 3);
    for request in &requests {
        assert_eq!(request.header("idempotency-key"), Some("order-1"));
        assert_eq!(request.body, b"a");
    }

    let server = flaky(503).await;
    let request = http.post(&server.url).body("a").repeatable();
    assert_eq!(request.send().await.unwrap().status(), 200);

    let server = flaky(503).await;
    assert_eq!(http.patch(&server.url).send().await.unwrap().status(), 503);
}

#[tokio::test]
async fn a_streamed_body_is_not_sent_twice() {
    let server = Server::start(|_, _| Reply::status(503)).await;
    let body = futures::stream::iter([Ok::<_, std::io::Error>("a")]);
    let request = quick(10)
        .put(&server.url)
        .header("content-length", "1")
        .body(reqwest::Body::wrap_stream(body));
    assert_eq!(request.send().await.unwrap().status(), 503);
    assert_eq!(server.count(), 1);
}

#[tokio::test]
async fn broken_connections_are_retried_and_then_reported() {
    let server = Server::start(|_, before| match before {
        0 => Reply::hang_up(),
        _ => Reply::status(200),
    })
    .await;
    assert!(quick(10).get(&server.url).send().await.is_ok());
    assert_eq!(server.count(), 2);

    let closed = {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap()
    };
    let error = quick(10)
        .get(format!("http://{closed}"))
        .send()
        .await
        .err()
        .unwrap();
    assert!(matches!(error, HttpError::Connection { .. }), "{error}");
    assert!(error.is_temporary());
}

#[tokio::test]
async fn follows_retry_after_within_limits() {
    let server = Server::start(|_, before| match before {
        0 => Reply::status(503).header("retry-after", "1"),
        _ => Reply::status(200),
    })
    .await;
    let start = Instant::now();
    assert_eq!(
        quick(10).get(&server.url).send().await.unwrap().status(),
        200
    );
    assert!(start.elapsed() >= Duration::from_secs(1));

    // Longer than we are willing to wait, and longer than the call may take.
    for (seconds, timeout) in [("31", 60), ("5", 2)] {
        let server =
            Server::start(move |_, _| Reply::status(429).header("retry-after", seconds)).await;
        let start = Instant::now();
        let response = quick(timeout).get(&server.url).send().await.unwrap();
        assert_eq!(response.status(), 429);
        assert_eq!(server.count(), 1);
        assert!(start.elapsed() < Duration::from_secs(1));
    }
}

#[tokio::test]
async fn one_time_limit_covers_every_attempt_and_the_body() {
    let slow = Server::start(|_, before| match before {
        0 => Reply::status(503).delay(Duration::from_millis(700)),
        _ => Reply::status(200).delay(Duration::from_secs(5)),
    })
    .await;
    let start = Instant::now();
    let error = quick(1).get(&slow.url).send().await.err().unwrap();
    assert!(matches!(error, HttpError::Timeout { .. }), "{error}");
    assert!(start.elapsed() < Duration::from_millis(1500));

    let stuck = Server::start(|_, _| {
        Reply::status(200)
            .body("half and half")
            .pause(Duration::from_secs(5))
    })
    .await;
    let response = quick(1).get(&stuck.url).send().await.unwrap();
    let error = response.bytes().await.unwrap_err();
    assert!(matches!(error, HttpError::Timeout { .. }), "{error}");
}

#[tokio::test]
async fn a_streamed_response_may_outlast_the_limit_but_not_stall() {
    let server = |pause| {
        Server::start(move |_, _| {
            Reply::status(200)
                .delay(Duration::from_millis(600))
                .body("0123456789")
                .pause(Duration::from_millis(pause))
        })
    };
    let steady = server(700).await;
    let response = quick(1).get(&steady.url).send_streaming().await.unwrap();
    let chunks: Vec<_> = response.stream().try_collect().await.unwrap();
    assert_eq!(chunks.concat(), b"0123456789");

    let stalled = server(5000).await;
    let response = quick(1).get(&stalled.url).send_streaming().await.unwrap();
    let last = response.stream().collect::<Vec<_>>().await.pop().unwrap();
    assert!(matches!(last, Err(HttpError::Timeout { .. })));
}

#[tokio::test]
async fn a_cut_off_body_is_an_error() {
    let server = Server::start(|_, _| Reply::status(200).body("abc").declared_length(10)).await;
    let response = quick(5).get(&server.url).send().await.unwrap();
    assert!(response.bytes().await.is_err());
}

#[tokio::test]
async fn responses_over_the_limit_are_refused() {
    let http = client(HttpConfig {
        max_response_bytes: 10,
        ..Default::default()
    });
    for (size, fits) in [(10, true), (11, false)] {
        let server = Server::start(move |request, _| {
            let reply = Reply::status(200).body(vec![b'a'; size]);
            match request.path() {
                "/unknown" => reply.unknown_length(),
                _ => reply,
            }
        })
        .await;
        for path in ["/known", "/unknown"] {
            let response = http.get(format!("{}{path}", server.url)).send().await;
            let result = response.unwrap().bytes().await;
            assert_eq!(result.is_ok(), fits, "{size} {path}");
            assert!(fits || matches!(result, Err(HttpError::TooLarge { limit: 10, .. })));
        }
    }
}

#[tokio::test]
async fn redirects_stay_on_the_same_host() {
    let other = Server::start(|_, _| Reply::status(200)).await;
    let elsewhere = other.url.clone();
    let server = Server::start(move |request, _| match request.path() {
        "/away" => Reply::status(307).header("location", format!("{elsewhere}/x")),
        "/here" => Reply::status(302).header("location", "/end"),
        "/loop" => Reply::status(302).header("location", "/loop"),
        _ => Reply::status(200).body("end"),
    })
    .await;
    let http = quick(5);
    let request = |path: &str| {
        http.get(format!("{}{path}", server.url))
            .header("x-api-key", "k-secret")
            .bearer_auth("t-secret")
    };
    let response = request("/away").send().await.unwrap();
    assert_eq!(response.status(), 307);
    assert!(matches!(
        response.error_for_status(),
        Err(HttpError::Status { status: 307, .. })
    ));
    assert_eq!(other.count(), 0, "the other host must never be called");

    let response = request("/here").send().await.unwrap();
    assert_eq!(response.text().await.unwrap(), "end");

    let before = server.count();
    assert_eq!(request("/loop").send().await.unwrap().status(), 302);
    assert_eq!(server.count() - before, 6);
}

#[tokio::test]
async fn errors_hide_paths_queries_and_credentials() {
    let secrets = ["s3cret", "hunter2", "T000"];
    let check = |text: String| {
        for secret in secrets {
            assert!(!text.contains(secret), "{text}");
        }
    };
    let server = Server::start(|request, _| {
        if request.path().contains("json") {
            Reply::status(200).body(r#"{"n": "s3cret"}"#)
        } else {
            Reply::hang_up()
        }
    })
    .await;
    let address = server.url.strip_prefix("http://").unwrap();
    let url = format!("http://user:hunter2@{address}/T000/json?token=s3cret");
    let http = client(HttpConfig {
        retries: 0,
        ..Default::default()
    });

    let error = http
        .get(url.replace("json", "gone"))
        .send()
        .await
        .err()
        .unwrap();
    assert!(error.to_string().contains(address));
    check(format!("{error} {error:?}"));

    #[derive(serde::Deserialize, Debug)]
    struct Number {
        #[allow(dead_code)]
        n: u32,
    }
    let response = http.get(&url).send().await.unwrap();
    let error = response.json::<Number>().await.unwrap_err();
    assert!(matches!(error, HttpError::Decode { .. }));
    check(format!("{error} {error:?}"));

    for bad in [
        "http://user:hunter2@host:port/?t=s3cret",
        "s3cret",
        "data:s3cret",
    ] {
        let error = http.get(bad).send().await.err().unwrap();
        assert!(matches!(error, HttpError::InvalidRequest(_)), "{error}");
        check(format!("{error} {error:?}"));
    }
    let request = http.get(&url).header("x-key", "s3cret\n");
    check(format!("{:?}", request.send().await.err().unwrap()));
}

#[tokio::test]
async fn passes_on_the_current_request_id() {
    let server = Server::start(|_, _| Reply::status(200)).await;
    let http = quick(5);
    http.get(&server.url).send().await.unwrap();
    let calls = async {
        http.get(&server.url).send().await.unwrap();
        let own = http.get(&server.url).header("x-request-id", "own");
        own.send().await.unwrap();
    };
    RequestId("req-7".into()).scope(calls).await;
    let requests = server.requests();
    let ids: Vec<_> = requests.iter().map(|r| r.header("x-request-id")).collect();
    assert_eq!(ids, [None, Some("req-7"), Some("own")]);
}

#[tokio::test]
async fn the_circuit_breaker_stops_calls_to_a_failing_host() {
    let failing = Server::start(|_, _| Reply::status(500)).await;
    let healthy = Server::start(|_, _| Reply::status(200)).await;
    let http = client(HttpConfig {
        circuit_breaker_failures: 2,
        ..Default::default()
    });
    for _ in 0..2 {
        assert_eq!(http.get(&failing.url).send().await.unwrap().status(), 500);
    }
    let error = http.get(&failing.url).send().await.err().unwrap();
    assert!(matches!(error, HttpError::CircuitOpen { .. }), "{error}");
    assert_eq!(failing.count(), 2);
    assert!(http.get(&healthy.url).send().await.is_ok());

    // Off by default.
    let http = quick(5);
    for _ in 0..10 {
        assert!(http.get(&failing.url).send().await.is_ok());
    }
}

#[tokio::test]
async fn settings_are_checked_and_have_defaults() {
    let config: HttpConfig = serde_json::from_str(r#"{"retries": 0}"#).unwrap();
    assert_eq!(config.timeout_secs, 30);
    // Settings that are read, and settings written in code.
    let zero = |change: fn(&mut HttpConfig)| {
        let mut config = HttpConfig::default();
        change(&mut config);
        config
    };
    for (name, config) in [
        ("connect_timeout_secs", zero(|c| c.connect_timeout_secs = 0)),
        ("timeout_secs", zero(|c| c.timeout_secs = 0)),
        ("max_response_bytes", zero(|c| c.max_response_bytes = 0)),
        (
            "circuit_breaker_cooldown_secs",
            zero(|c| c.circuit_breaker_cooldown_secs = 0),
        ),
    ] {
        let read = serde_json::from_value::<HttpConfig>(serde_json::json!({ name: 0 }));
        assert!(read.unwrap_err().to_string().contains("at least 1"));
        let error = Http::connect(&config).err().unwrap();
        assert!(error.to_string().contains(name), "{error}");
    }
    // The largest values must not overflow the clock.
    let server = Server::start(|_, _| Reply::status(200)).await;
    let http = client(HttpConfig {
        timeout_secs: u64::MAX,
        connect_timeout_secs: u64::MAX,
        circuit_breaker_failures: 1,
        circuit_breaker_cooldown_secs: u64::MAX,
        ..Default::default()
    });
    assert!(http.get(&server.url).send().await.is_ok());
}

#[tokio::test]
async fn health_and_service_errors() {
    let server = Server::start(|request, _| match request.path() {
        "/up" => Reply::status(204),
        _ => Reply::status(500),
    })
    .await;
    let http = quick(5);
    let check = |path: &str| {
        let check = http.health("billing", format!("{}{path}", server.url));
        async move { Health::new().check(check).run().await.is_healthy() }
    };
    assert!(check("/up").await);
    assert!(!check("/down").await);

    let status = |status| {
        dayzero::Error::from(HttpError::Status {
            target: "GET http://host".into(),
            status,
        })
        .status
    };
    assert_eq!(status(503), 503);
    assert_eq!(status(404), 500);
}
