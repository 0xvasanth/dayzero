//! What handlers return, and what the client gets.

#[path = "support/calls/mod.rs"]
mod calls;

use std::time::Duration;

use bytes::Bytes;
use calls::{call, request};
use dayzero::error::{ErrorCode, ErrorResponse, ValidationError};
use dayzero::prelude::*;
use dayzero::runtime::Shutdown;
use dayzero::server::routes::{Download, Event, HeaderMap, Redirect, Sse};
use futures::{StreamExt, stream};
use http_body_util::BodyExt;

#[tokio::test]
async fn text_bytes_json_and_a_status() {
    let (text, bytes) = ("text/plain; charset=utf-8", "application/octet-stream");
    for (app, status, kind, body) in [
        (calls::get(async || "a"), 200, text, "a"),
        (calls::get(async || String::from("b")), 200, text, "b"),
        (calls::get(async || Bytes::from("c")), 200, bytes, "c"),
        (
            calls::get(async || Json([1, 2])),
            200,
            "application/json",
            "[1,2]",
        ),
        (
            calls::get(async || Ok::<_, Error>(Json(7))),
            200,
            "application/json",
            "7",
        ),
        (
            calls::get(async || (StatusCode::CREATED, "d")),
            201,
            text,
            "d",
        ),
    ] {
        let reply = call(&app, "GET", "/", &[]).await;
        assert_eq!((reply.status, reply.header("content-type")), (status, kind));
        assert_eq!(reply.body, body);
        assert_eq!(reply.header("content-length"), body.len().to_string());
    }
    let reply = call(
        &calls::get(async || StatusCode::NO_CONTENT),
        "GET",
        "/",
        &[],
    )
    .await;
    assert_eq!((reply.status, &*reply.body), (204, ""));
    for about_a_body in ["content-type", "content-length"] {
        assert!(!reply.headers.contains_key(about_a_body), "{about_a_body}");
    }
}

#[tokio::test]
async fn headers_replace_those_of_the_answer_and_cookies_add_up() {
    async fn handler() -> impl IntoResponse {
        let mut cookies = HeaderMap::new();
        cookies.append("set-cookie", "a=1".parse().unwrap());
        cookies.append("set-cookie", "b=2".parse().unwrap());
        let csv = [("content-type", "text/csv"), ("set-cookie", "c=3")];
        (StatusCode::CREATED, cookies, (csv, "1,2"))
    }
    let reply = call(&calls::get(handler), "GET", "/", &[]).await;
    assert_eq!(
        (reply.status, reply.header("content-type")),
        (201, "text/csv")
    );
    assert_eq!(reply.headers.get_all("content-type").iter().count(), 1);
    let cookies: Vec<_> = reply.headers.get_all("set-cookie").iter().collect();
    assert_eq!(cookies, ["c=3", "a=1", "b=2"]);
}

#[tokio::test]
async fn an_answer_that_cannot_be_sent_is_a_500_whatever_stands_in_front_of_it() {
    type Unsendable = std::collections::HashMap<Vec<u8>, u8>;
    // JSON has no keys that are lists.
    fn bad_json() -> Json<Unsendable> {
        Json([(vec![1], 1)].into())
    }
    fn bad_header() -> [(&'static str, String); 1] {
        [("x-name", "a\r\nset-cookie: b=1".to_owned())]
    }
    for app in [
        calls::get(async || bad_json()),
        calls::get(async || (StatusCode::CREATED, bad_json())),
        calls::get(async || (StatusCode::CREATED, bad_header(), "a")),
        calls::get(async || Redirect::to("/\r\nx: y")),
    ] {
        let reply = call(&app, "GET", "/", &[]).await;
        assert_eq!(
            reply.refusal_message(),
            (500, "Something went wrong".into())
        );
        assert!(!reply.headers.contains_key("set-cookie"));
    }
}

#[tokio::test]
async fn redirects_say_where_to_go_and_how() {
    for (app, status) in [
        (calls::get(async || Redirect::to("/in?next=%2F")), 303),
        (
            calls::get(async || Redirect::temporary("/in?next=%2F")),
            307,
        ),
        (
            calls::get(async || Redirect::permanent("/in?next=%2F")),
            308,
        ),
    ] {
        let reply = call(&app, "GET", "/", &[]).await;
        assert_eq!(
            (reply.status, reply.header("location")),
            (status, "/in?next=%2F")
        );
    }
}

#[tokio::test]
async fn an_export_that_fails_halfway_is_a_broken_answer() {
    async fn export() -> Download {
        let rows = [
            Ok("1\n"),
            Ok("2\n"),
            Err(std::io::Error::other("the database is gone")),
        ];
        let rows = stream::iter(rows).map(|row| row.map(Bytes::from));
        Download::new("text/csv", rows).file_name("notes.csv")
    }
    let response = calls::get(export)
        .handle(request("GET", "/", &[], ""))
        .await;
    assert_eq!(response.status(), 200);
    assert_eq!(response.headers()["content-type"], "text/csv");
    let name = response.headers()["content-disposition"].to_str().unwrap();
    assert!(
        name.starts_with("attachment; filename=\"notes.csv\""),
        "{name}"
    );
    assert!(!response.headers().contains_key("content-length"));
    let mut body = response.into_body();
    for row in ["1\n", "2\n"] {
        let frame = body.frame().await.unwrap().unwrap();
        assert_eq!(frame.into_data().unwrap(), row);
    }
    assert!(body.frame().await.unwrap().is_err());
}

#[tokio::test]
async fn a_large_answer_is_made_only_as_fast_as_it_is_read() {
    async fn endless() -> Download {
        let rows = stream::repeat(Bytes::from("row\n")).map(Ok::<_, std::io::Error>);
        Download::new("text/csv", rows)
    }
    let response = calls::get(endless)
        .handle(request("GET", "/", &[], ""))
        .await;
    let some = response.into_body().into_stream().take(3).count().await;
    assert_eq!(some, 3);
}

/// An event, and then nothing.
async fn quiet() -> Sse {
    let events = stream::iter([Event::text("hi").name("note")]).chain(stream::pending());
    Sse::new(events).keep_alive(Duration::from_secs(15))
}

#[tokio::test(start_paused = true)]
async fn live_events_are_kept_alive_and_end_when_the_app_stops() {
    let shutdown = Shutdown::new(Default::default());
    let mut clients = Clients::default();
    clients.insert(shutdown.clone());
    let routes = Routes::new("/").get("/", quiet, Access::Public);
    let app = routes.connect(&clients).unwrap();
    let response = app.handle(request("GET", "/", &[], "")).await;
    assert_eq!(response.headers()["content-type"], "text/event-stream");
    assert_eq!(response.headers()["cache-control"], "no-cache");
    let mut chunks = Box::pin(response.into_body().into_stream());
    assert_eq!(
        chunks.next().await.unwrap().unwrap(),
        "event: note\ndata: hi\n\n"
    );
    let start = tokio::time::Instant::now();
    assert_eq!(chunks.next().await.unwrap().unwrap(), ":\n\n");
    assert_eq!(start.elapsed().as_secs(), 15);
    shutdown.trigger();
    // The end, and not a failure.
    assert!(chunks.next().await.is_none());
}

#[tokio::test]
async fn live_events_end_with_their_stream_also_without_an_app() {
    async fn two() -> Sse {
        Sse::new(stream::iter(["a", "b"]).map(Event::text))
    }
    let reply = call(&calls::get(two), "GET", "/", &[]).await;
    assert_eq!(reply.body, "data: a\n\ndata: b\n\n");
}

#[tokio::test]
async fn an_error_sets_the_status_and_its_json_does_not_change() {
    async fn handler() -> Result<String> {
        let mut error = Error::new(ErrorCode::NotFound, "User {user_id} not found")
            .with_param("user_id", 7)
            .with_request_id("req_1");
        error.timestamp = "2025-01-11T10:30:00Z".parse().unwrap();
        Err(error)
    }
    let reply = call(&calls::get(handler), "GET", "/", &[]).await;
    assert_eq!(
        (reply.status, reply.header("content-type")),
        (404, "application/json")
    );
    assert_eq!(
        reply.body,
        concat!(
            r#"{"error":{"code":"NOT_FOUND","type":"not_found","#,
            r#""message":"User {user_id} not found","params":{"user_id":7},"status":404,"#,
            r#""request_id":"req_1","timestamp":"2025-01-11T10:30:00Z"}}"#
        )
    );
}

#[tokio::test]
async fn validation_failures_list_each_field() {
    async fn handler() -> Result<String> {
        let errors = vec![
            ValidationError::invalid_email("email", "nope"),
            ValidationError::too_short("name", 2, 1),
        ];
        Err(Error::validation("Request validation failed", errors))
    }
    let reply = call(&calls::get(handler), "GET", "/", &[]).await;
    assert_eq!(reply.status, 422);
    let fields = &reply.error()["validation_errors"];
    assert_eq!(
        (&fields[0]["field"], &fields[0]["code"]),
        (&"email".into(), &"INVALID_EMAIL".into())
    );
    assert_eq!(
        (&fields[1]["field"], &fields[1]["code"]),
        (&"name".into(), &"TOO_SHORT".into())
    );
}

#[tokio::test]
async fn an_error_response_uses_its_own_status() {
    async fn handler() -> ErrorResponse {
        Error::new(ErrorCode::RateLimited, "Slow down").into()
    }
    let reply = call(&calls::get(handler), "GET", "/", &[]).await;
    assert_eq!(
        (reply.status, &reply.error()["code"]),
        (429, &"RATE_LIMITED".into())
    );
}

#[tokio::test]
async fn an_impossible_status_becomes_500_instead_of_panicking() {
    async fn handler() -> Result<String> {
        Err(Error::not_found("x").with_status(42))
    }
    let reply = call(&calls::get(handler), "GET", "/", &[]).await;
    assert_eq!(reply.status, 500);
    assert_eq!(reply.error()["status"], 500, "the body says the same");
}

#[cfg(feature = "validator")]
#[tokio::test]
async fn a_failed_check_becomes_a_422_through_the_question_mark() {
    use validator::Validate;

    #[derive(Validate)]
    struct Signup {
        #[validate(length(min = 2, max = 4))]
        name: String,
    }
    async fn handler() -> Result<String> {
        let name = "too long".into();
        Signup { name }.validate()?;
        Ok("created".into())
    }
    let reply = call(&calls::get(handler), "GET", "/", &[]).await;
    assert_eq!(reply.status, 422);
    let field = &reply.error()["validation_errors"][0];
    assert_eq!(
        (&field["field"], &field["code"]),
        (&"name".into(), &"TOO_LONG".into())
    );
}
