//! Calling the routes of an app without a port.
#![allow(dead_code, unreachable_pub)]

use dayzero::server::routes::{Handler, Service};
use dayzero::{Access, Body, Clients, IntoResponse, Request, Response, Routes};
use http::HeaderMap;
use http_body_util::BodyExt;
use serde_json::Value;

pub const JSON: (&str, &str) = ("content-type", "application/json");

pub struct Reply {
    pub status: u16,
    pub headers: HeaderMap,
    pub body: String,
}

impl Reply {
    #[track_caller]
    pub fn header(&self, name: &str) -> &str {
        let value = self.headers.get(name);
        let value = value.unwrap_or_else(|| panic!("no header {name}"));
        value.to_str().unwrap()
    }

    /// The `error` object of the JSON for errors, whose status must match.
    #[track_caller]
    pub fn error(&self) -> Value {
        assert_eq!(self.header("content-type"), "application/json");
        let body: Value = serde_json::from_str(&self.body).unwrap();
        assert_eq!(body["error"]["status"], self.status);
        body["error"].clone()
    }

    /// The status, and the code of the error.
    #[track_caller]
    pub fn refusal(&self) -> (u16, String) {
        let code = self.error()["code"].as_str().unwrap().to_owned();
        (self.status, code)
    }

    /// The status, and the message of the error.
    #[track_caller]
    pub fn refusal_message(&self) -> (u16, String) {
        let message = self.error()["message"].as_str().unwrap().to_owned();
        (self.status, message)
    }
}

/// Routes that need no clients.
#[track_caller]
pub fn connect(routes: Routes) -> Service {
    routes.connect(&Clients::default()).unwrap()
}

/// One route at `/` that takes `GET`.
pub fn get<Args: 'static>(
    handler: impl Handler<Request, Args, Output: IntoResponse + 'static>,
) -> Service {
    connect(Routes::new("/").get("/", handler, Access::Public))
}

/// One route at `/` that takes `POST`.
pub fn post<Args: 'static>(
    handler: impl Handler<Request, Args, Output: IntoResponse + 'static>,
) -> Service {
    connect(Routes::new("/").post("/", handler, Access::Public))
}

pub fn request(
    method: &str,
    uri: &str,
    headers: &[(&str, &str)],
    body: impl Into<Body>,
) -> Request {
    let builder = http::Request::builder().method(method).uri(uri);
    let add = |builder: http::request::Builder, (name, value): &(&str, &str)| {
        builder.header(*name, *value)
    };
    let builder = headers.iter().fold(builder, add);
    builder.body(body.into()).unwrap()
}

pub async fn read(response: Response) -> Reply {
    let (parts, body) = response.into_parts();
    let body = body.collect().await.unwrap().to_bytes();
    Reply {
        status: parts.status.as_u16(),
        headers: parts.headers,
        body: String::from_utf8(body.to_vec()).unwrap(),
    }
}

pub async fn send(service: &Service, request: Request) -> Reply {
    read(service.handle(request).await).await
}

pub async fn call(service: &Service, method: &str, uri: &str, headers: &[(&str, &str)]) -> Reply {
    send(service, request(method, uri, headers, "")).await
}
