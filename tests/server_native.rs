//! Routes written directly in a web framework, next to those of dayzero.
#![cfg(all(feature = "axum", feature = "actix"))]

mod support {
    pub mod server;
}

use std::io::{self, Write};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bytes::Bytes;
use dayzero::config::{Config, ServerConfig};
use dayzero::context::RequestId;
use dayzero::prelude::*;
use dayzero::server::adapters::{Server, Serving};
use dayzero::server::middleware::{
    ClientIp, IdempotencyConfig, IntoLayer, Layer, Next, Per, idempotency,
};
use dayzero::server::routes::{Extension, MatchedRoute, Service};
use dayzero::{Actix, Axum};
use futures::{SinkExt, Stream, StreamExt, stream};
use http::StatusCode;
use tokio_tungstenite::client_async;
use tokio_tungstenite::tungstenite::{Message, client::IntoClientRequest};
use tower_http::timeout::TimeoutLayer;

use support::server::wire::{Client, ask, chunked, get};
use support::server::{Framework, LIMIT, Running, no_delay, start};

#[derive(Clone)]
struct Greeting(&'static str);

/// What the native handlers did, in order.
#[derive(Clone, Default)]
struct Diary(Arc<Mutex<Vec<&'static str>>>);

impl Diary {
    fn note(&self, event: &'static str) {
        self.0.lock().unwrap().push(event);
    }

    /// Wait until this has happened.
    async fn wait(&self, event: &str) {
        let seen = async {
            while !self.0.lock().unwrap().contains(&event) {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        };
        let seen = tokio::time::timeout(LIMIT, seen).await;
        assert!(seen.is_ok(), "no `{event}` in {:?}", self.0.lock().unwrap());
    }

    /// Takes a while, and notes when it is dropped before that.
    async fn pay(self) -> &'static str {
        struct Unpaid(Option<Diary>);
        impl Drop for Unpaid {
            fn drop(&mut self) {
                if let Some(diary) = &self.0 {
                    diary.note("dropped");
                }
            }
        }
        let mut unpaid = Unpaid(Some(self.clone()));
        self.note("began");
        tokio::time::sleep(Duration::from_millis(300)).await;
        self.note("paid");
        unpaid.0 = None;
        "paid"
    }
}

async fn broken() -> &'static str {
    tracing::warn!("before the panic");
    panic!("expected")
}

/// Panics after the first half of the answer is on its way.
fn half() -> impl Stream<Item = io::Result<bytes::Bytes>> {
    let first = stream::iter([Ok("first half".into())]);
    first.chain(stream::once(async {
        tokio::time::sleep(Duration::from_millis(50)).await;
        panic!("expected")
    }))
}

/// All that this test program logs. Actix runs its handlers on threads of its own, so the lines
/// of one test cannot be kept apart.
#[derive(Clone, Default)]
struct Logs(Arc<Mutex<Vec<u8>>>);

impl Write for Logs {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

mod on_axum {
    use std::net::SocketAddr;

    use axum::extract::ws::WebSocketUpgrade;
    use axum::extract::{ConnectInfo, DefaultBodyLimit, MatchedPath, Path};
    use axum::routing::{get, post};
    use axum::{Extension, Router};

    use super::*;

    async fn item(
        Path(id): Path<u64>,
        Extension(caller): Extension<Caller>,
        Extension(RequestId(request)): Extension<RequestId>,
    ) -> String {
        let current = RequestId::current().unwrap().0;
        format!("{id} for {}, {request} is {current}", caller.id())
    }

    async fn socket(upgrade: WebSocketUpgrade) -> axum::response::Response {
        upgrade.on_upgrade(|mut socket| async move {
            while let Some(Ok(message)) = socket.recv().await {
                if socket.send(message).await.is_err() {
                    return;
                }
            }
        })
    }

    pub async fn protected() -> Result<Router> {
        let small = post(async |body: String| body).layer(DefaultBodyLimit::max(4));
        Ok(Router::new()
            .route("/native/item/{id}", get(item))
            .route("/native/small", small)
            .route("/native/socket", get(socket)))
    }

    pub async fn public(State(greeting): State<Greeting>) -> Result<Router> {
        let connection = async |ConnectInfo(peer): ConnectInfo<SocketAddr>, path: MatchedPath| {
            format!("{} at {}", peer.ip(), path.as_str())
        };
        let slow = async || tokio::time::sleep(Duration::from_secs(60)).await;
        Ok(Router::new()
            .route("/old/greeting", get(move || async move { greeting.0 }))
            .route(
                "/old/half",
                get(async || axum::body::Body::from_stream(half())),
            )
            .route("/old/echo", post(async |body: String| body))
            .route("/old/connection", get(connection))
            .route("/old/slow", get(slow))
            .route(
                "/old/refused",
                get(async || (StatusCode::FORBIDDEN, "refused")),
            )
            .route("/notes/{id}", get(async || "an old note"))
            .fallback(async || "never seen"))
    }

    pub async fn payments(State(diary): State<Diary>) -> Result<Router> {
        Ok(Router::new()
            .route("/broken", get(broken))
            .route("/native", get(async || "native"))
            .route("/pay", post(move || diary.pay())))
    }
}

mod on_actix {
    use actix_web::body::BoxBody;
    use actix_web::dev::{ServiceRequest, ServiceResponse};
    use actix_web::error::ErrorForbidden;
    use actix_web::middleware::{Next as ActixNext, from_fn};
    use actix_web::web::{self, ReqData, ServiceConfig};
    use actix_web::{HttpRequest, HttpResponse};

    use super::*;

    async fn item(
        id: web::Path<u64>,
        caller: ReqData<Caller>,
        request: ReqData<RequestId>,
    ) -> String {
        let current = RequestId::current().unwrap().0;
        let request = &request.0;
        format!("{id} for {}, {request} is {current}", caller.id())
    }

    /// A middleware of Actix that fails instead of answering.
    async fn refuse(
        _: ServiceRequest,
        _: ActixNext<BoxBody>,
    ) -> std::result::Result<ServiceResponse, actix_web::Error> {
        Err(ErrorForbidden("refused"))
    }

    /// Sends the bytes of the connection back, whatever they mean.
    async fn socket(payload: web::Payload) -> HttpResponse {
        let mut answer = HttpResponse::SwitchingProtocols();
        answer.upgrade("websocket").streaming(payload)
    }

    pub async fn protected() -> Result<impl Fn(&mut ServiceConfig) + Clone + Send + 'static> {
        Ok(|app: &mut ServiceConfig| {
            app.route("/native/item/{id}", web::get().to(item)).service(
                web::resource("/native/small")
                    .app_data(web::PayloadConfig::new(4))
                    .post(async |body: String| body),
            );
            app.route("/native/socket", web::get().to(socket));
        })
    }

    pub async fn public(
        State(greeting): State<Greeting>,
    ) -> Result<impl Fn(&mut ServiceConfig) + Clone + Send + 'static> {
        let connection = async |request: HttpRequest| {
            let peer = request.peer_addr().unwrap().ip();
            format!("{peer} at {}", request.match_pattern().unwrap())
        };
        let slow = async || {
            tokio::time::sleep(Duration::from_secs(60)).await;
            "done"
        };
        Ok(move |app: &mut ServiceConfig| {
            app.route(
                "/old/greeting",
                web::get().to(move || async move { greeting.0 }),
            )
            .route(
                "/old/half",
                web::get().to(async || HttpResponse::Ok().streaming(half())),
            )
            .route("/old/echo", web::post().to(async |body: String| body))
            .route("/old/connection", web::get().to(connection))
            .route("/old/slow", web::get().to(slow))
            .service(
                web::resource("/old/refused")
                    .get(async || "never seen")
                    .wrap(from_fn(refuse)),
            )
            .route("/notes/{id}", web::get().to(async || "an old note"))
            .default_service(web::to(async || "never seen"));
        })
    }

    pub async fn payments(
        State(diary): State<Diary>,
    ) -> Result<impl Fn(&mut ServiceConfig) + Clone + Send + 'static> {
        let pay = move || diary.clone().pay();
        Ok(move |app: &mut ServiceConfig| {
            app.route("/broken", web::get().to(broken))
                .route("/native", web::get().to(async || "native"))
                .route("/pay", web::post().to(pay.clone()));
        })
    }
}

async fn who_is_calling(token: Token) -> Result<Option<Caller>> {
    Ok(token.0.map(Caller::new))
}

/// Gives the request an id, and says afterwards which route answered.
async fn observe(mut request: Request, next: Next) -> Response {
    let id = RequestId("id-1".into());
    request.extensions_mut().insert(id.clone());
    let mut response = id.scope(next.run(request)).await;
    response
        .headers_mut()
        .insert("x-observed", "id-1".parse().unwrap());
    response
}

async fn route_name(request: Request, next: Next) -> Response {
    let route = request.extensions().get::<MatchedRoute>().cloned();
    let mut response = next.run(request).await;
    if let Some(path) = route.as_ref().and_then(MatchedRoute::path) {
        let path = path.parse().unwrap();
        response.headers_mut().insert("x-route", path);
    }
    response
}

fn clients() -> Clients {
    let mut clients = Clients::default();
    clients.insert(Greeting("hello"));
    clients.caller(who_is_calling);
    clients
}

fn app(routes: Routes) -> Service {
    let status = StatusCode::SERVICE_UNAVAILABLE;
    let limit = TimeoutLayer::with_status_code(status, Duration::from_millis(500));
    let layers = [
        limit.into_layer(),
        route_name.into_layer(),
        observe.into_layer(),
    ];
    routes.connect_with(&clients(), &layers).unwrap()
}

fn notes() -> Routes {
    Routes::new("/")
        .get("/new", async || "a new route", Access::Public)
        .post("/notes/import", async || "imported", Access::Public)
}

async fn run(server: impl Server) -> Running {
    let add = |app: &mut Serving| app.clients = clients();
    start(server, app(notes()), no_delay(), add).await
}

async fn both() -> [(&'static str, Running); 2] {
    let axum = Axum
        .with(on_axum::protected, Access::SignedIn)
        .with(on_axum::public, Access::Public);
    let actix = Actix
        .with(on_actix::protected, Access::SignedIn)
        .with(on_actix::public, Access::Public);
    [("Axum", run(axum).await), ("Actix", run(actix).await)]
}

const KEY: &str = "authorization: Bearer ada\r\n";

/// Says that three bytes follow, and sends one.
fn unfinished(headers: &str) -> Vec<u8> {
    let head = "POST /native/small HTTP/1.1\r\nhost: test\r\ncontent-length: 3\r\n";
    format!("{head}{headers}\r\na").into_bytes()
}

#[tokio::test]
async fn native_routes_and_those_of_dayzero_run_in_one_server() {
    let cases = [
        (get("/new"), 200, "a new route", "/new"),
        (get("/old/greeting"), 200, "hello", "/old/greeting"),
        (get("/notes/1"), 200, "an old note", "/notes/{id}"),
        (ask("POST", "/old/echo", "", b"hi"), 200, "hi", "/old/echo"),
        (
            chunked("/old/echo", "", &[b"a", b"b"]),
            200,
            "ab",
            "/old/echo",
        ),
        (
            get("/old/connection"),
            200,
            "127.0.0.1 at /old/connection",
            "/old/connection",
        ),
        (
            get("/native/item/7"),
            401,
            "Authentication is required",
            "/native/item/{id}",
        ),
        (
            ask("GET", "/native/item/7", KEY, b""),
            200,
            "7 for ada, id-1 is id-1",
            "/native/item/{id}",
        ),
        (
            ask("POST", "/native/small", KEY, b"four"),
            200,
            "four",
            "/native/small",
        ),
        (
            ask("POST", "/native/small", KEY, b"fives"),
            413,
            "",
            "/native/small",
        ),
        (
            get("/nothing"),
            404,
            "There is nothing at this address",
            "-",
        ),
        (
            get("/native/nothing"),
            404,
            "There is nothing at this address",
            "-",
        ),
        // The native route has the address too, but not the method.
        (
            ask("POST", "/notes/import", "", b""),
            200,
            "imported",
            "/notes/import",
        ),
        (get("/old/refused"), 403, "refused", "/old/refused"),
        // The layers run around native routes, also one that does not wait for them.
        (get("/old/slow"), 503, "", "/old/slow"),
        // Nor do they wait for a body that does not arrive.
        (
            unfinished(""),
            401,
            "Authentication is required",
            "/native/small",
        ),
        (unfinished(KEY), 503, "", "/native/small"),
    ];
    for (name, server) in both().await {
        for (request, status, body, route) in &cases {
            let shown = String::from_utf8_lossy(request);
            let shown = format!("{name}: {}", shown.lines().next().unwrap());
            let mut client = Client::connect(server.addr).await;
            client.send(request).await;
            let answer = client.answer(false).await;
            assert_eq!(answer.status, Some(*status), "{shown}: {answer:?}");
            assert!(answer.body.contains(body), "{shown}: {answer:?}");
            assert_eq!(answer.header("x-observed"), Some("id-1"), "{shown}");
            // Actix names the native route whose address also fits.
            if name == "Axum" || *body != "imported" {
                let matched = answer.header("x-route").unwrap_or("-");
                assert_eq!(matched, *route, "{shown}");
            }
        }
        server.stop().await;
    }
}

/// The native `GET /notes/{id}` has the address of these routes too.
#[tokio::test]
async fn an_own_route_behind_a_native_address_knows_what_the_layers_found_out() {
    async fn about(
        ClientIp(address): ClientIp,
        caller: Caller,
        Extension(RequestId(id)): Extension<RequestId>,
    ) -> String {
        format!("{} at {}, {id}", caller.id(), address.unwrap())
    }
    let public = Access::Public;
    let routes = || {
        Routes::new("/notes")
            .post("/about", about, Access::SignedIn)
            .post("/size", async |body: Bytes| body.len().to_string(), public)
    };
    for name in ["Axum", "Actix"] {
        let asked = Arc::new(Mutex::new(0));
        let mut clients = clients();
        let count = Arc::clone(&asked);
        clients.caller(move |token: Token| {
            *count.lock().unwrap() += 1;
            async move { Ok(token.0.map(Caller::new)) }
        });
        clients.insert(Config {
            server: ServerConfig {
                trusted_proxies: 1,
                body_limit_bytes: 10,
                ..Default::default()
            },
            ..Default::default()
        });
        let service = routes().connect(&clients).unwrap();
        let add = |app: &mut Serving| app.clients = clients;
        let server = match name {
            "Axum" => {
                let server = Axum.with(on_axum::public, public);
                start(server, service, no_delay(), add).await
            }
            _ => {
                let server = Actix.with(on_actix::public, public);
                start(server, service, no_delay(), add).await
            }
        };
        let mut client = Client::connect(server.addr).await;
        let headers = format!("{KEY}x-forwarded-for: 6.6.6.6, 1.1.1.1\r\nx-request-id: r-1\r\n");
        client
            .send(&ask("POST", "/notes/about", &headers, b""))
            .await;
        let answer = client.answer(false).await;
        assert_eq!(answer.body, "ada at 1.1.1.1, r-1", "{name}");
        assert_eq!(*asked.lock().unwrap(), 1, "{name}");
        for (size, status) in [(10, 200), (11, 413)] {
            let mut client = Client::connect(server.addr).await;
            let body = vec![b'a'; size];
            client.send(&chunked("/notes/size", "", &[&body])).await;
            let answer = client.answer(false).await;
            assert_eq!(answer.status, Some(status), "{name}, {size}: {answer:?}");
        }
        server.stop().await;
    }
}

/// Actix hands a request to a route only once.
#[tokio::test]
async fn a_layer_that_calls_a_native_route_again_gets_an_answer() {
    async fn twice(request: Request, next: Next) -> Response {
        let mut again = Request::default();
        *again.uri_mut() = request.uri().clone();
        *again.extensions_mut() = request.extensions().clone();
        let first = next.clone().run(request).await.status();
        let mut second = next.run(again).await;
        let first = first.as_str().parse().unwrap();
        second.headers_mut().insert("x-first", first);
        second
    }
    for (name, server, _) in payments(Some(|| twice.into_layer())).await {
        for path in ["/new", "/native"] {
            let second = match (name, path) {
                ("Actix", "/native") => 500,
                _ => 200,
            };
            let mut client = Client::connect(server.addr).await;
            client.send(&get(path)).await;
            let answer = tokio::time::timeout(LIMIT, client.answer(false)).await;
            let answer = answer.unwrap_or_else(|_| panic!("{name}, {path}: no answer"));
            assert_eq!(answer.status, Some(second), "{name}, {path}");
            assert_eq!(answer.header("x-first"), Some("200"), "{name}, {path}");
        }
        server.stop().await;
    }
}

#[tokio::test]
async fn a_native_stream_for_an_old_client_has_no_chunks() {
    for (name, server) in both().await {
        let mut client = Client::connect(server.addr).await;
        client.send(b"GET /old/half HTTP/1.0\r\n\r\n").await;
        let answer = client.rest().await;
        let (_, body) = answer.split_once("\r\n\r\n").unwrap();
        assert_eq!(body, "first half", "{name}");
        server.stop().await;
    }
}

#[tokio::test]
async fn a_client_notices_a_native_answer_that_breaks_off() {
    for (name, server) in both().await {
        let mut client = Client::connect(server.addr).await;
        let answer = client.get("/old/half").await;
        assert_eq!(answer.body, "first half", "{name}");
        assert!(!answer.complete, "{name}: half an answer looks whole");
        server.stop().await;
    }
}

#[tokio::test]
async fn a_native_websocket_works_behind_the_access_rule() {
    for (name, server) in both().await {
        let stream = tokio::net::TcpStream::connect(server.addr).await.unwrap();
        let url = format!("ws://{}/native/socket", server.addr);
        assert!(client_async(&url, stream).await.is_err(), "{name}");

        if name == "Axum" {
            let stream = tokio::net::TcpStream::connect(server.addr).await.unwrap();
            let mut request = url.into_client_request().unwrap();
            let key = "Bearer ada".parse().unwrap();
            request.headers_mut().insert("authorization", key);
            let (mut socket, response) = client_async(request, stream).await.unwrap();
            assert_eq!(response.headers()["x-observed"], "id-1");
            socket.send(Message::text("hi")).await.unwrap();
            let answer = socket.next().await.unwrap().unwrap();
            assert_eq!(answer, Message::text("hi"));
            socket.close(None).await.unwrap();
        } else {
            let mut client = Client::connect(server.addr).await;
            let headers = format!("{KEY}connection: upgrade\r\nupgrade: websocket\r\n");
            client
                .send(&ask("GET", "/native/socket", &headers, b""))
                .await;
            let answer = client.answer(false).await;
            assert_eq!(answer.status, Some(101), "{answer:?}");
            assert_eq!(answer.header("x-observed"), Some("id-1"));
            client.send(b"any bytes").await;
            assert!(client.until("any bytes").await);
        }
        server.stop().await;
    }
}

/// `payments` on both frameworks, alone or with this layer around them.
async fn payments(own: Option<fn() -> Layer>) -> [(&'static str, Running, Diary); 2] {
    let start = async |server: Framework| {
        let (diary, mut clients) = (Diary::default(), Clients::default());
        clients.insert(diary.clone());
        let service = match own {
            None => notes().connect(&clients),
            Some(own) => notes().connect_with(&clients, &[own()]),
        };
        let (service, add) = (service.unwrap(), |app: &mut Serving| app.clients = clients);
        let public = Access::Public;
        let running = match server {
            Framework::Actix => {
                let server = Actix.with(on_actix::payments, public);
                start(server, service, no_delay(), add).await
            }
            _ => {
                let server = Axum.with(on_axum::payments, public);
                start(server, service, no_delay(), add).await
            }
        };
        (running, diary)
    };
    let (axum, actix) = (start(Framework::Axum).await, start(Framework::Actix).await);
    [("Axum", axum.0, axum.1), ("Actix", actix.0, actix.1)]
}

#[tokio::test]
async fn a_panic_in_a_native_route_is_a_500_and_the_log_names_its_request() {
    let logs = Logs::default();
    let writer = logs.clone();
    tracing_subscriber::fmt()
        .with_ansi(false)
        .with_writer(move || writer.clone())
        .init();
    for (name, server, _) in payments(None).await {
        let mut client = Client::connect(server.addr).await;
        let id = format!("panic-on-{name}");
        let headers = format!("x-request-id: {id}\r\n");
        client.send(&ask("GET", "/broken", &headers, b"")).await;
        let answer = client.answer(false).await;
        assert_eq!(answer.status, Some(500), "{name}: {answer:?}");
        assert_eq!(answer.header("x-request-id"), Some(&*id), "{name}");
        assert_eq!(answer.header("x-frame-options"), Some("DENY"), "{name}");
        assert_eq!(client.get("/new").await.status, Some(200), "{name}");
        server.stop().await;

        let text = String::from_utf8(logs.0.lock().unwrap().clone()).unwrap();
        for message in ["before the panic", "request handler panicked"] {
            let is_wanted = |line: &&str| line.contains(message) && line.contains(&id);
            let line = text.lines().find(is_wanted);
            let line = line.unwrap_or_else(|| panic!("{name}, no {message:?} in:\n{text}"));
            assert!(line.contains(r#"path="/broken""#), "{name}: {line}");
        }
    }
}

#[tokio::test]
async fn a_native_payment_goes_on_without_its_client_only_if_it_can_be_found_again() {
    let pay = ask("POST", "/pay", "idempotency-key: k\r\n", b"{}");
    let leave = async |server: &Running, diary: &Diary| {
        let mut client = Client::connect(server.addr).await;
        client.send(&pay).await;
        diary.wait("began").await;
    };
    let once = || idempotency(IdempotencyConfig::default(), Per::client());
    for (name, server, diary) in payments(Some(once)).await {
        leave(&server, &diary).await;
        diary.wait("paid").await;
        // Its answer is kept a moment later.
        let answer = loop {
            let mut client = Client::connect(server.addr).await;
            client.send(&pay).await;
            let answer = client.answer(false).await;
            if answer.status != Some(409) {
                break answer;
            }
        };
        assert_eq!(answer.body, "paid", "{name}: {answer:?}");
        assert_eq!(answer.header("idempotent-replayed"), Some("true"), "{name}");
        assert_eq!(*diary.0.lock().unwrap(), ["began", "paid"], "{name}");
        server.stop().await;
    }
    // Nobody would ever see the answer.
    for (name, server, diary) in payments(None).await {
        leave(&server, &diary).await;
        diary.wait("dropped").await;
        assert_eq!(*diary.0.lock().unwrap(), ["began", "dropped"], "{name}");
        server.stop().await;
    }
}

async fn error_of(server: impl Server, routes: Routes) -> String {
    let add = |app: &mut Serving| app.clients = clients();
    let server = start(server, app(routes), no_delay(), add).await;
    let ended = tokio::time::timeout(LIMIT, server.task).await;
    ended.expect("it started").unwrap().unwrap_err().to_string()
}

#[tokio::test]
async fn an_address_that_both_have_stops_the_start() {
    let same = || Routes::new("/old/greeting").post("/", async || "mine", Access::Public);
    let parameter = || Routes::new("/notes").get("/{key}", async || "mine", Access::Public);
    let axum = || Axum.with(on_axum::public, Access::Public);
    let actix = || Actix.with(on_actix::public, Access::Public);
    for (error, address) in [
        (error_of(axum(), same()).await, "/old/greeting"),
        (error_of(actix(), same()).await, "/old/greeting"),
        (error_of(axum(), parameter()).await, "/notes/{key}"),
        (error_of(actix(), parameter()).await, "/notes/{key}"),
    ] {
        assert!(
            error.contains("two routes have the same address"),
            "{error}"
        );
        assert!(error.contains(address), "{error}");
    }
}

#[tokio::test]
async fn a_client_that_native_routes_miss_stops_the_start() {
    let axum = Axum.with(on_axum::public, Access::Public);
    let actix = Actix.with(on_actix::public, Access::Public);
    let errors = [
        start(axum, app(notes()), no_delay(), |_| {})
            .await
            .task
            .await,
        start(actix, app(notes()), no_delay(), |_| {})
            .await
            .task
            .await,
    ];
    for error in errors {
        let error = error.unwrap().unwrap_err().to_string();
        assert!(
            error.contains("`public` asks for `State<Greeting>`"),
            "{error}"
        );
    }
}

/// A closure has no name.
#[tokio::test]
async fn native_routes_from_a_closure_are_found_by_their_place() {
    fn broken<T>() -> Result<T> {
        Err(Error::not_found("old.json"))
    }
    let public = Access::Public;
    let axum = Axum.with(on_axum::public, public);
    let axum = axum.with(async || broken::<axum::Router>(), public);
    let actix = Actix.with(on_actix::public, public);
    let actix = actix.with(
        async || broken::<fn(&mut actix_web::web::ServiceConfig)>(),
        public,
    );
    for error in [
        error_of(axum, notes()).await,
        error_of(actix, notes()).await,
    ] {
        let expected = "the native routes of function 2 failed: old.json not found";
        assert_eq!(error, expected);
    }
}

/// `App` calls `prepare` first and watches for the stop itself. An app with its own `main` need not.
#[tokio::test]
async fn a_stop_ends_a_server_whose_native_routes_are_never_built() {
    async fn never<T>(State(diary): State<Diary>) -> Result<T> {
        diary.note("building");
        std::future::pending().await
    }
    async fn stops(server: impl Server) {
        let diary = Diary::default();
        let mut clients = Clients::default();
        clients.insert(diary.clone());
        let add = |app: &mut Serving| app.clients = clients;
        let server = start(server, app(notes()), no_delay(), add).await;
        diary.wait("building").await;
        server.stop().await;
    }
    type Configure = fn(&mut actix_web::web::ServiceConfig);
    stops(Axum.with(never::<axum::Router>, Access::Public)).await;
    stops(Actix.with(never::<Configure>, Access::Public)).await;
}

/// Which kind of runtime the code runs in: the main one here has several threads.
async fn runtime() -> String {
    format!("{:?}", tokio::runtime::Handle::current().runtime_flavor())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_actix_app_with_its_own_main_can_add_dayzero() {
    use actix_web::{App, HttpServer, web};

    let routes = Routes::new("/runtime").get("/", runtime, Access::Public);
    let service = routes.connect(&Clients::default()).unwrap();
    let server = HttpServer::new(move || {
        App::new()
            .route("/old", web::get().to(runtime))
            .route(
                "/inside",
                web::get().to(async || dayzero::actix::inside(runtime()).await),
            )
            .default_service(dayzero::actix::service(&service))
    });
    let server = server
        .workers(1)
        .disable_signals()
        .bind("127.0.0.1:0")
        .unwrap();
    let address = server.addrs()[0];
    let server = server.run();
    let handle = server.handle();
    let task = tokio::spawn(server);

    let mut client = Client::connect(address).await;
    assert_ne!(client.get("/old").await.body, "MultiThread");
    assert_eq!(client.get("/inside").await.body, "MultiThread");
    assert_eq!(client.get("/runtime").await.body, "MultiThread");
    assert_eq!(client.get("/nothing").await.status, Some(404));
    drop(client);
    handle.stop(true).await;
    task.await.unwrap().unwrap();
}
