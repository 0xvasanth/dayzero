//! Helpers shared by the ClickHouse tests.
#![allow(dead_code, unreachable_pub)]

use std::{
    future::Future,
    panic::{AssertUnwindSafe, resume_unwind},
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};

use dayzero::clickhouse::{ClickHouse, ClickHouseError};
use dayzero::config::ClickHouseConfig;
use futures::FutureExt;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

pub fn url() -> String {
    std::env::var("DAYZERO_TEST_CLICKHOUSE_URL").unwrap_or_else(|_| "http://127.0.0.1:56123".into())
}

/// For the test server, whose user, password and database are all `dayzero`.
pub fn config() -> ClickHouseConfig {
    ClickHouseConfig {
        urls: vec![url()],
        username: "dayzero".into(),
        password: "dayzero".into(),
        database: "dayzero".into(),
        ..Default::default()
    }
}

/// A client as an app would build it itself.
pub fn sdk() -> clickhouse::Client {
    clickhouse::Client::default()
        .with_user("dayzero")
        .with_password("dayzero")
        .with_database("dayzero")
        .with_compression(clickhouse::Compression::None)
}

pub async fn available() -> bool {
    crate::common::available("ClickHouse", &url()).await
}

pub async fn connect() -> ClickHouse {
    ClickHouse::connect(&config()).await.unwrap()
}

/// Run a test on its own table, and drop the table even if the test fails.
pub async fn with_table<Fut: Future<Output = ()>>(
    columns: &str,
    engine: &str,
    test: impl FnOnce(String) -> Fut,
) {
    let table = crate::common::unique("t").replace('-', "_");
    let client = connect().await;
    let run = async |sql: String| client.execute(|client| client.query(&sql)).await.unwrap();
    run(format!(
        "CREATE TABLE {table} ({columns}) ENGINE = {engine}"
    ))
    .await;
    let result = AssertUnwindSafe(test(table.clone())).catch_unwind().await;
    run(format!("DROP TABLE {table}")).await;
    if let Err(panic) = result {
        resume_unwind(panic);
    }
}

pub async fn count(table: &str) -> u64 {
    let sql = format!("SELECT count() FROM {table}");
    connect()
        .await
        .fetch_one(|client| client.query(&sql))
        .await
        .unwrap()
}

/// The code and name of an error that came from the server.
pub fn server(error: &ClickHouseError) -> (u32, String) {
    match error {
        ClickHouseError::Server { code, name, .. } => (*code, name.clone()),
        other => panic!("not a server error: {other}"),
    }
}

/// An address where nothing listens.
pub async fn refused() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    listener.local_addr().unwrap().to_string()
}

/// One column named `1` of the type `UInt8`, and a row holding `1`.
const ONE: &str = "\u{1}\u{1}1\u{5}UInt8\u{1}";

/// What the server answers when it is asked for the columns of a table.
pub fn columns(columns: &[(&str, &str)]) -> String {
    let header = [
        "name",
        "type",
        "default_type",
        "default_expression",
        "comment",
        "codec_expression",
        "ttl_expression",
    ];
    let mut answer = String::from("\u{7}");
    let mut add = |text: &str| {
        answer.push(char::from(u8::try_from(text.len()).unwrap()));
        answer.push_str(text);
    };
    header.iter().for_each(|name| add(name));
    header.iter().for_each(|_| add("String"));
    for (name, kind) in columns {
        [name, kind, "", "", "", "", ""]
            .iter()
            .for_each(|text| add(text));
    }
    answer
}

/// Answers with the given statuses and bodies in turn, then with [`ONE`].
pub struct Fake {
    address: String,
    answers: Mutex<Vec<(u16, String)>>,
    requests: AtomicUsize,
}

impl Fake {
    pub async fn new(answers: &[(u16, &str)]) -> Arc<Self> {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let answers = answers.iter().rev();
        let fake = Arc::new(Self {
            address: listener.local_addr().unwrap().to_string(),
            answers: Mutex::new(
                answers
                    .map(|(code, body)| (*code, (*body).into()))
                    .collect(),
            ),
            requests: AtomicUsize::new(0),
        });
        let server = Arc::clone(&fake);
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let mut request = Vec::new();
                loop {
                    let ended = request.windows(4).any(|end| end == b"\r\n\r\n");
                    let chunked = request.windows(7).any(|text| text == b"chunked");
                    let complete = request.ends_with(b"\r\n0\r\n\r\n");
                    if ended && (!chunked || complete) {
                        break;
                    }
                    if stream.read_buf(&mut request).await.unwrap_or(0) == 0 {
                        break;
                    }
                }
                server.requests.fetch_add(1, Ordering::SeqCst);
                let answer = server.answers.lock().unwrap().pop();
                let (status, body) = answer.unwrap_or((200, ONE.into()));
                let head = format!(
                    "HTTP/1.1 {status} X\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all((head + &body).as_bytes()).await;
            }
        });
        fake
    }

    pub fn url(&self) -> String {
        format!("http://{}", self.address)
    }

    pub fn requests(&self) -> usize {
        self.requests.load(Ordering::SeqCst)
    }
}
