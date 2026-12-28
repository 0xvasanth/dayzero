//! The whole app, with a real database and without a port. Each test gets empty tables.

use dayzero::prelude::*;
use dayzero::testing::{RunningApp, TestApp};
use serde_json::{Value, json};

async fn start() -> RunningApp {
    let app = TestApp::new(notes::app()).replace(Storage::temporary());
    app.start().await.unwrap()
}

/// Sign up, and return the token.
async fn ann(app: &RunningApp) -> String {
    let answer = app.post("/users").json(&json!({ "name": "Ann" })).await;
    let user: Value = answer.expect_status(200).json();
    user["token"].as_str().unwrap().to_owned()
}

/// Write a note, and return its address.
async fn write(app: &RunningApp, token: &str, title: &str) -> String {
    let new = json!({ "title": title });
    let answer = app.post("/notes").bearer(token).json(&new).await;
    let note: Value = answer.expect_status(200).json();
    format!("/notes/{}", note["id"])
}

#[tokio::test]
async fn everyone_reads_a_note_and_only_a_user_writes_one() {
    let app = start().await;
    let new = json!({ "title": "Buy milk" });
    app.post("/notes").json(&new).await.expect_status(401);
    let guessed = app.post("/notes").bearer("guessed").json(&new);
    guessed.await.expect_status(401);

    let note = write(&app, &ann(&app).await, "Buy milk").await;
    let shown: Value = app.get(&note).await.expect_status(200).json();
    assert_eq!(shown["title"], "Buy milk");
    app.get("/notes/99").await.expect_status(404);
}

#[tokio::test]
async fn the_list_goes_on_where_the_page_before_ended() {
    let app = start().await;
    let token = ann(&app).await;
    for title in ["one", "two", "three"] {
        write(&app, &token, title).await;
    }
    let first: Value = app.get("/notes?size=2").await.expect_status(200).json();
    assert_eq!(first["items"][1]["title"], "two");

    let cursor = first["next_cursor"].as_str().unwrap();
    let second = app.get(&format!("/notes?size=2&cursor={cursor}")).await;
    let second: Value = second.expect_status(200).json();
    assert_eq!(second["items"][0]["title"], "three");
    assert_eq!(second["has_more"], false);
}

#[tokio::test]
async fn a_picture_gets_its_preview_in_the_background() {
    let app = start().await;
    let token = ann(&app).await;
    let note = write(&app, &token, "Buy milk").await;
    let (picture, preview) = (format!("{note}/picture"), format!("{note}/preview"));

    let sent = app.put(&picture).bearer(&token);
    let sent = sent.file("picture", "milk.png", "image/png", &b"\x89PNG\r\n"[..]);
    sent.await.expect_status(200);
    app.get(&preview).await.expect_status(404);

    assert_eq!(app.finish_jobs().await.unwrap(), 1);
    let shown = app.get(&preview).await.expect_status(200);
    assert_eq!(shown.text(), "PNG, 6 bytes");
}

#[tokio::test]
async fn a_picture_needs_a_note() {
    let app = start().await;
    let sent = app.put("/notes/99/picture").bearer(&ann(&app).await);
    let sent = sent.file("picture", "milk.png", "image/png", "white");
    sent.await.expect_status(404);
    assert_eq!(app.finish_jobs().await.unwrap(), 0);
}

/// The rules that check a request are the ones that tools such as Swagger show.
#[tokio::test]
async fn the_description_shows_the_rules_that_hold() {
    let app = start().await;
    let file: Value = app.get("/openapi.json").await.expect_status(200).json();
    let title = &file["components"]["schemas"]["NewNote"]["properties"]["title"];
    assert_eq!(
        (&title["minLength"], &title["maxLength"]),
        (&json!(1), &json!(100))
    );
    // The comment above the handler.
    assert_eq!(file["paths"]["/notes"]["post"]["summary"], "Write a note.");

    let token = ann(&app).await;
    for (letters, status) in [(0, 422), (100, 200), (101, 422)] {
        let new = json!({ "title": "x".repeat(letters) });
        let answer = app.post("/notes").bearer(&token).json(&new).await;
        answer.expect_status(status);
    }
    app.get("/notes/0").await.expect_status(422);
}
