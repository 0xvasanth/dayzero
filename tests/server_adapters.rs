//! The same requests to the same routes, on every web framework and without one.

mod support {
    pub mod server;
}

use std::convert::Infallible;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bytes::Bytes;
use dayzero::context::RequestId;
use dayzero::prelude::*;
use dayzero::server::middleware::{IntoLayer, Next, time_limit};
use dayzero::server::routes::{BodyLimit, Peer, Service};
use futures::{Stream, StreamExt, stream};
use http::{HeaderMap, HeaderValue, StatusCode, Uri, header};
use serde::{Deserialize, Serialize};
use tokio::io::AsyncWriteExt;
use tokio::time::sleep;

use support::server::wire::{Answer, Client, ask, chunked, get};
use support::server::{Framework, LIMIT, Running};

/// What happened, in order.
#[derive(Clone, Default)]
struct Events(Arc<Mutex<Vec<String>>>);

impl Events {
    fn note(&self, event: impl Into<String>) {
        self.0.lock().unwrap().push(event.into());
    }

    /// Wait until this has happened.
    async fn wait(&self, event: &str) {
        let seen = async {
            while !self.0.lock().unwrap().iter().any(|known| known == event) {
                sleep(Duration::from_millis(5)).await;
            }
        };
        let seen = tokio::time::timeout(LIMIT, seen).await;
        assert!(seen.is_ok(), "no `{event}` in {:?}", self.0.lock().unwrap());
    }
}

/// Notes when it is dropped, and whether the work was done by then.
struct Watch(Events, &'static str, bool);

impl Watch {
    fn finish(mut self) {
        self.2 = true;
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        let end = if self.2 { "finished" } else { "dropped" };
        self.0.note(format!("{} {end}", self.1));
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Size {
    Small,
    Large,
}

#[derive(Debug, Deserialize)]
struct Find {
    #[serde(default)]
    text: String,
    limit: u32,
    #[serde(default)]
    tag: Vec<String>,
}

#[derive(Debug, Serialize, Deserialize)]
struct Order {
    item: String,
    count: u32,
}

#[derive(Deserialize)]
struct Ticks {
    count: usize,
    every_ms: u64,
}

async fn item(Path(id): Path<u64>) -> Json<serde_json::Value> {
    Json(serde_json::json!({ "id": id }))
}

async fn sized(Path((name, size)): Path<(String, Size)>) -> String {
    format!("{name} {size:?}")
}

async fn search(Query(find): Query<Find>) -> String {
    format!("{} {} {:?}", find.text, find.limit, find.tag)
}

async fn order(Json(order): Json<Order>) -> Result<(StatusCode, Json<Order>)> {
    if order.count == 0 {
        return Err(Error::not_found("order"));
    }
    Ok((StatusCode::CREATED, Json(order)))
}

/// Counts an upload as it arrives, without keeping it.
async fn upload(State(events): State<Events>, body: Body) -> Result<String> {
    let mut chunks = Box::pin(body.into_stream());
    let mut total = 0;
    while let Some(chunk) = chunks.next().await {
        let Ok(chunk) = chunk else {
            events.note("upload broke off");
            return Err(Error::not_found("rest of the upload"));
        };
        if total == 0 {
            events.note("upload began");
        }
        total += chunk.len();
    }
    Ok(total.to_string())
}

/// Sends back what a server could change on the way.
async fn echo(headers: HeaderMap, uri: Uri, bytes: Bytes) -> Response {
    let mut response = Response::new(bytes.into());
    let own = headers.iter();
    let own = own.filter(|(name, _)| name.as_str().starts_with("x-"));
    for (name, value) in own {
        response.headers_mut().append(name, value.clone());
    }
    let uri = HeaderValue::from_str(&uri.to_string()).unwrap();
    response.headers_mut().insert("x-uri", uri);
    for cookie in ["a=1", "b=2"] {
        let cookie = HeaderValue::from_static(cookie);
        response.headers_mut().append(header::SET_COOKIE, cookie);
    }
    response
}

async fn peer(peer: Option<Peer>) -> String {
    peer.map_or("nobody".into(), |peer| peer.0.ip().to_string())
}

async fn ticks(State(events): State<Events>, Query(ticks): Query<Ticks>) -> Response {
    let mut response = Response::new(Body::from_stream(tick(events, ticks)));
    let kind = HeaderValue::from_static("text/event-stream");
    response.headers_mut().insert(header::CONTENT_TYPE, kind);
    response
}

fn tick(events: Events, ticks: Ticks) -> impl Stream<Item = Result<Bytes, Infallible>> {
    let watch = Watch(events, "ticks", false);
    stream::unfold((0, watch), move |(at, watch)| async move {
        if at == ticks.count {
            watch.finish();
            return None;
        }
        sleep(Duration::from_millis(ticks.every_ms)).await;
        Some((Ok(format!("data: n {at}\n\n").into()), (at + 1, watch)))
    })
}

/// Endless data, to see whether a slow reader holds the producer back.
async fn flood(State(events): State<Events>) -> Response {
    let chunk = Bytes::from(vec![b'x'; 64 << 10]);
    Response::new(Body::from_stream(stream::repeat_with(move || {
        events.note("chunk");
        Ok::<_, Infallible>(chunk.clone())
    })))
}

/// Fails after the headers are gone.
async fn half() -> Response {
    let parts = [
        Ok(Bytes::from_static(b"first half")),
        Err(std::io::Error::other("the source broke")),
    ];
    // The first half gets out before the rest fails.
    let parts = stream::iter(parts).then(|part| async {
        sleep(Duration::from_millis(50)).await;
        part
    });
    Response::new(Body::from_stream(parts))
}

/// These two statuses have no body, whatever the handler says.
async fn no_content() -> (StatusCode, Body) {
    let chunks = stream::iter([Ok::<_, Infallible>(Bytes::from_static(b"for nobody"))]);
    (StatusCode::NO_CONTENT, Body::from_stream(chunks))
}

async fn not_modified() -> (StatusCode, &'static str) {
    (StatusCode::NOT_MODIFIED, "for nobody")
}

async fn slow(State(events): State<Events>) -> &'static str {
    let watch = Watch(events.clone(), "slow", false);
    events.note("slow began");
    sleep(Duration::from_secs(60)).await;
    watch.finish();
    "done"
}

async fn boom() -> &'static str {
    panic!("boom")
}

async fn me(caller: Caller, id: Option<RequestId>) -> String {
    let id = id.map(|id| id.0);
    format!("{}, request {}", caller.id(), id.unwrap_or_default())
}

async fn who_is_calling(token: Token) -> Result<Option<Caller>> {
    Ok(token.0.map(|id| match id.as_str() {
        "admin" => Caller::new(id).permissions(["admin"]),
        _ => Caller::new(id),
    }))
}

/// This route takes larger bodies.
async fn larger(mut request: Request, next: Next) -> Response {
    request.extensions_mut().insert(BodyLimit(1 << 20));
    next.run(request).await
}

async fn smaller(mut request: Request, next: Next) -> Response {
    request.extensions_mut().insert(BodyLimit(64 << 10));
    next.run(request).await
}

fn app(events: &Events) -> Service {
    let public = Access::Public;
    let echo = Routes::new("/echo").post("/", echo, public).layer(larger);
    let routes = Routes::new("/")
        .get("/items/{id}", item, public)
        .delete("/items/{id}", item, public)
        .get("/items/{name}/{size}", sized, public)
        .get(
            "/files/{*path}",
            async |Path(path): Path<String>| path,
            public,
        )
        .get("/search", search, public)
        .post("/orders", order, public)
        .post("/upload", upload, public)
        .get("/peer", peer, public)
        .get("/ticks", ticks, public)
        .get("/flood", flood, public)
        .get("/half", half, public)
        .get("/slow", slow, public)
        .get("/boom", boom, public)
        .get("/admin/me", me, Access::needs("admin"))
        .post("/admin/me", me, Access::needs("admin"))
        .get("/empty", async || StatusCode::NO_CONTENT, public)
        .get("/no-content", no_content, public)
        .get("/not-modified", not_modified, public)
        .nest(echo);
    let mut clients = Clients::default();
    clients.insert(events.clone());
    clients.caller(who_is_calling);
    routes
        .connect_with(&clients, &[smaller.into_layer()])
        .unwrap()
}

async fn everywhere() -> Vec<(Framework, Running, Events)> {
    let mut all = Vec::new();
    for framework in Framework::ALL {
        let events = Events::default();
        let server = framework.serve(app(&events)).await;
        all.push((*framework, server, events));
    }
    all
}

const JSON: &str = "content-type: application/json\r\n";

/// The requests, and the status that each gets.
fn cases() -> Vec<(&'static str, u16, Vec<u8>)> {
    let tea = br#"{"item":"tea","count":2}"#;
    let big = vec![b' '; 100 << 10];
    let mut fits = tea.to_vec();
    fits.resize(64 << 10, b' ');
    let mut over = fits.clone();
    over.push(b' ');
    let post = |body: &[u8]| ask("POST", "/orders", JSON, body);
    let odd = "x-a: 1\r\nx-a: 2\r\nx-b: caf\u{e9}\r\nX-C:  z \r\n";
    let key = "authorization: Bearer admin\r\nx-request-id: abc\r\n";
    let socket = "connection: upgrade\r\nupgrade: websocket\r\n";
    vec![
        ("path", 200, get("/items/42")),
        ("path: not a number", 422, get("/items/abc")),
        ("path: too big", 422, get("/items/99999999999999999999999")),
        ("path: two values", 200, get("/items/caf%C3%A9/small")),
        ("path: unknown variant", 422, get("/items/tea/huge")),
        ("path: encoded slash", 200, get("/files/a%2Fb/c%20d")),
        ("path: not UTF-8", 400, get("/files/%FF")),
        (
            "path: odd characters",
            200,
            get("/files/a;b=c,d'(e)!$&+*:@~"),
        ),
        (
            "query",
            200,
            get("/search?text=caf%C3%A9+x&limit=5&tag=a&tag=b"),
        ),
        ("query: field missing", 422, get("/search?text=a")),
        ("query: not a number", 422, get("/search?limit=x")),
        ("json", 201, post(tea)),
        ("json: bad syntax", 400, post(br#"{"item":"#)),
        (
            "json: wrong type",
            422,
            post(br#"{"item":"tea","count":"x"}"#),
        ),
        (
            "json: no content type",
            415,
            ask("POST", "/orders", "", tea),
        ),
        ("json: own error", 404, post(br#"{"item":"tea","count":0}"#)),
        (
            "json: chunked",
            201,
            chunked("/orders", JSON, &[&tea[..9], &tea[9..]]),
        ),
        ("limit: exactly", 201, post(&fits)),
        ("limit: one byte over", 413, post(&over)),
        ("limit: over", 413, post(&big)),
        (
            "limit: over, chunked",
            413,
            chunked("/orders", JSON, &[&big[..40 << 10], &big]),
        ),
        (
            "limit: raised by a layer",
            200,
            ask("POST", "/echo", "", &big),
        ),
        (
            "headers and cookies",
            200,
            ask("POST", "/echo?q=%20a", odd, b"hi"),
        ),
        ("peer", 200, get("/peer")),
        ("stream", 200, get("/ticks?count=3&every_ms=20")),
        ("stream that fails", 200, get("/half")),
        ("access: no key", 401, get("/admin/me")),
        (
            "access: wrong key",
            403,
            ask("GET", "/admin/me", "authorization: Bearer no\r\n", b""),
        ),
        (
            "access: right key, own id",
            200,
            ask("GET", "/admin/me", key, b""),
        ),
        ("panic", 500, get("/boom")),
        ("wrong method", 405, ask("PUT", "/items/42", "", b"")),
        (
            "wrong method, made up",
            405,
            ask("PURGE", "/items/42", "", b""),
        ),
        ("OPTIONS", 405, ask("OPTIONS", "/items/42", "", b"")),
        ("unknown path", 404, get("/nothing/here")),
        ("slash at the end", 404, get("/items/42/")),
        ("two slashes", 404, get("//items/42")),
        ("HEAD", 200, ask("HEAD", "/items/42", "", b"")),
        (
            "HEAD on a stream",
            200,
            ask("HEAD", "/ticks?count=3&every_ms=20", "", b""),
        ),
        ("204", 204, get("/empty")),
        ("204 with a body", 204, get("/no-content")),
        ("304 with a body", 304, get("/not-modified")),
        (
            "body beside the wish for a WebSocket",
            200,
            ask("POST", "/echo", socket, b"hello"),
        ),
        ("whole URL", 200, get("http://test/items/42")),
        ("HTTP/1.0", 200, b"GET /items/42 HTTP/1.0\r\n\r\n".to_vec()),
        (
            "HTTP/1.0 stream",
            200,
            b"GET /ticks?count=2&every_ms=20 HTTP/1.0\r\n\r\n".to_vec(),
        ),
        ("not HTTP", 400, b"hello\r\n\r\n".to_vec()),
    ]
}

/// Leave out how the server treats its connection, which is its own matter, and the time that an
/// error holds. An id that was made for the request is always called `made`.
fn comparable(mut answer: Answer) -> Answer {
    let mut own = vec!["connection", "keep-alive", "transfer-encoding"];
    let id = answer.header("x-request-id").unwrap_or_default().to_owned();
    if id.parse::<uuid::Uuid>().is_ok() {
        answer.body = answer.body.replace(&id, "made");
        for (_, value) in &mut answer.headers {
            if *value == id {
                *value = "made".to_owned();
            }
        }
    }
    if let Some((start, rest)) = answer.body.split_once(r#""timestamp":""#) {
        let (_, end) = rest.split_once('"').unwrap();
        answer.body = format!("{start}{end}");
        // The time is not always equally long.
        own.push("content-length");
    }
    answer
        .headers
        .retain(|(name, _)| !own.contains(&name.as_str()));
    answer
}

#[tokio::test]
async fn every_request_gets_the_same_answer_everywhere() {
    let servers = everywhere().await;
    let mut wrong = Vec::new();
    for (name, status, request) in cases() {
        let mut first: Option<Answer> = None;
        for (framework, server, _) in &servers {
            let mut client = Client::connect(server.addr).await;
            client.send(&request).await;
            let answer = client.answer(request.starts_with(b"HEAD")).await;
            let answer = comparable(answer);
            let first = first.get_or_insert_with(|| answer.clone());
            if answer.status != Some(status) || answer != *first {
                let mut shown = answer;
                shown.body.truncate(200);
                wrong.push(format!("{name} on {framework:?}, not {status}: {shown:?}"));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[tokio::test]
async fn answers_hold_what_was_sent() {
    for (framework, server, _) in everywhere().await {
        let mut client = Client::connect(server.addr).await;
        let odd = "x-a: 1\r\nx-a: 2\r\n";
        client.send(&ask("POST", "/echo?q=%20a", odd, b"hi")).await;
        let answer = client.answer(false).await;
        let all = |wanted: &str| -> Vec<_> {
            let headers = answer.headers.iter();
            let same = headers.filter(|(name, _)| name == wanted);
            same.map(|(_, value)| value.clone()).collect()
        };
        assert_eq!(all("set-cookie"), ["a=1", "b=2"], "{framework:?}");
        assert_eq!(all("x-a"), ["1", "2"], "{framework:?}");
        assert_eq!(all("x-uri"), ["/echo?q=%20a"], "{framework:?}");
        assert_eq!(answer.body, "hi", "{framework:?}");
        assert_eq!(client.get("/peer").await.body, "127.0.0.1");
        let answer = client.get("/files/a%2Fb/c%20d").await;
        assert_eq!(answer.body, "a/b/c d", "{framework:?}");
        client.send(&ask("HEAD", "/items/42", "", b"")).await;
        let answer = client.answer(true).await;
        assert_eq!(answer.header("content-length"), Some("9"), "{framework:?}");
        server.stop().await;
    }
}

#[tokio::test]
async fn a_client_notices_an_answer_that_breaks_off() {
    for (framework, server, _) in everywhere().await {
        let mut client = Client::connect(server.addr).await;
        let answer = client.get("/half").await;
        assert_eq!(answer.body, "first half", "{framework:?}");
        assert!(
            !answer.complete,
            "{framework:?}: half an answer looks whole"
        );
        server.stop().await;
    }
}

/// What a filter leaves of a line that it drops. Written as a chunk, it is the end of the answer.
#[tokio::test]
async fn a_chunk_without_bytes_does_not_end_an_answer() {
    async fn parts(Path((order, wait)): Path<(String, u64)>) -> Response {
        // `-` stands for a chunk without bytes.
        let parts: Vec<_> = order
            .chars()
            .map(|c| c.to_string().replace('-', ""))
            .collect();
        let parts = stream::iter(parts).then(move |part| async move {
            if wait > 0 {
                sleep(Duration::from_millis(wait)).await;
            }
            Ok::<_, Infallible>(Bytes::from(part))
        });
        Response::new(Body::from_stream(parts))
    }
    let routes = Routes::new("/").get("/{order}/{wait}", parts, Access::Public);
    let service = routes.connect(&Clients::default()).unwrap();
    for framework in Framework::ALL {
        let server = framework.serve(service.clone()).await;
        for order in ["a-b", "-ab", "ab-", "a--b-c", "--"] {
            for wait in [0, 5] {
                let shown = format!("{framework:?}, {order} every {wait} ms");
                let whole = order.replace('-', "");
                let path = format!("/{order}/{wait}");
                let mut client = Client::connect(server.addr).await;
                // Twice, because what is left of an answer would be the start of the next one.
                for _ in 0..2 {
                    let answer = client.get(&path).await;
                    assert!(answer.complete, "{shown}: {answer:?}");
                    assert_eq!(answer.body, whole, "{shown}");
                }
                let mut client = Client::connect(server.addr).await;
                let old = format!("GET {path} HTTP/1.0\r\n\r\n");
                client.send(old.as_bytes()).await;
                let answer = client.rest().await;
                let (_, body) = answer.split_once("\r\n\r\n").unwrap();
                assert_eq!(body, whole, "{shown}, HTTP/1.0");
            }
        }
        server.stop().await;
    }
}

/// A handler that hands an upload on, such as to a bucket, may need its length.
#[tokio::test]
async fn a_body_that_arrives_slowly_still_has_its_length() {
    let routes = Routes::new("/").post("/", async |body: Body| body, Access::Public);
    let service = routes.connect(&Clients::default()).unwrap();
    for framework in Framework::ALL {
        let server = framework.serve(service.clone()).await;
        for (request, length) in [
            (ask("POST", "/", "", &[b'x'; 100]), Some("100")),
            (chunked("/", "", &[&[b'x'; 60], &[b'x'; 40]]), None),
        ] {
            let mut client = Client::connect(server.addr).await;
            let (start, rest) = request.split_at(request.len() - 50);
            client.send(start).await;
            // The answer begins before the rest arrives, or the test would show nothing.
            assert!(client.until("\r\n\r\n").await, "{framework:?}");
            client.send(rest).await;
            let answer = client.answer(false).await;
            assert_eq!(answer.header("content-length"), length, "{framework:?}");
            assert_eq!(answer.body, "x".repeat(100), "{framework:?}");
            assert!(answer.complete, "{framework:?}");
        }
        server.stop().await;
    }
}

/// HTTP/1.0 has no chunks. Such a client would take their lengths for a part of the body, and
/// knows the end of an answer without a length only by the end of the connection.
#[tokio::test]
async fn a_stream_for_an_old_client_has_no_chunks_and_ends_the_connection() {
    for (framework, server, _) in everywhere().await {
        for keep in ["", "connection: keep-alive\r\n"] {
            let mut client = Client::connect(server.addr).await;
            let head = "/ticks?count=2&every_ms=20 HTTP/1.0\r\n";
            client
                .send(format!("GET {head}{keep}\r\n").as_bytes())
                .await;
            let answer = client.rest().await;
            let (head, body) = answer.split_once("\r\n\r\n").unwrap();
            let shown = format!("{framework:?}, {keep:?}: {head}");
            assert_eq!(body, "data: n 0\n\ndata: n 1\n\n", "{shown}");
            let head = head.to_lowercase();
            assert!(!head.contains("transfer-encoding"), "{shown}");
        }
        // With a length, the connection can stay open for more.
        let mut client = Client::connect(server.addr).await;
        let request = b"GET /items/1 HTTP/1.0\r\nconnection: keep-alive\r\n\r\n";
        for _ in 0..2 {
            assert!(client.send(request).await);
            let answer = client.answer(false).await;
            assert_eq!(answer.body, r#"{"id":1}"#, "{framework:?}");
        }
        server.stop().await;
    }
}

#[tokio::test]
async fn a_handler_stops_when_its_client_leaves() {
    for (framework, server, events) in everywhere().await {
        let mut client = Client::connect(server.addr).await;
        client.send(&get("/slow")).await;
        events.wait("slow began").await;
        drop(client);
        events.wait("slow dropped").await;

        // It sends nothing more, but would still read. That also counts as leaving.
        events.0.lock().unwrap().clear();
        let mut client = Client::connect(server.addr).await;
        client.send(&get("/slow")).await;
        events.wait("slow began").await;
        client.stream.shutdown().await.unwrap();
        events.wait("slow dropped").await;

        for every_ms in ["20", "60000"] {
            events.0.lock().unwrap().clear();
            let mut client = Client::connect(server.addr).await;
            let path = format!("/ticks?count=1000&every_ms={every_ms}");
            client.send(&get(&path)).await;
            assert!(client.until("\r\n\r\n").await, "{framework:?}");
            drop(client);
            events.wait("ticks dropped").await;
        }
        server.stop().await;
    }
}

#[tokio::test]
async fn bodies_and_answers_move_while_they_are_made() {
    for (framework, server, events) in everywhere().await {
        // An upload is read while the client still sends it.
        let mut client = Client::connect(server.addr).await;
        let head = "POST /upload HTTP/1.1\r\nhost: t\r\ntransfer-encoding: chunked\r\n\r\n";
        client.send(head.as_bytes()).await;
        client.send(b"5\r\nhello\r\n").await;
        events.wait("upload began").await;
        let large = [&b"100000\r\n"[..], &vec![b'x'; 1 << 20], b"\r\n0\r\n\r\n"].concat();
        client.send(&large).await;
        let answer = client.answer(false).await;
        assert_eq!(answer.body, (5 + (1 << 20)).to_string(), "{framework:?}");

        // The first event arrives long before the last one is made.
        client.send(&get("/ticks?count=2&every_ms=300")).await;
        assert!(client.until("n 0").await, "{framework:?}");
        assert!(!events.0.lock().unwrap().contains(&"ticks finished".into()));
        assert!(client.until("n 1").await, "{framework:?}");

        // A client that does not read holds the producer back.
        let mut client = Client::connect(server.addr).await;
        client.send(&get("/flood")).await;
        let made = || {
            events
                .0
                .lock()
                .unwrap()
                .iter()
                .filter(|e| *e == "chunk")
                .count()
        };
        events.wait("chunk").await;
        let mut before = 0;
        while before != made() {
            before = made();
            sleep(Duration::from_millis(200)).await;
        }
        assert!(
            before < 1000,
            "{framework:?} made {before} chunks for nobody"
        );
        drop(client);
        server.stop().await;
    }
}

#[tokio::test]
async fn slow_and_broken_clients_harm_nobody_else() {
    for (framework, server, events) in everywhere().await {
        // The body ends early.
        for (path, status) in [("/orders", 400), ("/upload", 404)] {
            let mut client = Client::connect(server.addr).await;
            let head = format!("POST {path} HTTP/1.1\r\nhost: t\r\n{JSON}");
            let head = head + "content-length: 100\r\n\r\n{\"it";
            client.send(head.as_bytes()).await;
            client.stream.shutdown().await.unwrap();
            let answer = client.answer(false).await.status;
            // Some answer, and some close at once: the client has left.
            let known = answer.is_none() || answer == Some(status);
            assert!(known, "{framework:?}, {path}: {answer:?}");
        }
        // One that sends its request a byte at a time.
        let mut client = Client::connect(server.addr).await;
        for byte in ask("POST", "/orders", JSON, br#"{"item":"a","count":1}"#) {
            client.send(&[byte]).await;
            sleep(Duration::from_millis(1)).await;
        }
        assert_eq!(
            client.answer(false).await.status,
            Some(201),
            "{framework:?}"
        );
        let mut client = Client::connect(server.addr).await;
        assert_eq!(client.get("/items/1").await.status, Some(200));
        drop(events);
        server.stop().await;
    }
}

/// Many clients read nothing before they have written everything, and give up if they cannot.
#[tokio::test]
async fn a_client_can_finish_a_body_that_is_refused() {
    // More than the buffers on the way can hold.
    let large = vec![b' '; 8 << 20];
    let parts: Vec<_> = large.chunks(1 << 20).collect();
    let asks = format!("{JSON}expect: 100-continue\r\n");
    for (framework, server, _) in everywhere().await {
        for (what, request, status) in [
            ("with its length", ask("POST", "/orders", JSON, &large), 413),
            ("in chunks", chunked("/orders", JSON, &parts), 413),
            ("asking first", chunked("/orders", &asks, &parts), 413),
            ("not signed in", ask("POST", "/admin/me", "", &large), 401),
            ("no such route", ask("POST", "/nothing", "", &large), 404),
        ] {
            let mut client = Client::connect(server.addr).await;
            let sent = client.send(&request).await;
            assert!(sent, "{framework:?}, {what}: the connection was closed");
            let mut answer = client.answer(false).await;
            if answer.status == Some(100) {
                answer = client.answer(false).await;
            }
            assert_eq!(answer.status, Some(status), "{framework:?}, {what}");
        }
        server.stop().await;
    }
}

#[tokio::test]
async fn a_client_cannot_go_on_sending_what_is_refused() {
    for (framework, server, _) in everywhere().await {
        let mut client = Client::connect(server.addr).await;
        let head = format!("content-length: {}\r\n", u32::MAX);
        let head = format!("POST /orders HTTP/1.1\r\nhost: t\r\n{JSON}{head}\r\n");
        client.send(head.as_bytes()).await;
        assert_eq!(client.answer(false).await.status, Some(413));
        let endless = async {
            while client.send(b"more").await {
                sleep(Duration::from_millis(5)).await;
            }
        };
        let ended = tokio::time::timeout(LIMIT, endless).await;
        assert!(ended.is_ok(), "{framework:?} still reads");
        server.stop().await;
    }
}

#[tokio::test]
async fn a_client_that_asks_first_is_not_told_to_send_what_nobody_reads() {
    let ignores = async |body: Body| {
        drop(body);
        sleep(Duration::from_millis(100)).await;
    };
    let routes = Routes::new("/").post("/", ignores, Access::Public);
    let service = routes.connect(&Clients::default()).unwrap();
    // Actix always asks for the body.
    let others = Framework::ALL
        .iter()
        .filter(|one| format!("{one:?}") != "Actix");
    for framework in others {
        let server = framework.serve(service.clone()).await;
        let mut client = Client::connect(server.addr).await;
        let head =
            "POST / HTTP/1.1\r\nhost: t\r\ncontent-length: 9\r\nexpect: 100-continue\r\n\r\n";
        client.send(head.as_bytes()).await;
        assert_eq!(
            client.answer(false).await.status,
            Some(200),
            "{framework:?}"
        );
        server.stop().await;
    }
}

/// The client says that 100 bytes follow, and sends one.
#[tokio::test]
async fn a_body_that_does_not_arrive_holds_nothing_up() {
    let routes = Routes::new("/").post("/", async |body: Bytes| body, Access::SignedIn);
    let mut clients = Clients::default();
    clients.caller(who_is_calling);
    let limit = time_limit(Duration::from_millis(200));
    let service = routes.connect_with(&clients, &[limit]).unwrap();
    for framework in Framework::ALL {
        let server = framework.serve(service.clone()).await;
        let mut open = Vec::new();
        for (key, code) in [
            ("", "UNAUTHORIZED"),
            ("authorization: Bearer ann\r\n", "TIMEOUT"),
        ] {
            let mut client = Client::connect(server.addr).await;
            let head = format!("POST / HTTP/1.1\r\nhost: t\r\n{key}content-length: 100\r\n\r\na");
            client.send(head.as_bytes()).await;
            let answer = client.answer(false).await;
            assert!(answer.body.contains(code), "{framework:?}: {answer:?}");
            open.push(client);
        }
        // Not even the stop waits for the rest.
        server.stop().await;
    }
}

#[tokio::test]
async fn a_connection_can_be_used_again() {
    for (framework, server, _) in everywhere().await {
        // Several requests at once are answered in order.
        let mut client = Client::connect(server.addr).await;
        let both = [get("/items/1"), get("/items/2"), get("/items/3")].concat();
        client.send(&both).await;
        for id in 1..=3 {
            let answer = client.answer(false).await;
            assert_eq!(answer.body, format!(r#"{{"id":{id}}}"#), "{framework:?}");
        }
        // A panic that a layer turned into an answer does not end it.
        assert_eq!(client.get("/boom").await.status, Some(500));
        assert_eq!(client.get("/items/4").await.status, Some(200));
        // Nor does a body that is not sent, or one that nobody reads.
        for (request, status) in [
            (get("/no-content"), 204),
            (get("/not-modified"), 304),
            (ask("POST", "/admin/me", "", b"hello"), 401),
            (ask("POST", "/nothing", "", b"hello"), 404),
        ] {
            client.send(&request).await;
            let answer = client.answer(false).await;
            assert_eq!(answer.status, Some(status), "{framework:?}");
            assert_eq!(answer.header("connection"), None, "{framework:?}, {status}");
            let next = client.get("/items/5").await;
            assert_eq!(next.body, r#"{"id":5}"#, "{framework:?} after {status}");
        }

        // The client asks before it sends a body.
        for (length, first, then) in [(24, 100, Some(201)), (200_000, 413, None)] {
            let mut client = Client::connect(server.addr).await;
            let head = format!("content-length: {length}\r\nexpect: 100-continue\r\n");
            let head = format!("POST /orders HTTP/1.1\r\nhost: t\r\n{JSON}{head}\r\n");
            client.send(head.as_bytes()).await;
            let mut answer = client.answer(false).await.status;
            if then.is_none() && answer == Some(100) {
                // Actix always wants the body, and refuses it when it arrives.
                client.send(&vec![b' '; length]).await;
                answer = client.answer(false).await.status;
            }
            assert_eq!(answer, Some(first), "{framework:?}, {length}");
            if let Some(then) = then {
                client.send(br#"{"item":"tea","count":2}"#).await;
                let answer = client.answer(false).await.status;
                assert_eq!(answer, Some(then), "{framework:?}");
            }
        }
        server.stop().await;
    }
}
