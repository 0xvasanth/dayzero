//! WebSockets below the messages: what an adapter does with a connection that changes hands.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use http::{StatusCode, header};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::time::{Instant, timeout};

use crate::runtime::{Shutdown, ShutdownTimings};
use crate::server::adapters::{Plain, Server, Serving};
use crate::server::routes::{Access, Body, Request, Response, Routes, Upgrade};
use crate::{Clients, Result};

const LIMIT: Duration = Duration::from_secs(10);

/// Sends back in capital letters what arrives, and notes when the client is gone.
async fn echo(mut request: Request, gone: Arc<Mutex<Vec<&'static str>>>) -> Response {
    let mut response = Response::new(Body::default());
    let upgrade = request.extensions_mut().remove::<Upgrade>();
    let Some(io) = upgrade.and_then(|upgrade| upgrade.take()) else {
        *response.status_mut() = StatusCode::BAD_REQUEST;
        return response;
    };
    tokio::spawn(async move {
        let mut io = io.await.unwrap();
        let mut buffer = [0; 1024];
        while let Ok(length @ 1..) = io.read(&mut buffer).await {
            buffer.make_ascii_uppercase();
            if io.write_all(&buffer[..length]).await.is_err() {
                break;
            }
        }
        gone.lock().unwrap().push("gone");
    });
    *response.status_mut() = StatusCode::SWITCHING_PROTOCOLS;
    let headers = response.headers_mut();
    headers.insert(header::CONNECTION, "Upgrade".parse().unwrap());
    headers.insert(header::UPGRADE, "websocket".parse().unwrap());
    response
}

async fn open(address: std::net::SocketAddr) -> (TcpStream, String) {
    let mut client = TcpStream::connect(address).await.unwrap();
    let request = "GET / HTTP/1.1\r\nhost: t\r\nconnection: keep-alive, Upgrade\r\nupgrade: websocket\r\n\r\n";
    client.write_all(request.as_bytes()).await.unwrap();
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        head.push(client.read_u8().await.unwrap());
    }
    (client, String::from_utf8(head).unwrap().to_lowercase())
}

async fn check<S: Server>(server: S) {
    let gone = Arc::new(Mutex::new(Vec::new()));
    let log = Arc::clone(&gone);
    let handler = move |request: Request| echo(request, Arc::clone(&log));
    let routes = Routes::new("/").get("/", handler, Access::Public);
    let service = routes.connect(&Clients::default()).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let shutdown = Shutdown::new(ShutdownTimings {
        drain_delay: Duration::ZERO,
        grace_period: Duration::from_millis(200),
        ..ShutdownTimings::default()
    });
    let task = tokio::spawn(server.serve(Serving::new(listener, service, shutdown.clone())));

    let (mut client, head) = open(address).await;
    assert!(head.starts_with("http/1.1 101"), "{}: {head}", S::NAME);
    assert_eq!(head.matches("upgrade: websocket").count(), 1, "{head}");
    assert!(!head.contains("transfer-encoding"), "{}: {head}", S::NAME);
    for text in ["one", "two"] {
        client.write_all(text.as_bytes()).await.unwrap();
        let mut answer = [0; 3];
        client.read_exact(&mut answer).await.unwrap();
        assert_eq!(answer, text.to_uppercase().as_bytes(), "{}", S::NAME);
    }

    // The handler sees that its client has left.
    drop(client);
    let left = async {
        while gone.lock().unwrap().is_empty() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    timeout(LIMIT, left).await.expect(S::NAME);

    // One that stays open does not hold up the stop for longer than the grace period.
    let (_client, _) = open(address).await;
    let start = Instant::now();
    shutdown.trigger();
    let ended: Result<()> = timeout(LIMIT, task).await.unwrap().unwrap();
    ended.unwrap();
    assert!(start.elapsed() < Duration::from_secs(1), "{}", S::NAME);
}

#[tokio::test]
async fn a_connection_changes_hands_and_ends_with_its_client_or_the_app() {
    check(Plain).await;
    #[cfg(feature = "axum")]
    check(crate::Axum).await;
    #[cfg(feature = "actix")]
    check(crate::Actix).await;
}
