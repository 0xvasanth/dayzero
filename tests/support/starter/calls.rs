//! Calls to a copy of the starter over HTTP.

use std::net::SocketAddr;
use std::time::Duration;

use serde_json::Value;
use tokio::time::{sleep, timeout};

use super::LIMIT;
use crate::wire::{Answer, Client, ask};

const BOUNDARY: &str = "a-boundary";

/// Someone who calls the app. By default without a token.
#[derive(Default)]
pub struct Caller {
    token: Option<String>,
}

/// What a request brings along.
#[derive(Clone, Copy)]
pub enum Send<'a> {
    Nothing,
    Json(&'a str),
    /// The fields of a form without a file.
    Form(&'a str),
    Text(&'a str),
    /// A form with a file in the field `picture`.
    Picture(&'a [u8]),
}

impl Caller {
    /// Sign up at this copy.
    pub async fn sign_up(copy: SocketAddr) -> Self {
        let new = Send::Json(r#"{"name": "Ann"}"#);
        let user = Self::default().call(copy, "POST", "/users", new).await;
        let user: Value = serde_json::from_str(&user.body).unwrap();
        Self::with_token(user["token"].as_str().unwrap())
    }

    pub fn with_token(token: &str) -> Self {
        Self {
            token: Some(token.into()),
        }
    }

    /// Send one request on a connection of its own.
    pub async fn call(&self, copy: SocketAddr, method: &str, path: &str, send: Send<'_>) -> Answer {
        let mut headers = String::new();
        if let Some(token) = &self.token {
            headers += &format!("authorization: Bearer {token}\r\n");
        }
        let body = match send {
            Send::Nothing => Vec::new(),
            Send::Json(text) => {
                headers += "content-type: application/json\r\n";
                text.into()
            }
            Send::Form(fields) => {
                headers += "content-type: application/x-www-form-urlencoded\r\n";
                fields.into()
            }
            Send::Text(text) => {
                headers += "content-type: text/plain\r\n";
                text.into()
            }
            Send::Picture(content) => {
                headers += &format!("content-type: multipart/form-data; boundary={BOUNDARY}\r\n");
                form(content)
            }
        };
        let mut client = Client::connect(copy).await;
        client.send(&ask(method, path, &headers, &body)).await;
        client.answer(false).await
    }

    pub async fn get(&self, copy: SocketAddr, path: &str) -> Answer {
        self.call(copy, "GET", path, Send::Nothing).await
    }

    /// Write the next note, which gets this id, with a picture of as many bytes.
    pub async fn add_note_with_picture(&self, copy: SocketAddr, id: usize) {
        let new = Send::Json(r#"{"title": "Buy milk"}"#);
        let note = self.call(copy, "POST", "/notes", new).await;
        let expected = format!(r#"{{"id":{id},"title":"Buy milk"}}"#);
        assert_eq!((note.status, note.body), (Some(201), expected));
        let (path, picture) = (format!("/notes/{id}/picture"), "x".repeat(id));
        let sent = self.call(copy, "PUT", &path, Send::Picture(picture.as_bytes()));
        assert_eq!(sent.await.status, Some(200));
    }

    /// Ask for the preview of a note until it is there.
    pub async fn preview(&self, copy: SocketAddr, note: usize) -> Answer {
        let path = format!("/notes/{note}/preview");
        let arrives = async {
            loop {
                let answer = self.get(copy, &path).await;
                if answer.status != Some(404) {
                    return answer;
                }
                sleep(Duration::from_millis(50)).await;
            }
        };
        let arrived = timeout(LIMIT, arrives).await;
        arrived.unwrap_or_else(|_| panic!("note {note} never got its preview"))
    }
}

fn form(content: &[u8]) -> Vec<u8> {
    let head = format!(
        "--{BOUNDARY}\r\ncontent-disposition: form-data; name=\"picture\"; \
         filename=\"a.png\"\r\ncontent-type: image/png\r\n\r\n"
    );
    let mut form = head.into_bytes();
    form.extend(content);
    form.extend(format!("\r\n--{BOUNDARY}--\r\n").as_bytes());
    form
}
