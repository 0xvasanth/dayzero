//! A small HTTP/1 client that shows exactly what the server sent.

use std::net::SocketAddr;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::timeout;

/// Longer than an answer should take; only reached when a test fails.
const LIMIT: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Answer {
    /// `None` when the server closed the connection without an answer.
    pub status: Option<u16>,
    pub headers: Vec<(String, String)>,
    pub body: String,
    /// The body had an end: its full length, or the last chunk.
    pub complete: bool,
}

impl Answer {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }
}

pub struct Client {
    pub stream: TcpStream,
    buffer: Vec<u8>,
}

impl Client {
    pub async fn connect(addr: SocketAddr) -> Self {
        let stream = TcpStream::connect(addr).await.unwrap();
        stream.set_nodelay(true).unwrap();
        Self {
            stream,
            buffer: Vec::new(),
        }
    }

    pub async fn send(&mut self, bytes: &[u8]) -> bool {
        self.stream.write_all(bytes).await.is_ok()
    }

    async fn more(&mut self) -> bool {
        let mut chunk = [0; 16 << 10];
        match timeout(LIMIT, self.stream.read(&mut chunk)).await {
            Ok(Ok(0)) | Ok(Err(_)) => false,
            Err(_) => {
                self.buffer.extend_from_slice(b"<<no answer in time>>");
                false
            }
            Ok(Ok(length)) => {
                self.buffer.extend_from_slice(&chunk[..length]);
                true
            }
        }
    }

    async fn line(&mut self) -> Option<String> {
        loop {
            if let Some(end) = self.buffer.windows(2).position(|pair| pair == b"\r\n") {
                let line: Vec<_> = self.buffer.drain(..end + 2).collect();
                return Some(latin1(&line[..end]));
            }
            if !self.more().await {
                return None;
            }
        }
    }

    async fn take(&mut self, length: usize) -> (String, bool) {
        while self.buffer.len() < length {
            if !self.more().await {
                let rest = std::mem::take(&mut self.buffer);
                return (latin1(&rest), false);
            }
        }
        let bytes: Vec<_> = self.buffer.drain(..length).collect();
        (latin1(&bytes), true)
    }

    /// Read one answer. `head` says that the request was a HEAD, which has no body.
    pub async fn answer(&mut self, head: bool) -> Answer {
        let nothing = Answer {
            status: None,
            headers: vec![],
            body: String::new(),
            complete: false,
        };
        let Some(line) = self.line().await else {
            return nothing;
        };
        let status = line
            .split(' ')
            .nth(1)
            .and_then(|status| status.parse().ok());
        let mut headers = Vec::new();
        loop {
            match self.line().await {
                Some(line) if line.is_empty() => break,
                Some(line) => {
                    let (name, value) = line.split_once(':').unwrap_or((&line, ""));
                    headers.push((name.to_lowercase(), value.trim().to_owned()));
                }
                None => return nothing,
            }
        }
        headers.retain(|(name, _)| name != "date");
        headers.sort();
        let mut answer = Answer {
            status,
            headers,
            body: String::new(),
            complete: true,
        };
        let empty = head || matches!(status, Some(100..200 | 204 | 304));
        if empty {
            return answer;
        }
        if answer.header("transfer-encoding") == Some("chunked") {
            loop {
                let size = self.line().await;
                let Some(size) = size.and_then(|size| usize::from_str_radix(size.trim(), 16).ok())
                else {
                    answer.complete = false;
                    return answer;
                };
                let (chunk, whole) = self.take(size + 2).await;
                answer.body.push_str(chunk.trim_end_matches("\r\n"));
                if !whole {
                    answer.complete = false;
                    return answer;
                }
                if size == 0 {
                    return answer;
                }
            }
        }
        match answer
            .header("content-length")
            .and_then(|length| length.parse().ok())
        {
            Some(length) => (answer.body, answer.complete) = self.take(length).await,
            None => {
                while self.more().await {}
                answer.body = latin1(&std::mem::take(&mut self.buffer));
                answer.complete = true;
            }
        }
        answer
    }

    /// Send a GET and read its answer.
    pub async fn get(&mut self, path: &str) -> Answer {
        assert!(self.send(&get(path)).await, "the connection is closed");
        self.answer(false).await
    }

    /// Everything that the server sends until it closes the connection.
    pub async fn rest(&mut self) -> String {
        while self.more().await {}
        latin1(&std::mem::take(&mut self.buffer))
    }

    /// Read until some text has arrived, and say whether it did.
    pub async fn until(&mut self, text: &str) -> bool {
        while !latin1(&self.buffer).contains(text) {
            if !self.more().await {
                return false;
            }
        }
        true
    }
}

pub fn get(path: &str) -> Vec<u8> {
    ask("GET", path, "", b"")
}

/// A request as bytes. Each of `headers` ends with `\r\n`.
pub fn ask(method: &str, path: &str, headers: &str, body: &[u8]) -> Vec<u8> {
    let mut request = format!("{method} {path} HTTP/1.1\r\nhost: test\r\n{headers}");
    if !body.is_empty() || method == "POST" {
        request += &format!("content-length: {}\r\n", body.len());
    }
    let mut request = (request + "\r\n").into_bytes();
    request.extend_from_slice(body);
    request
}

/// A request that does not say how long its body is.
pub fn chunked(path: &str, headers: &str, chunks: &[&[u8]]) -> Vec<u8> {
    let head = format!("POST {path} HTTP/1.1\r\nhost: test\r\n{headers}");
    let mut request = (head + "transfer-encoding: chunked\r\n\r\n").into_bytes();
    for chunk in chunks.iter().chain([&&b""[..]]) {
        request.extend_from_slice(format!("{:x}\r\n", chunk.len()).as_bytes());
        request.extend_from_slice(chunk);
        request.extend_from_slice(b"\r\n");
    }
    request
}

fn latin1(bytes: &[u8]) -> String {
    match std::str::from_utf8(bytes) {
        Ok(text) => text.to_owned(),
        Err(_) => bytes.iter().map(|&byte| byte as char).collect(),
    }
}
