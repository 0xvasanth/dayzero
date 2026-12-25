//! Helpers shared by the integration tests.
#![allow(dead_code, unused_macros, unused_imports, unreachable_pub)]

pub mod contract;

use std::{
    io::Write,
    sync::{
        Arc, LazyLock, Mutex,
        atomic::{AtomicUsize, Ordering::Relaxed},
    },
    time::Duration,
};

use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::watch,
    task::AbortHandle,
};

fn address(variable: &str, default: &str) -> String {
    std::env::var(variable).unwrap_or_else(|_| default.into())
}

pub fn postgres_url() -> String {
    address(
        "DAYZERO_TEST_POSTGRES_URL",
        "postgres://dayzero:dayzero@127.0.0.1:56432/dayzero",
    )
}

pub fn redis_url() -> String {
    address("DAYZERO_TEST_REDIS_URL", "redis://127.0.0.1:56379")
}

/// A Redis with little memory, which a test can fill up.
pub fn small_redis_url() -> String {
    address("DAYZERO_TEST_SMALL_REDIS_URL", "redis://127.0.0.1:56380")
}

pub fn aws_endpoint() -> String {
    address("DAYZERO_TEST_AWS_ENDPOINT", "http://127.0.0.1:56500")
}

/// The `host:port` part of a URL.
pub fn host_port(url: &str) -> &str {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    let authority = rest.split('/').next().unwrap();
    authority.rsplit('@').next().unwrap()
}

/// Whether the service answers. If not, says so on the real stderr, which the test
/// harness does not capture. With `DAYZERO_TEST_REQUIRE_SERVICES` set, it panics instead.
pub async fn available(service: &str, url: &str) -> bool {
    let address = host_port(url);
    let connect = TcpStream::connect(address);
    if matches!(
        tokio::time::timeout(Duration::from_secs(2), connect).await,
        Ok(Ok(_))
    ) {
        return true;
    }
    let test = std::thread::current().name().unwrap_or("test").to_string();
    let message = format!("SKIPPED {test}: {service} is not reachable at {address}");
    assert!(
        std::env::var_os("DAYZERO_TEST_REQUIRE_SERVICES").is_none(),
        "{message}"
    );
    #[allow(clippy::explicit_write)]
    writeln!(std::io::stderr(), "{message}").unwrap();
    false
}

/// A name no other test uses.
pub fn unique(prefix: &str) -> String {
    format!("{prefix}-{}", uuid::Uuid::new_v4().simple())
}

/// Forwards to a service, and acts out its outages.
pub struct Proxy {
    pub address: String,
    target: String,
    accept: AbortHandle,
    connections: Arc<Mutex<Vec<AbortHandle>>>,
    silent: watch::Sender<bool>,
}

impl Proxy {
    pub async fn to(target: &str) -> Self {
        Self::listen("127.0.0.1:0", target).await
    }

    async fn listen(address: &str, target: &str) -> Self {
        let listener = TcpListener::bind(address).await.unwrap();
        let address = listener.local_addr().unwrap().to_string();
        let connections: Arc<Mutex<Vec<AbortHandle>>> = Arc::default();
        let (silent, silence) = watch::channel(false);
        let opened = Arc::clone(&connections);
        let upstream = target.to_string();
        let accept = tokio::spawn(async move {
            while let Ok((mut inbound, _)) = listener.accept().await {
                let (upstream, mut silence) = (upstream.clone(), silence.clone());
                let connection = tokio::spawn(async move {
                    let mut outbound = TcpStream::connect(upstream).await.unwrap();
                    let silenced = tokio::select! {
                        biased;
                        silenced = silence.wait_for(|silent| *silent) => silenced.is_ok(),
                        _ = tokio::io::copy_bidirectional(&mut inbound, &mut outbound) => false,
                    };
                    if silenced {
                        // Keep the sockets open and never answer.
                        std::future::pending::<()>().await;
                    }
                });
                opened.lock().unwrap().push(connection.abort_handle());
            }
        })
        .abort_handle();
        Self {
            address,
            target: target.to_string(),
            accept,
            connections,
            silent,
        }
    }

    /// Close every connection and refuse new ones.
    pub fn cut(&self) {
        self.accept.abort();
        for connection in self.connections.lock().unwrap().iter() {
            connection.abort();
        }
    }

    /// Accept connections again after `cut`, on the same address.
    pub async fn restore(&mut self) {
        *self = Self::listen(&self.address, &self.target).await;
    }

    /// Stop answering on all connections without closing them. Turning this off only
    /// helps connections opened afterwards.
    pub fn set_silent(&self, silent: bool) {
        self.silent.send_replace(silent);
    }
}

/// Forwards to `target`. The first `times` that a caller sends `text`, it closes the connection
/// instead of passing that on.
pub async fn breaking_at(target: &str, text: &'static str, times: usize) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap().to_string();
    let (target, left) = (target.to_owned(), Arc::new(AtomicUsize::new(times)));
    tokio::spawn(async move {
        while let Ok((inbound, _)) = listener.accept().await {
            let outbound = TcpStream::connect(&target).await.unwrap();
            tokio::spawn(forward_until(inbound, outbound, text, Arc::clone(&left)));
        }
    });
    address
}

async fn forward_until(
    inbound: TcpStream,
    outbound: TcpStream,
    text: &str,
    left: Arc<AtomicUsize>,
) {
    let (mut from_caller, mut to_caller) = inbound.into_split();
    let (mut from_target, mut to_target) = outbound.into_split();
    let requests = async {
        let mut piece = vec![0; 64 * 1024];
        while let Ok(size @ 1..) = from_caller.read(&mut piece).await {
            let sent = &piece[..size];
            let breaks = sent.windows(text.len()).any(|part| part == text.as_bytes())
                && left
                    .try_update(Relaxed, Relaxed, |left| left.checked_sub(1))
                    .is_ok();
            if breaks || to_target.write_all(sent).await.is_err() {
                return;
            }
        }
    };
    tokio::select! {
        () = requests => {}
        _ = tokio::io::copy(&mut from_target, &mut to_caller) => {}
    }
}

/// The address of a server that accepts connections and never answers.
pub async fn black_hole() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap().to_string();
    tokio::spawn(async move {
        let mut held = Vec::new();
        while let Ok((stream, _)) = listener.accept().await {
            held.push(stream);
        }
    });
    address
}

/// Never used for logging, only kept. While `tracing` knows a single subscriber, a line that is
/// first reached on a thread without one, so by another test, is switched off for all of them.
static SECOND_SUBSCRIBER: LazyLock<tracing::Dispatch> =
    LazyLock::new(|| tracing::Dispatch::new(tracing_subscriber::registry()));

/// Collects everything logged on this thread while the guard lives.
#[derive(Clone, Default)]
pub struct Logs(Arc<Mutex<Vec<u8>>>);

impl Logs {
    pub fn capture() -> (Self, tracing::subscriber::DefaultGuard) {
        LazyLock::force(&SECOND_SUBSCRIBER);
        let logs = Self::default();
        let writer = logs.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_max_level(tracing::Level::TRACE)
            .with_ansi(false)
            .with_writer(move || writer.clone())
            .finish();
        (logs, tracing::subscriber::set_default(subscriber))
    }

    pub fn text(&self) -> String {
        String::from_utf8(self.0.lock().unwrap().clone()).unwrap()
    }
}

impl Write for Logs {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Run a single health check and return its name and error.
pub async fn run_check(check: dayzero::runtime::HealthCheck) -> (String, Option<String>) {
    let mut report = dayzero::runtime::Health::new().check(check).run().await;
    let result = report.checks.remove(0);
    (result.name, result.error)
}
