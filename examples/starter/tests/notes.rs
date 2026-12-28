//! The whole app, with a real database and without a port. Each test gets empty tables.

use dayzero::prelude::*;
use dayzero::testing::{RunningApp, TestApp};
use dayzero::types::random_id;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

async fn start() -> RunningApp {
    let app = TestApp::new(notes::app()).replace(Storage::temporary());
    app.start().await.unwrap()
}

/// Sign up, and return the token.
async fn ann(app: &RunningApp) -> String {
    let answer = app.post("/users").json(&json!({ "name": "Ann" })).await;
    let user: Value = answer.expect_status(201).json();
    user["token"].as_str().unwrap().to_owned()
}

/// Write a note, and return its address.
async fn write(app: &RunningApp, token: &str, title: &str) -> String {
    let new = json!({ "title": title });
    let answer = app.post("/notes").bearer(token).json(&new).await;
    let note: Value = answer.expect_status(201).json();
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
    let old = app.get(&format!("{note}/thumbnail")).await;
    assert_eq!(old.expect_status(200).text(), "PNG, 6 bytes");
}

/// A stand-in for the app that hears about previews.
#[tokio::test]
async fn a_webhook_and_the_caption_reach_their_place() {
    let receiver = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}/previews", receiver.local_addr().unwrap());
    let app = TestApp::new(notes::app()).replace(Storage::temporary());
    let app = app.set("webhooks.preview_ready", address).start().await;
    let app = app.unwrap();
    let token = ann(&app).await;
    let note = write(&app, &token, "Buy milk").await;

    let form = "--b\r\ncontent-disposition: form-data; name=\"caption\"\r\n\r\nOat milk\r\n\
                --b\r\ncontent-disposition: form-data; name=\"picture\"; filename=\"a.gif\"\r\n\r\n\
                GIF89a\r\n--b--\r\n";
    let sent = app.put(&format!("{note}/picture")).bearer(&token);
    let sent = sent.header("content-type", "multipart/form-data; boundary=b");
    sent.body(form).await.expect_status(200);

    let hears = async {
        let (mut call, _) = receiver.accept().await.unwrap();
        let mut heard = Vec::new();
        while !heard.ends_with(b"}") {
            assert_ne!(call.read_buf(&mut heard).await.unwrap(), 0);
        }
        let answer = b"HTTP/1.1 204 No Content\r\nconnection: close\r\n\r\n";
        call.write_all(answer).await.unwrap();
        String::from_utf8(heard).unwrap()
    };
    let (done, heard) = tokio::join!(app.finish_jobs(), hears);
    assert_eq!(done.unwrap(), 1);
    assert!(heard.starts_with("POST /previews "), "{heard}");
    assert!(heard.ends_with(r#"{"note":1}"#), "{heard}");
    let shown = app.get(&format!("{note}/preview")).await;
    assert_eq!(shown.expect_status(200).text(), "Oat milk: GIF, 6 bytes");
}

#[tokio::test]
async fn a_repeated_request_writes_one_note() {
    let app = start().await;
    let token = ann(&app).await;
    // Redis remembers it longer than this test.
    let (key, new) = (random_id(), json!({ "title": "Buy milk" }));
    for _ in 0..2 {
        let sent = app.post("/notes").bearer(&token);
        let sent = sent.header("idempotency-key", &key).json(&new).await;
        assert_eq!(sent.expect_status(201).json::<Value>()["id"], 1);
    }
    let all: Value = app.get("/notes").await.expect_status(200).json();
    assert_eq!(all["items"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn notes_come_and_go_as_text_files() {
    let app = start().await;
    let token = ann(&app).await;
    let import = |text: String| app.post("/notes/import").bearer(&token).body(text);
    import("Milk\n\n Bread \n".into()).await.expect_status(201);
    // One bad line, and none of them is saved.
    let bad = format!("Salt\n{}", "x".repeat(101));
    import(bad).await.expect_status(422);
    import("Salt\n".repeat(101)).await.expect_status(422);
    let all: Value = app.get("/notes").await.expect_status(200).json();
    assert_eq!(all["items"].as_array().unwrap().len(), 2);

    let file = app.get("/notes/2/file").await.expect_status(200);
    assert_eq!(file.text(), "Bread");
    let name = file.header("content-disposition");
    assert_eq!(name, Some("attachment; filename=\"note-2.txt\""));
}

#[tokio::test]
async fn a_web_form_can_sign_up() {
    let app = start().await;
    let form = |name| app.post("/users/form").form(&[("name", name)]);
    form("").await.expect_status(422);
    let user: Value = form("Ann").await.expect_status(201).json();
    write(&app, user["token"].as_str().unwrap(), "Buy milk").await;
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
    let write = &file["paths"]["/notes"]["post"];
    assert_eq!(write["summary"], "Write a note.");
    // And what its `#[api(…)]` says.
    assert_eq!(write["parameters"][0]["name"], "idempotency-key");
    assert_eq!(write["security"], json!([{ "token": ["notes:write"] }]));
    let old = &file["paths"]["/notes/{id}/thumbnail"]["get"];
    assert_eq!(old["deprecated"], true);
    assert!(file["webhooks"]["preview-ready"].is_object());
    assert_eq!(file["paths"].get("/"), None);
    let yaml = app.get("/openapi.yaml").await.expect_status(200);
    assert!(yaml.text().contains("title: Notes"));

    let token = ann(&app).await;
    for (letters, status) in [(0, 422), (100, 201), (101, 422)] {
        let new = json!({ "title": "x".repeat(letters) });
        let answer = app.post("/notes").bearer(&token).json(&new).await;
        answer.expect_status(status);
    }
    app.get("/notes/0").await.expect_status(422);
}
