//! One throwaway Postgres database per test, and what both ORMs have to get right.
#![allow(
    dead_code,
    unreachable_pub,
    reason = "each test program uses a different part"
)]

pub mod connections;
pub mod nested;
pub mod turns;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use dayzero::config::DatabaseConfig;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_postgres::{Client, NoTls};

use crate::common::{Proxy, available, host_port, postgres_url, unique};

/// A database that is dropped with this value, also when a test panics.
pub struct TestDb {
    name: String,
    /// Settings that lead to it.
    pub config: DatabaseConfig,
}

impl TestDb {
    /// Create a database, or return `None` with a message if Postgres is not running.
    pub async fn create() -> Option<Self> {
        let admin_url = postgres_url();
        if !available("Postgres", &admin_url).await {
            return None;
        }
        let name = unique("dayzero-orm").replace('-', "_");
        let admin = client(&admin_url).await;
        admin
            .batch_execute(&format!("CREATE DATABASE {name}"))
            .await
            .unwrap();
        let (server, _) = admin_url.rsplit_once('/').unwrap();
        let config = DatabaseConfig {
            connect_timeout_secs: 10,
            ..DatabaseConfig::new(format!("{server}/{name}"))
        };
        Some(Self { name, config })
    }

    /// A connection apart from the code under test.
    pub async fn client(&self) -> Client {
        client(&self.config.url).await
    }

    /// The same database, reached through a proxy that can act out an outage.
    pub async fn through_proxy(&self) -> (Proxy, DatabaseConfig) {
        let address = host_port(&self.config.url).to_owned();
        let proxy = Proxy::to(&address).await;
        let mut config = self.config.clone();
        config.url = config.url.replace(&address, &proxy.address);
        (proxy, config)
    }

    /// Drop the database now, which disconnects everyone.
    pub async fn drop_now(&self) {
        let drop = format!("DROP DATABASE IF EXISTS {} WITH (FORCE)", self.name);
        client(&postgres_url())
            .await
            .batch_execute(&drop)
            .await
            .unwrap();
    }
}

impl Drop for TestDb {
    fn drop(&mut self) {
        // The test's own runtime cannot be blocked on from here.
        std::thread::scope(|scope| {
            let dropped = scope.spawn(|| {
                let runtime = tokio::runtime::Runtime::new().unwrap();
                runtime.block_on(self.drop_now());
            });
            if dropped.join().is_err() {
                eprintln!("could not drop database {}", self.name);
            }
        });
    }
}

/// A login whose password needs care in an address. It is removed by `remove`.
pub struct Login {
    name: String,
    /// The address of the database in `db` with this login.
    pub url: String,
}

impl Login {
    pub const PASSWORD: &str = "p@ss/w?rd#1%:ä &x";
    const ENCODED: &str = "p%40ss%2Fw%3Frd%231%25%3A%C3%A4%20%26x";

    pub async fn create(db: &TestDb) -> Self {
        let name = unique("dayzero-login").replace('-', "_");
        let create = format!("CREATE ROLE {name} LOGIN PASSWORD '{}'", Self::PASSWORD);
        db.client().await.batch_execute(&create).await.unwrap();
        let (_, server) = db.config.url.rsplit_once('@').unwrap();
        let url = format!("postgres://{name}:{}@{server}", Self::ENCODED);
        Self { name, url }
    }

    pub async fn remove(self) {
        let drop = format!("DROP ROLE {}", self.name);
        client(&postgres_url())
            .await
            .batch_execute(&drop)
            .await
            .unwrap();
    }
}

/// A server that has no TLS and asks for the password in clear text, as somebody between the app
/// and its database would.
pub struct Eavesdropper {
    pub address: String,
    heard: Arc<Mutex<Vec<u8>>>,
}

impl Eavesdropper {
    pub async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap().to_string();
        let heard: Arc<Mutex<Vec<u8>>> = Arc::default();
        let log = Arc::clone(&heard);
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                tokio::spawn(listen(stream, Arc::clone(&log)));
            }
        });
        Self { address, heard }
    }

    pub fn has_heard(&self, text: &str) -> bool {
        String::from_utf8_lossy(&self.heard.lock().unwrap()).contains(text)
    }
}

async fn listen(mut stream: TcpStream, log: Arc<Mutex<Vec<u8>>>) {
    /// What a client sends to ask for TLS.
    const ASKS_FOR_TLS: [u8; 8] = [0, 0, 0, 8, 4, 210, 22, 47];
    const CLEAR_TEXT_PASSWORD: [u8; 9] = [b'R', 0, 0, 0, 8, 0, 0, 0, 3];
    let mut buffer = [0; 1024];
    while let Ok(size @ 1..) = stream.read(&mut buffer).await {
        log.lock().unwrap().extend(&buffer[..size]);
        let answer: &[u8] = if buffer[..size] == ASKS_FOR_TLS {
            b"N"
        } else {
            &CLEAR_TEXT_PASSWORD
        };
        if stream.write_all(answer).await.is_err() {
            return;
        }
    }
}

async fn client(url: &str) -> Client {
    let (client, connection) = tokio_postgres::connect(url, NoTls).await.unwrap();
    tokio::spawn(connection);
    client
}

/// The number of a query, such as `SELECT count(*) FROM notes`.
pub async fn count(client: &Client, query: &str) -> i64 {
    client.query_one(query, &[]).await.unwrap().get(0)
}

pub async fn has_table(client: &Client, name: &str) -> bool {
    let found = client
        .query("SELECT 1 FROM pg_tables WHERE tablename = $1", &[&name])
        .await;
    !found.unwrap().is_empty()
}

/// Fail instead of hanging.
pub async fn soon<T>(work: impl Future<Output = T>) -> T {
    let limit = Duration::from_secs(40);
    tokio::time::timeout(limit, work).await.expect("it hung")
}
