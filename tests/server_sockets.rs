//! WebSockets over real connections.
#![cfg(feature = "axum")]

use std::future::pending;
use std::time::Duration;

use dayzero::prelude::*;
use dayzero::runtime::{Shutdown, ShutdownTimings};
use dayzero::server::adapters::{Server as _, Serving};
use dayzero::server::routes::sockets::{
    RoomSocket, SlowReceiver, SocketConfig, Sockets, WebSocketUpgrade,
};
use dayzero::{Axum, context::RequestId, server::middleware::Next};
use futures::{SinkExt, StreamExt};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpSocket, TcpStream},
    sync::mpsc,
    task::JoinHandle,
    time::{Instant, sleep, timeout},
};
use tokio_tungstenite::{
    WebSocketStream, client_async,
    tungstenite::{
        Error as ClientError, Message, client::IntoClientRequest,
        protocol::frame::coding::CloseCode,
    },
};

type Client = WebSocketStream<TcpStream>;

struct Server {
    addr: std::net::SocketAddr,
    sockets: Sockets,
    shutdown: Shutdown,
    running: JoinHandle<Result<()>>,
}

/// Handles text commands. `/idle` never receives.
async fn echo(mut connection: RoomSocket) {
    while let Some(message) = connection.receive().await {
        let Some(text) = message.as_text() else {
            connection.send(message).await.unwrap();
            continue;
        };
        let answer = match text.split_once(' ') {
            Some(("join", room)) => connection.join(room).to_string(),
            Some(("leave", room)) => {
                connection.leave(room);
                "left".into()
            }
            _ if text == "id" => connection.id().to_string(),
            _ if text == "bye" => {
                connection.send("bye").await.unwrap();
                return;
            }
            _ if text == "panic" => panic!("expected"),
            _ => format!("echo {text}"),
        };
        if connection.send(answer).await.is_err() {
            return;
        }
    }
}

async fn in_rooms(State(sockets): State<Sockets>, upgrade: WebSocketUpgrade) -> Response {
    sockets.accept(upgrade, echo)
}

async fn idle(State(sockets): State<Sockets>, upgrade: WebSocketUpgrade) -> Response {
    sockets.accept(upgrade, |connection| async move {
        let _connection = connection;
        pending::<()>().await;
    })
}

/// Without rooms. It answers with the id of the request that opened the connection.
async fn alone(upgrade: WebSocketUpgrade) -> Response {
    upgrade.max_message_bytes(100).run(|mut socket| async move {
        while let Some(message) = socket.receive().await {
            let id = RequestId::current().map_or("none".into(), |id| id.0);
            let text = message.as_text().unwrap_or("bytes");
            if text == "bye" {
                socket.send("bye").await.unwrap();
                return;
            }
            socket.send(format!("{id} {text}")).await.unwrap();
        }
    })
}

async fn for_partner(upgrade: WebSocketUpgrade) -> Response {
    upgrade
        .allow_origin("https://partner.example/")
        .run(|_| async {})
}

async fn with_id(request: Request, next: Next) -> Response {
    RequestId("req-1".into()).scope(next.run(request)).await
}

async fn start(config: SocketConfig) -> Server {
    let shutdown = Shutdown::new(ShutdownTimings {
        drain_delay: Duration::ZERO,
        grace_period: Duration::from_secs(5),
        cleanup_timeout: Duration::from_secs(1),
    });
    let sockets = Sockets::new(config, &shutdown);
    let mut clients = Clients::default();
    clients.insert(sockets.clone());
    clients.insert(shutdown.clone());
    let routes = Routes::new("/")
        .get("/", in_rooms, Access::Public)
        .get("/idle", idle, Access::Public)
        .get("/alone", alone, Access::Public)
        .get("/partner", for_partner, Access::Public)
        .layer(with_id);
    let service = routes.connect(&clients).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let serving = Serving::new(listener, service, shutdown.clone());
    let stop = shutdown.clone();
    let running = tokio::spawn(async move {
        let result = Axum.serve(serving).await;
        // Waits for the handlers.
        stop.run_cleanup().await;
        result
    });
    Server {
        addr,
        sockets,
        shutdown,
        running,
    }
}

impl Server {
    async fn open(&self, path: &str) -> Result<Client, ClientError> {
        let stream = TcpStream::connect(self.addr).await.unwrap();
        let url = format!("ws://{}{path}", self.addr);
        client_async(url, stream).await.map(|(client, _)| client)
    }

    async fn client(&self) -> Client {
        self.open("/").await.unwrap()
    }

    /// Wait until this many connections are registered.
    async fn count(&self, count: usize) {
        until(|| self.sockets.ids().len() == count).await;
    }
}

async fn until(check: impl Fn() -> bool) {
    let wait = async {
        while !check() {
            sleep(Duration::from_millis(5)).await;
        }
    };
    timeout(Duration::from_secs(10), wait)
        .await
        .expect("it did not happen");
}

/// The next message that is not a ping.
async fn next(client: &mut Client) -> Option<Result<Message, ClientError>> {
    let next = async {
        loop {
            match client.next().await {
                Some(Ok(Message::Ping(_))) => {}
                message => return message,
            }
        }
    };
    timeout(Duration::from_secs(10), next)
        .await
        .expect("no message")
}

async fn text(client: &mut Client) -> String {
    next(client)
        .await
        .unwrap()
        .unwrap()
        .into_text()
        .unwrap()
        .to_string()
}

async fn ask(client: &mut Client, command: &str) -> String {
    client.send(command.into()).await.unwrap();
    text(client).await
}

async fn close_code(client: &mut Client) -> CloseCode {
    loop {
        match next(client).await {
            Some(Ok(Message::Close(Some(frame)))) => return frame.code,
            Some(Ok(_)) => {}
            other => panic!("closed without a code: {other:?}"),
        }
    }
}

#[tokio::test]
async fn messages_reach_one_a_room_or_everyone() {
    let server = start(SocketConfig::default()).await;
    let sockets = &server.sockets;
    let (mut a, mut b, mut c) = (
        server.client().await,
        server.client().await,
        server.client().await,
    );
    assert_eq!(ask(&mut a, "hi").await, "echo hi");
    let id = ask(&mut a, "id").await.parse().unwrap();
    assert!(sockets.send(id, "only a"));
    assert_eq!(text(&mut a).await, "only a");

    for client in [&mut a, &mut b] {
        assert_eq!(ask(client, "join red").await, "true");
        assert_eq!(
            ask(client, "join red").await,
            "true",
            "joining twice is fine"
        );
    }
    assert_eq!(sockets.send_room("red", "to red"), 2);
    assert_eq!(sockets.send_room("blue", "to nobody"), 0);
    assert_eq!(text(&mut a).await, "to red");
    assert_eq!(text(&mut b).await, "to red");

    ask(&mut a, "leave red").await;
    assert_eq!(sockets.send_room("red", "again"), 1);
    assert_eq!(
        ask(&mut c, "id").await.len(),
        36,
        "c got nothing from the room"
    );
    assert_eq!(sockets.send_all("to all"), 3);
    assert_eq!(text(&mut a).await, "to all");
    assert_eq!(
        (text(&mut b).await, text(&mut b).await),
        ("again".into(), "to all".into())
    );

    let binary = Message::binary(vec![0, 255]);
    c.send(binary.clone()).await.unwrap();
    assert_eq!(text(&mut c).await, "to all");
    assert_eq!(next(&mut c).await.unwrap().unwrap(), binary);
}

#[tokio::test]
async fn a_connection_is_forgotten_however_it_ends() {
    let server = start(SocketConfig::default()).await;
    let mut polite = server.client().await;
    let id = ask(&mut polite, "id").await.parse().unwrap();
    ask(&mut polite, "join red").await;
    polite.close(None).await.unwrap();
    server.count(0).await;
    assert!(!server.sockets.send(id, "gone"));
    assert_eq!(server.sockets.send_room("red", "gone"), 0);

    let rude = server.client().await;
    server.count(1).await;
    drop(rude);
    server.count(0).await;

    let mut finished = server.client().await;
    assert_eq!(ask(&mut finished, "bye").await, "bye");
    assert_eq!(close_code(&mut finished).await, CloseCode::Normal);
    server.count(0).await;

    let mut panics = server.client().await;
    panics.send("panic".into()).await.unwrap();
    server.count(0).await;
}

#[tokio::test]
async fn connections_and_rooms_are_limited() {
    let config = SocketConfig {
        max_connections: 2,
        max_rooms: 1,
        ..Default::default()
    };
    let server = start(config).await;
    let (mut a, b) = (server.client().await, server.client().await);
    let Err(ClientError::Http(refused)) = server.open("/").await else {
        panic!("a third connection was accepted");
    };
    assert_eq!(refused.status(), 503);
    assert_eq!(ask(&mut a, "join red").await, "true");
    assert_eq!(ask(&mut a, "join blue").await, "false");
    ask(&mut a, "leave red").await;
    assert_eq!(ask(&mut a, "join blue").await, "true");

    drop(b);
    server.count(1).await;
    // The place is free a moment after the connection is off the list.
    let retry = async {
        while server.open("/").await.is_err() {
            sleep(Duration::from_millis(5)).await;
        }
    };
    timeout(Duration::from_secs(5), retry).await.unwrap();
}

/// A client whose system buffers little, and which reads nothing.
async fn stalled(server: &Server) -> Client {
    let socket = TcpSocket::new_v4().unwrap();
    socket.set_recv_buffer_size(4096).unwrap();
    let stream = socket.connect(server.addr).await.unwrap();
    let url = format!("ws://{}/", server.addr);
    client_async(url, stream).await.unwrap().0
}

#[tokio::test]
async fn a_slow_client_is_disconnected_without_delaying_others() {
    let config = SocketConfig {
        queue_size: 4,
        ..Default::default()
    };
    let server = start(config).await;
    let slow = stalled(&server).await;
    server.count(1).await;
    let slow_id = server.sockets.ids()[0];
    let big = "a".repeat(1024 * 1024);
    let start = Instant::now();
    let mut sent = 0;
    while server.sockets.send(slow_id, big.clone()) {
        sent += 1;
        sleep(Duration::from_millis(5)).await;
        assert!(sent < 1000, "the queue never filled up");
    }
    assert!(
        server.sockets.ids().is_empty(),
        "it is off the list at once"
    );
    let mut other = server.client().await;
    assert_eq!(ask(&mut other, "hi").await, "echo hi");
    // Gone without waiting for the send timeout of 10 seconds.
    server.shutdown.trigger();
    timeout(Duration::from_secs(8), server.running)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(
        start.elapsed() < Duration::from_secs(9),
        "{:?}",
        start.elapsed()
    );
    drop(slow);
}

#[tokio::test]
async fn skipping_leaves_a_slow_client_connected() {
    let config = SocketConfig {
        queue_size: 2,
        slow_receiver: SlowReceiver::Skip,
        ..Default::default()
    };
    let server = start(config).await;
    let mut slow = stalled(&server).await;
    server.count(1).await;
    let big = "a".repeat(1024 * 1024);
    let mut queued = 0;
    let mut skipped = 0;
    while skipped < 5 {
        match server.sockets.send_all(big.clone()) {
            0 => skipped += 1,
            _ => queued += 1,
        }
        sleep(Duration::from_millis(5)).await;
        assert!(queued < 1000, "the queue never filled up");
    }
    assert_eq!(server.sockets.ids().len(), 1);
    // Once it reads, it gets what was queued, and later messages too.
    for _ in 0..queued {
        assert_eq!(text(&mut slow).await.len(), big.len());
    }
    assert_eq!(server.sockets.send_all("later"), 1);
    assert_eq!(text(&mut slow).await, "later");
}

#[tokio::test]
async fn a_fast_client_waits_for_the_handler() {
    let server = start(SocketConfig::default()).await;
    let mut client = server.open("/idle").await.unwrap();
    let big = Message::binary(vec![0; 512 * 1024]);
    let (progress, mut sent) = mpsc::unbounded_channel();
    let flood = tokio::spawn(async move {
        while client.send(big.clone()).await.is_ok() {
            progress.send(()).unwrap();
        }
    });
    sleep(Duration::from_secs(1)).await;
    let mut count = 0;
    while sent.try_recv().is_ok() {
        count += 1;
    }
    // Only what the system buffers. Unlimited, it would be thousands.
    assert!(count < 100, "{count} messages were taken in");
    flood.abort();
}

#[tokio::test]
async fn too_large_a_message_ends_the_connection() {
    let config = SocketConfig {
        max_message_bytes: 100,
        ..Default::default()
    };
    let server = start(config).await;
    let mut client = server.client().await;
    ask(&mut client, &"a".repeat(100)).await;
    client.send("a".repeat(101).into()).await.unwrap();
    assert_eq!(close_code(&mut client).await, CloseCode::Size);
    server.count(0).await;

    let mut alone = server.open("/alone").await.unwrap();
    alone.send("a".repeat(101).into()).await.unwrap();
    assert_eq!(close_code(&mut alone).await, CloseCode::Size);
}

#[tokio::test]
async fn a_silent_client_is_disconnected_and_one_that_answers_pings_is_not() {
    let config = SocketConfig {
        ping_secs: 1,
        ..Default::default()
    };
    let server = start(config).await;
    // Reading is what makes this client answer pings.
    let mut alive = server.client().await;
    let reading = tokio::spawn(async move { while let Some(Ok(_)) = alive.next().await {} });
    let mut silent = TcpStream::connect(server.addr).await.unwrap();
    let request = "GET / HTTP/1.1\r\nhost: test\r\nconnection: upgrade\r\nupgrade: websocket\r\n\
                   sec-websocket-version: 13\r\nsec-websocket-key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n";
    silent.write_all(request.as_bytes()).await.unwrap();
    server.count(2).await;
    let start = Instant::now();
    server.count(1).await;
    assert!(
        start.elapsed() < Duration::from_secs(5),
        "{:?}",
        start.elapsed()
    );
    sleep(Duration::from_secs(3)).await;
    assert_eq!(server.sockets.ids().len(), 1);
    reading.abort();
}

#[tokio::test]
async fn shutdown_tells_clients_and_waits_for_the_handlers() {
    let server = start(SocketConfig::default()).await;
    let mut client = server.client().await;
    ask(&mut client, "hi").await;
    let start = Instant::now();
    server.shutdown.trigger();
    assert_eq!(close_code(&mut client).await, CloseCode::Away);
    assert!(next(&mut client).await.is_none_or(|end| end.is_err()));
    server.running.await.unwrap().unwrap();
    assert!(
        start.elapsed() < Duration::from_secs(2),
        "{:?}",
        start.elapsed()
    );
}

#[tokio::test]
async fn a_handler_that_ignores_shutdown_is_dropped_after_the_grace_period() {
    let server = start(SocketConfig::default()).await;
    let mut client = server.open("/idle").await.unwrap();
    server.count(1).await;
    let start = Instant::now();
    server.shutdown.trigger();
    assert_eq!(close_code(&mut client).await, CloseCode::Away);
    server.running.await.unwrap().unwrap();
    let elapsed = start.elapsed();
    assert!(
        elapsed >= Duration::from_secs(5) && elapsed < Duration::from_secs(7),
        "{elapsed:?}"
    );
}

#[tokio::test]
async fn a_connection_without_rooms_works_and_ends_the_same_way() {
    let server = start(SocketConfig::default()).await;
    let mut client = server.open("/alone").await.unwrap();
    assert_eq!(ask(&mut client, "hi").await, "req-1 hi");
    client.send(Message::binary(vec![1])).await.unwrap();
    assert_eq!(text(&mut client).await, "req-1 bytes");
    // What was sent still arrives before the end.
    assert_eq!(ask(&mut client, "bye").await, "bye");
    assert_eq!(close_code(&mut client).await, CloseCode::Normal);

    let mut client = server.open("/alone").await.unwrap();
    ask(&mut client, "hi").await;
    server.shutdown.trigger();
    assert_eq!(close_code(&mut client).await, CloseCode::Away);
    server.running.await.unwrap().unwrap();
}

#[tokio::test]
async fn a_client_that_closes_gets_a_confirmation() {
    let server = start(SocketConfig::default()).await;
    for path in ["/", "/alone"] {
        let mut client = server.open(path).await.unwrap();
        client.close(None).await.unwrap();
        // Without the confirmation, this would be an error about a broken connection.
        let end = next(&mut client).await;
        assert!(matches!(end, Some(Ok(Message::Close(_))) | None), "{end:?}");
    }
}

#[tokio::test]
async fn pages_of_another_host_are_refused_unless_they_are_named() {
    let server = start(SocketConfig::default()).await;
    let own = format!("http://{}", server.addr);
    for (path, origin, status) in [
        ("/", own.as_str(), 101),
        ("/", "https://evil.example", 403),
        ("/alone", "https://evil.example", 403),
        ("/alone", "null", 403),
        ("/partner", "https://partner.example", 101),
        ("/partner", "https://evil.example", 403),
        ("/partner", own.as_str(), 101),
    ] {
        let url = format!("ws://{}{path}", server.addr);
        let mut request = url.into_client_request().unwrap();
        let headers = request.headers_mut();
        headers.insert("origin", origin.parse().unwrap());
        let stream = TcpStream::connect(server.addr).await.unwrap();
        let got = match client_async(request, stream).await {
            Ok((_, response)) => response.status(),
            Err(ClientError::Http(response)) => response.status(),
            Err(error) => panic!("{error}"),
        };
        assert_eq!(got, status, "{path} from {origin}");
    }
}

#[tokio::test]
async fn a_request_that_opens_no_websocket_is_a_400() {
    let server = start(SocketConfig::default()).await;
    let upgrade = "connection: upgrade\r\nupgrade: websocket\r\n";
    let key = "sec-websocket-key: dGhlIHNhbXBsZSBub25jZQ==\r\n";
    let version = "sec-websocket-version: 13\r\n";
    for (headers, status) in [
        (String::new(), "400"),
        (format!("{upgrade}{key}"), "400"),
        (format!("{upgrade}{version}"), "400"),
        (format!("{upgrade}{key}sec-websocket-version: 8\r\n"), "400"),
        (format!("{upgrade}{key}{version}"), "101"),
    ] {
        let mut stream = TcpStream::connect(server.addr).await.unwrap();
        let request = format!("GET / HTTP/1.1\r\nhost: test\r\n{headers}\r\n");
        stream.write_all(request.as_bytes()).await.unwrap();
        let mut start = [0; 12];
        stream.read_exact(&mut start).await.unwrap();
        let start = String::from_utf8_lossy(&start).into_owned();
        assert_eq!(start, format!("HTTP/1.1 {status}"), "{headers}");
    }
}
