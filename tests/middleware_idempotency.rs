//! Repeating requests with an idempotency key.

#[cfg(feature = "redis")]
#[path = "support/clients/mod.rs"]
mod clients;
#[path = "support/middleware/mod.rs"]
mod support;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use bytes::Bytes;
use dayzero::config::ServerConfig;
use dayzero::context::RequestId;
use dayzero::prelude::*;
use dayzero::server::middleware::{IdempotencyConfig, Per, body_limit, idempotency};
use dayzero::server::routes::Service;
use http::StatusCode;
use support::{Reply, call, request, send};
use tokio::time::{advance, sleep, timeout};

type Count = Arc<AtomicUsize>;

/// The handler answers with the number of the call. The body says how it behaves.
fn routes(config: IdempotencyConfig) -> (Routes, Count) {
    let count = Count::default();
    let calls = Arc::clone(&count);
    let handler = move |body: Bytes| {
        let call = calls.fetch_add(1, Ordering::SeqCst) + 1;
        async move {
            let answer = |status: u16| {
                let status = StatusCode::from_u16(status).unwrap();
                let mut response = (status, format!("call {call}")).into_response();
                let headers = response.headers_mut();
                headers.insert("x-call", call.into());
                headers.insert("set-cookie", "a=1".parse().unwrap());
                response
            };
            match &body[..] {
                b"slow" => {
                    sleep(Duration::from_secs(5)).await;
                    answer(201)
                }
                b"stuck" => std::future::pending().await,
                b"panic" => panic!("expected"),
                b"slow panic" => {
                    sleep(Duration::from_secs(5)).await;
                    panic!("nobody waits for this")
                }
                b"large" => "a".repeat(2000).into_response(),
                b"large stream" => {
                    let chunks =
                        (0..20).map(|_| Ok::<Bytes, std::io::Error>(vec![b'a'; 100].into()));
                    Response::new(Body::from_stream(futures::stream::iter(chunks)))
                }
                b"broken stream" => {
                    let chunk = Err::<Bytes, _>(std::io::Error::other("cut"));
                    Response::new(Body::from_stream(futures::stream::iter([chunk])))
                }
                b"events" => {
                    let endless = futures::stream::pending::<Result<Bytes, std::io::Error>>();
                    let mut response = Response::new(Body::from_stream(endless));
                    let headers = response.headers_mut();
                    headers.insert("content-type", "text/event-stream".parse().unwrap());
                    response
                }
                body => {
                    let text = std::str::from_utf8(body).unwrap_or_default();
                    answer(text.parse().unwrap_or(201))
                }
            }
        }
    };
    let routes = Routes::default()
        .post("/pay", handler.clone(), Access::Public)
        .get("/pay", handler.clone(), Access::Public)
        .post("/other", handler, Access::Public)
        .layer(idempotency(config, Per::caller()));
    (routes, count)
}

fn with_callers(mut clients: Clients, prefix: &str, routes: Routes) -> Service {
    clients.caller(async |token: Token| Ok(token.0.map(Caller::new)));
    let server = ServerConfig {
        key_prefix: prefix.into(),
        ..Default::default()
    };
    support::app_with(server, clients, routes)
}

fn app(config: IdempotencyConfig) -> (Service, Count) {
    let (routes, count) = routes(config);
    (with_callers(Clients::default(), "", routes), count)
}

fn small() -> IdempotencyConfig {
    IdempotencyConfig {
        max_response_bytes: 1000,
        ..Default::default()
    }
}

fn default_app() -> (Service, Count) {
    app(small())
}

async fn pay(app: &Service, key: &str, body: &str) -> Reply {
    send(
        app,
        request("POST", "/pay", &[("idempotency-key", key)], body),
    )
    .await
}

#[tokio::test]
async fn a_repeat_gets_the_first_response_without_the_handler() {
    let (app, count) = default_app();
    // Statuses that are the outcome of the request, including refusals.
    for (index, status) in ["200", "201", "403", "404", "422"].into_iter().enumerate() {
        let first = pay(&app, status, status).await;
        let again = pay(&app, status, status).await;
        assert_eq!(first.status.to_string(), status);
        assert_eq!(first.headers.get("idempotent-replayed"), None);
        assert_eq!((again.status, &again.body), (first.status, &first.body));
        assert_eq!(again.header("x-call"), first.header("x-call"));
        assert_eq!(again.header("content-type"), first.header("content-type"));
        assert_eq!(again.header("set-cookie"), "a=1");
        assert_eq!(again.header("idempotent-replayed"), "true");
        assert_eq!(count.load(Ordering::SeqCst), index + 1);
    }
}

#[tokio::test]
async fn failures_that_may_pass_are_handled_again() {
    let (app, _) = default_app();
    for status in ["500", "503", "408", "425", "429"] {
        let first = pay(&app, status, status).await;
        let again = pay(&app, status, status).await;
        assert_ne!(first.body, again.body, "{status}");
    }
    assert_eq!(pay(&app, "p", "panic").await.status, 500);
    assert_eq!(pay(&app, "p", "panic").await.status, 500, "not in progress");
    assert_eq!(pay(&app, "b", "broken stream").await.status, 500);
    assert_eq!(pay(&app, "b", "broken stream").await.status, 500);
}

/// The app has the layer around everything, so the access rule answers inside of it.
#[tokio::test]
async fn a_new_token_helps_after_a_401() {
    let count = Count::default();
    let calls = Arc::clone(&count);
    let handler = move || {
        let call = calls.fetch_add(1, Ordering::SeqCst) + 1;
        async move { format!("call {call}") }
    };
    let mut clients = Clients::default();
    clients.caller(async |token: Token| match token.0.as_deref() {
        Some("old") => Err(Error::unauthorized("The token has expired")),
        other => Ok(other.map(Caller::new)),
    });
    let routes = Routes::default().post("/pay", handler, Access::SignedIn);
    let layer = idempotency(small(), Per::client());
    let app = routes.connect_with(&clients, &[layer]).unwrap();
    for (token, status) in [("old", 401), ("new", 200), ("new", 200)] {
        let token = format!("Bearer {token}");
        let headers = [("idempotency-key", "k"), ("authorization", &*token)];
        let reply = call(&app, "POST", "/pay", &headers).await;
        assert_eq!(reply.status, status, "{token}: {}", reply.body);
    }
    assert_eq!(count.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn a_key_belongs_to_one_request_of_one_caller() {
    let (app, count) = default_app();
    pay(&app, "k", "a").await;
    let other = async |uri: &str, user: &str, body: &str| {
        let headers = [("idempotency-key", "k"), ("authorization", user)];
        send(&app, request("POST", uri, &headers, body)).await
    };
    for (uri, body) in [("/pay", "b"), ("/pay?x=1", "a"), ("/other", "a")] {
        let reply = other(uri, "", body).await;
        assert_eq!(reply.status, 422, "{uri} {body}");
        assert_eq!(reply.error()["code"], "IDEMPOTENCY_KEY_REUSED");
    }
    assert_eq!(count.load(Ordering::SeqCst), 1);
    assert_eq!(other("/pay", "Bearer bob", "a").await.body, "call 2");
}

#[tokio::test(start_paused = true)]
async fn of_two_at_once_only_one_is_handled() {
    let (app, count) = default_app();
    let second = async {
        sleep(Duration::from_secs(1)).await;
        pay(&app, "k", "slow").await
    };
    let (first, second) = tokio::join!(pay(&app, "k", "slow"), second);
    assert_eq!(first.body, "call 1");
    assert_eq!(second.status, 409);
    assert_eq!(second.error()["code"], "REQUEST_IN_PROGRESS");
    assert_eq!(second.header("retry-after"), "1");
    assert_eq!(pay(&app, "k", "slow").await.body, "call 1");
    assert_eq!(count.load(Ordering::SeqCst), 1);
}

#[tokio::test(start_paused = true)]
async fn a_client_that_gives_up_finds_the_result_when_it_retries() {
    let (app, count) = default_app();
    let gave_up = timeout(Duration::from_secs(1), pay(&app, "k", "slow")).await;
    assert!(gave_up.is_err());
    sleep(Duration::from_secs(10)).await;
    let retry = pay(&app, "k", "slow").await;
    assert_eq!(
        (retry.body.as_str(), count.load(Ordering::SeqCst)),
        ("call 1", 1)
    );
    assert_eq!(retry.header("idempotent-replayed"), "true");
}

#[cfg(feature = "redis")] // For the helper that reads the log.
#[tokio::test(start_paused = true)]
async fn a_panic_after_the_client_has_left_is_logged_and_frees_the_key() {
    let (app, count) = default_app();
    let (logs, _guard) = clients::Logs::capture();
    for call in 1..=2 {
        let gave_up = timeout(Duration::from_secs(1), pay(&app, "k", "slow panic")).await;
        assert!(gave_up.is_err());
        sleep(Duration::from_secs(10)).await;
        assert_eq!(count.load(Ordering::SeqCst), call);
        let text = logs.text();
        let lines = text.lines();
        let panics = lines.filter(|line| line.contains("nobody waits for this"));
        assert_eq!(panics.count(), call, "{text}");
    }
}

#[tokio::test(start_paused = true)]
async fn a_stuck_handler_is_dropped_and_the_key_is_free_again() {
    let (app, _) = default_app();
    let reply = pay(&app, "k", "stuck").await;
    assert_eq!(
        (reply.status, &reply.error()["code"]),
        (504, &"TIMEOUT".into())
    );
    let retry = pay(&app, "k", "stuck").await;
    assert_eq!(
        retry.status, 504,
        "handled again, not refused as in progress"
    );
}

#[tokio::test(start_paused = true)]
async fn responses_are_forgotten_after_the_configured_time() {
    let config = IdempotencyConfig {
        keep_secs: 100,
        ..small()
    };
    let (app, _) = app(config);
    pay(&app, "k", "").await;
    advance(Duration::from_secs(99)).await;
    assert_eq!(pay(&app, "k", "").await.body, "call 1");
    advance(Duration::from_secs(1)).await;
    assert_eq!(pay(&app, "k", "").await.body, "call 2");
}

#[tokio::test]
async fn a_response_that_is_too_large_is_sent_whole_but_its_work_is_not_repeated() {
    let (app, count) = default_app();
    for (index, body) in ["large", "large stream"].into_iter().enumerate() {
        let key = body.replace(' ', "-");
        assert_eq!(pay(&app, &key, body).await.body, "a".repeat(2000));
        let again = pay(&app, &key, body).await;
        assert_eq!(again.status, 409);
        assert_eq!(again.error()["code"], "RESPONSE_NOT_KEPT");
        assert_eq!(count.load(Ordering::SeqCst), index + 1);
    }
}

#[tokio::test]
async fn an_event_stream_is_passed_on_at_once() {
    let (app, _) = default_app();
    let request = request("POST", "/pay", &[("idempotency-key", "k")], "events");
    let response = timeout(Duration::from_secs(5), app.handle(request)).await;
    assert_eq!(response.expect("it waits for the end").status(), 200);
}

#[tokio::test]
async fn keys_are_checked_and_may_be_required() {
    let (optional, count) = default_app();
    for headers in [
        &[("idempotency-key", "")][..],
        &[("idempotency-key", "two words")],
        &[("idempotency-key", &"a".repeat(256))],
        &[("idempotency-key", "a"), ("idempotency-key", "b")],
    ] {
        let reply = send(&optional, request("POST", "/pay", headers, "")).await;
        assert_eq!(reply.status, 400, "{headers:?}");
    }
    assert_eq!(count.load(Ordering::SeqCst), 0);
    let without = |app: Service, method: &'static str| async move {
        send(&app, request(method, "/pay", &[], "")).await
    };
    assert_eq!(without(optional.clone(), "POST").await.body, "call 1");
    assert_eq!(without(optional, "POST").await.body, "call 2");

    let config = IdempotencyConfig {
        require_key: true,
        ..small()
    };
    let (required, _) = app(config);
    let reply = without(required.clone(), "POST").await;
    assert_eq!(
        (reply.status, &reply.error()["code"]),
        (400, &"INVALID_FORMAT".into())
    );
    assert_eq!(
        without(required, "GET").await.status,
        201,
        "reading is always safe"
    );
}

/// The key of a caller and that of an address are not the same, so a request must not be handled
/// while it is not known whose it is.
#[tokio::test]
async fn a_repeat_is_found_also_when_the_caller_was_not_known_for_a_moment() {
    // What the app's function says, call by call. Later it knows the caller.
    for (says, statuses) in [
        // The first request, or its repeat, meets a user database that is away.
        (&[503][..], [503, 201, 201]),
        (&[200, 503], [201, 503, 201]),
        (&[429], [429, 201, 201]),
        // A wrong token is for the access rule to report, and this route has none.
        (&[401, 401], [201, 201, 201]),
    ] {
        let asked = Count::default();
        let (routes, count) = routes(small());
        let mut clients = Clients::default();
        clients.caller(move |token: Token| {
            let says = says.get(asked.fetch_add(1, Ordering::SeqCst));
            async move {
                match says {
                    None | Some(200) => Ok(token.0.map(Caller::new)),
                    Some(status) => {
                        let error = Error::unauthorized("not now").with_status(*status);
                        Err::<Option<Caller>, _>(error)
                    }
                }
            }
        });
        let app = support::app_with(ServerConfig::default(), clients, routes);
        let headers = [("idempotency-key", "k"), ("authorization", "Bearer ada")];
        for status in statuses {
            let reply = send(&app, request("POST", "/pay", &headers, "201")).await;
            assert_eq!(reply.status, status, "{says:?}: {}", reply.body);
        }
        // Whoever has a wrong token has the key of the address, and then one of their own.
        let expected = if says.contains(&401) { 2 } else { 1 };
        assert_eq!(count.load(Ordering::SeqCst), expected, "{says:?}");
    }
}

#[tokio::test]
async fn safe_methods_ignore_the_key() {
    let (app, _) = default_app();
    let get = || {
        send(
            &app,
            request("GET", "/pay", &[("idempotency-key", "k")], ""),
        )
    };
    assert_ne!(get().await.body, get().await.body);
}

#[tokio::test]
async fn the_outer_body_limit_applies() {
    let (routes, count) = routes(small());
    let app = with_callers(Clients::default(), "", routes.layer(body_limit(5)));
    let reply = pay(&app, "k", "too long").await;
    assert_eq!(reply.error()["code"], "PAYLOAD_TOO_LARGE");
    assert_eq!(count.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn the_handler_still_knows_the_request() {
    let id = async || RequestId::current().map_or("none".into(), |RequestId(id)| id);
    let once = idempotency(IdempotencyConfig::default(), Per::client());
    let app = support::app(Routes::default().post("/", id, Access::Public).layer(once));
    let first = [("idempotency-key", "k"), ("x-request-id", "req-1")];
    assert_eq!(call(&app, "POST", "/", &first).await.body, "req-1");
    // A repeat gets the first answer, but is a request of its own.
    let second = [("idempotency-key", "k"), ("x-request-id", "req-2")];
    let again = call(&app, "POST", "/", &second).await;
    assert_eq!(
        (&*again.body, again.header("x-request-id")),
        ("req-1", "req-2")
    );
}

/// Clients with the Redis at this address, or `None` if it does not run.
#[cfg(feature = "redis")]
async fn redis_at(url: String) -> Option<Clients> {
    if !clients::available("Redis", &url).await {
        return None;
    }
    let redis = dayzero::config::RedisConfig {
        url,
        ..Default::default()
    };
    let redis = dayzero::redis::Redis::connect(&redis).await.unwrap();
    let mut clients = Clients::default();
    clients.insert(redis);
    Some(clients)
}

/// So short that nothing is left in Redis for long.
#[cfg(feature = "redis")]
fn short() -> IdempotencyConfig {
    IdempotencyConfig {
        keep_secs: 30,
        ..small()
    }
}

#[tokio::test]
async fn of_two_layers_around_a_route_only_the_outer_one_acts() {
    let twice = |config: IdempotencyConfig| {
        let (inner, count) = routes(config.clone());
        let outer = Routes::new("/v1").nest(inner);
        let outer = outer.layer(idempotency(config, Per::caller()));
        (outer, count)
    };
    let pay = async |app: &Service| {
        let headers = [("idempotency-key", "k")];
        send(app, request("POST", "/v1/pay", &headers, "201")).await
    };
    let (routes, count) = twice(small());
    #[allow(unused_mut)] // Without the feature, the memory is the only place.
    let mut apps = vec![(with_callers(Clients::default(), "", routes), count)];
    #[cfg(feature = "redis")]
    if let Some(clients) = redis_at(clients::redis_url()).await {
        let (routes, count) = twice(short());
        apps.push((
            with_callers(clients, &clients::unique("web"), routes),
            count,
        ));
    }
    for (app, count) in apps {
        let first = pay(&app).await;
        assert_eq!((first.status, &*first.body), (201, "call 1"));
        assert_eq!(pay(&app).await.body, "call 1");
        assert_eq!(count.load(Ordering::SeqCst), 1);
    }
}

/// Redis takes the key, but its answer comes too late for the request.
#[cfg(feature = "redis")]
#[tokio::test]
async fn a_key_is_free_again_after_redis_was_slow_once() {
    use std::sync::atomic::AtomicBool;
    use tokio::io::{AsyncReadExt, AsyncWriteExt, copy};
    use tokio::net::{TcpListener, TcpStream};

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let is_slow = Arc::new(AtomicBool::new(false));
    let slow = Arc::clone(&is_slow);
    tokio::spawn(async move {
        while let Ok((client, _)) = listener.accept().await {
            let url = clients::redis_url();
            let Ok(redis) = TcpStream::connect(clients::host_port(&url)).await else {
                return;
            };
            let (mut questions, mut client) = client.into_split();
            let (mut answers, mut redis) = redis.into_split();
            let slow = Arc::clone(&slow);
            tokio::spawn(async move { copy(&mut questions, &mut redis).await });
            tokio::spawn(async move {
                let mut answer = [0; 4096];
                while let Ok(length @ 1..) = answers.read(&mut answer).await {
                    if slow.swap(false, Ordering::SeqCst) {
                        sleep(Duration::from_millis(1500)).await;
                    }
                    if client.write_all(&answer[..length]).await.is_err() {
                        return;
                    }
                }
            });
        }
    });
    if !clients::available("Redis", &clients::redis_url()).await {
        return;
    }
    let clients = redis_at(format!("redis://{address}")).await.unwrap();
    let (routes, count) = routes(short());
    let app = with_callers(clients, &clients::unique("web"), routes);
    pay(&app, "another", "201").await;

    is_slow.store(true, Ordering::SeqCst);
    assert_eq!(pay(&app, "k", "201").await.status, 503);
    assert_eq!(count.load(Ordering::SeqCst), 1, "it was not handled");
    let retry = async {
        loop {
            let reply = pay(&app, "k", "201").await;
            if reply.status != 409 {
                return reply;
            }
            sleep(Duration::from_millis(100)).await;
        }
    };
    let retry = timeout(Duration::from_secs(10), retry).await;
    assert_eq!(retry.expect("the key stays taken").body, "call 2");
}

#[cfg(feature = "redis")]
#[tokio::test]
async fn copies_of_an_app_replay_each_others_answers() {
    let Some(redis) = redis_at(clients::redis_url()).await else {
        return;
    };
    let copy = |prefix: &str| {
        let (routes, count) = routes(short());
        (with_callers(redis.clone(), prefix, routes), count)
    };
    let prefix = clients::unique("web");
    let ((one, count), (two, other_count)) = (copy(&prefix), copy(&prefix));
    let first = pay(&one, "k", "201").await;
    let again = pay(&two, "k", "201").await;
    assert_eq!((again.status, &again.body), (first.status, &first.body));
    assert_eq!(again.header("set-cookie"), "a=1");
    assert_eq!(again.header("idempotent-replayed"), "true");
    let calls = [&count, &other_count].map(|count| count.load(Ordering::SeqCst));
    assert_eq!(calls, [1, 0]);

    let (another_app, count) = copy(&clients::unique("web"));
    pay(&another_app, "k", "201").await;
    assert_eq!(count.load(Ordering::SeqCst), 1);
}
