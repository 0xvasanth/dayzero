//! A stand-in for AWS that records what it is sent, and settings that never use real
//! credentials.
#![allow(dead_code, unreachable_pub)]

use std::sync::{Arc, Mutex};

use dayzero::config::{AwsConfig, Config};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};

pub const SECRET: &str = "hunter2-secret-key";

pub fn config(endpoint: &str) -> AwsConfig {
    AwsConfig {
        endpoint: endpoint.into(),
        access_key: "test-key-id".into(),
        secret_key: SECRET.into(),
        ..AwsConfig::default()
    }
}

/// All settings, with every AWS service at `endpoint`.
pub fn settings(endpoint: &str) -> Config {
    Config {
        aws: config(endpoint),
        ..Config::default()
    }
}

/// A request the mock received.
#[derive(Clone, Debug)]
pub struct Request {
    pub method: String,
    pub path: String,
    /// Header names in lower case.
    pub headers: String,
    pub body: String,
}

impl Request {
    pub fn json(&self) -> serde_json::Value {
        serde_json::from_str(&self.body).unwrap()
    }
}

pub enum Reply {
    Status(u16, String),
    /// Close the connection without answering.
    Close,
    /// Keep the connection open without answering.
    Silence,
}

impl Reply {
    pub fn ok(body: impl Into<String>) -> Self {
        Self::Status(200, body.into())
    }

    /// An error as the JSON services send it.
    pub fn json_error(status: u16, code: &str) -> Self {
        Self::Status(status, format!(r#"{{"__type":"{code}","message":"no"}}"#))
    }
}

pub struct Mock {
    pub endpoint: String,
    requests: Arc<Mutex<Vec<Request>>>,
}

impl Mock {
    /// Answer each request with what `answer` returns for it and its number, from 0.
    pub async fn start(answer: impl Fn(&Request, usize) -> Reply + Send + Sync + 'static) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}", listener.local_addr().unwrap());
        let requests: Arc<Mutex<Vec<Request>>> = Arc::default();
        let (seen, answer) = (Arc::clone(&requests), Arc::new(answer));
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let (seen, answer) = (Arc::clone(&seen), Arc::clone(&answer));
                tokio::spawn(async move {
                    let request = read(&mut stream).await;
                    let number = {
                        let mut seen = seen.lock().unwrap();
                        seen.push(request.clone());
                        seen.len() - 1
                    };
                    match answer(&request, number) {
                        Reply::Status(status, body) => {
                            let head = format!(
                                "HTTP/1.1 {status} X\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                                body.len()
                            );
                            let _ = stream.write_all((head + &body).as_bytes()).await;
                        }
                        Reply::Close => {}
                        Reply::Silence => std::future::pending().await,
                    }
                });
            }
        });
        Self { endpoint, requests }
    }

    pub fn requests(&self) -> Vec<Request> {
        self.requests.lock().unwrap().clone()
    }

    /// Wait for the first request, then let the time that nobody uses pass at once. A test of
    /// a silent server sees the real time limits without waiting for them.
    pub async fn skip_time_after_the_first_request(&self) {
        while self.requests.lock().unwrap().is_empty() {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        tokio::time::pause();
    }
}

async fn read(stream: &mut TcpStream) -> Request {
    let mut bytes = Vec::new();
    let mut buffer = vec![0; 64 * 1024];
    loop {
        let count = stream.read(&mut buffer).await.unwrap();
        bytes.extend_from_slice(&buffer[..count]);
        let Some(end) = bytes.windows(4).position(|w| w == b"\r\n\r\n") else {
            assert!(count > 0, "the request ended early");
            continue;
        };
        let head = String::from_utf8(bytes[..end].to_vec()).unwrap();
        let (first, headers) = head.split_once("\r\n").unwrap();
        let headers = headers.to_lowercase();
        let length = headers
            .lines()
            .find_map(|line| line.strip_prefix("content-length: "))
            .map_or(0, |length| length.parse().unwrap());
        if bytes.len() < end + 4 + length {
            assert!(count > 0, "the request ended early");
            continue;
        }
        let mut first = first.split(' ');
        return Request {
            method: first.next().unwrap().into(),
            path: first.next().unwrap().into(),
            headers,
            body: String::from_utf8(bytes[end + 4..].to_vec()).unwrap(),
        };
    }
}
