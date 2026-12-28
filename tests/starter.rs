//! The test that decides about release 0.1: the starter app gives the same answers on both web
//! frameworks and both ORMs, and loses no job when a copy of it is killed.
//!
//! Every copy is a program with a port of its own: this one, which runs the app instead of its
//! tests when a test starts it.
#![cfg(all(
    unix,
    feature = "axum",
    feature = "actix",
    feature = "seaorm",
    feature = "toasty",
    feature = "postgres",
    feature = "redis",
    feature = "http",
    feature = "s3",
    feature = "validator"
))]
// Toasty's macro asks for a feature of the app.
#![allow(unexpected_cfgs)]
#![allow(clippy::duplicate_mod, reason = "see `starter` below")]

#[path = "support/clients/mod.rs"]
mod common;
#[path = "support/database/mod.rs"]
mod database;
#[path = "support/starter/mod.rs"]
mod program;
#[path = "support/server/wire.rs"]
#[allow(dead_code)]
mod wire;

/// The files of the starter app call each other `crate::db` and so on, and `crate` is this program.
/// So these four are here as well, and not only in `starter` below.
#[path = "../examples/starter/src/db/mod.rs"]
#[allow(dead_code, unused_imports)]
mod db;
#[path = "../examples/starter/src/handlers/mod.rs"]
#[allow(dead_code)]
mod handlers;
#[path = "../examples/starter/src/jobs/mod.rs"]
mod jobs;
#[path = "../examples/starter/src/schema/mod.rs"]
mod schema;
/// The starter app as it is.
#[path = "../examples/starter/src/lib.rs"]
#[allow(dead_code, reason = "its files use the modules above, not its own")]
mod starter;
/// The same app on Toasty.
#[path = "support/starter_toasty/mod.rs"]
mod starter_toasty;

use dayzero::Actix;
use dayzero::config::Loader;
use dayzero::storage::S3;
use futures::future::join_all;
use serde_json::Value;

use common::{available, aws_endpoint, unique};
use program::calls::{Caller, Send};
use program::held_picture::HeldPicture;
use program::{Home, Variant};
use wire::Answer;

/// Not a test of its own: the program that the tests below start.
///
/// The first word after its name picks the command, as in every app. `cargo test` takes the same
/// word for a part of the name of a test, so this name holds those that are used.
#[test]
fn the_app_can_serve_work_and_check() {
    let Some(variant) = Variant::asked_for() else {
        return;
    };
    let app = match variant.orm {
        "toasty" => starter_toasty::app(),
        _ => starter::app(),
    };
    let app = match variant.framework {
        "Actix" => app.server(Actix),
        _ => app,
    };
    app.run().unwrap();
}

/// What the starter answers, whatever it is built of: the call, then the status and the content.
/// Of an error it is the code and the message.
const ANSWERS: &[&str] = &[
    r#"GET /notes -> 200 {"items":[],"has_more":false}"#,
    "POST /notes -> 401 UNAUTHORIZED: Authentication is required",
    "POST /notes -> 401 UNAUTHORIZED: Authentication is required",
    r#"POST /notes -> 201 {"id":1,"title":"Buy milk"}"#,
    r#"POST /notes -> 201 {"id":2,"title":"Zwölf Eier"}"#,
    r#"POST /notes -> 201 {"id":3,"title":"Bread"}"#,
    "POST /notes -> 422 VALIDATION_ERROR: missing field `title` at line 1 column 18",
    "POST /notes -> 400 INVALID_FORMAT: EOF while parsing a value at line 1 column 10",
    "POST /notes -> 422 VALIDATION_ERROR: A text has a character that cannot be stored, such as NUL",
    "POST /notes -> 415 UNSUPPORTED_MEDIA_TYPE: Expected a request with `Content-Type: application/json`",
    r#"GET /notes/1 -> 200 {"id":1,"title":"Buy milk"}"#,
    "GET /notes/99 -> 404 NOT_FOUND: note not found",
    "GET /notes/milk -> 422 VALIDATION_ERROR: cannot read `milk` as i64",
    r#"GET /notes?size=2 -> 200 {"items":[{"id":1,"title":"Buy milk"},{"id":2,"title":"Zwölf Eier"}],"has_more":true,"next_cursor":"32"}"#,
    r#"GET /notes?size=2&cursor=32 -> 200 {"items":[{"id":3,"title":"Bread"}],"has_more":false}"#,
    "GET /notes?size=0 -> 422 VALIDATION_ERROR: size must be from 1 to 100",
    "GET /notes?cursor=milk -> 422 VALIDATION_ERROR: cursor is not valid, start again without one",
    r#"POST /notes/import -> 201 [{"id":4,"title":"Rice"},{"id":5,"title":"Tea"}]"#,
    "POST /notes/import -> 422 VALIDATION_ERROR: Request validation failed",
    "GET /notes/1/file -> 200 Buy milk",
    "GET /notes/99/file -> 404 NOT_FOUND: note not found",
    "POST /users/form -> 422 VALIDATION_ERROR: Request validation failed",
    "PUT /notes/1/picture -> 401 UNAUTHORIZED: Authentication is required",
    "PUT /notes/99/picture -> 404 NOT_FOUND: note not found",
    "PUT /notes/1/picture -> 415 UNSUPPORTED_MEDIA_TYPE: Expected a request with `Content-Type: multipart/form-data`",
    "PUT /notes/1/picture -> 200",
    "GET /notes/2/preview -> 404 NOT_FOUND: preview not found",
    "GET /notes/2/thumbnail -> 404 NOT_FOUND: preview not found",
    "DELETE /notes/1 -> 405 METHOD_NOT_ALLOWED: This address does not support the method",
    "GET / -> 200 This app keeps notes. What it can do is at /openapi.json.",
    "GET /milk -> 404 NOT_FOUND: There is nothing at this address",
    r#"GET /health -> 200 {"services":{"database":"ok","queue":"ok","redis":"ok","storage":"ok"},"status":"ok"}"#,
    r#"GET /health/ready -> 200 {"status":"ready"}"#,
    "GET /notes/1/preview -> 200 PNG, 4 bytes",
];

#[tokio::test(flavor = "multi_thread")]
async fn both_frameworks_and_both_orms_give_the_same_answers() {
    let all = join_all(Variant::ALL.map(ask_everything)).await;
    let all: Option<Vec<_>> = all.into_iter().collect();
    let Some(all) = all else { return };
    for (variant, answers) in Variant::ALL.iter().zip(&all) {
        let lines: Vec<_> = answers.iter().map(|(line, _)| line.as_str()).collect();
        assert_eq!(lines, ANSWERS, "{variant:?}");
        for ((line, headers), (_, first)) in answers.iter().zip(&all[0]) {
            assert_eq!(
                headers,
                first,
                "{line} on {variant:?} and {:?}",
                Variant::ALL[0]
            );
        }
    }
}

/// Every call, in one line with its answer, and the headers of the answer.
async fn ask_everything(variant: Variant) -> Option<Vec<(String, Headers)>> {
    let home = Home::new(variant).await?;
    let mut copy = home.start("").await;
    let nobody = Caller::default();
    let ann = Caller::sign_up(copy.address).await;
    let stranger = Caller::with_token("guessed");
    let json = Send::Json;
    let milk = r#"{"title": "Buy milk"}"#;
    let picture = Send::Picture(b"\x89PNG");
    let too_long = format!("Salt\n{}", "x".repeat(101));

    let mut answers = Vec::new();
    for (caller, method, path, send) in [
        (&nobody, "GET", "/notes", Send::Nothing),
        (&nobody, "POST", "/notes", json(milk)),
        (&stranger, "POST", "/notes", json(milk)),
        (&ann, "POST", "/notes", json(milk)),
        (&ann, "POST", "/notes", json(r#"{"title": "Zwölf Eier"}"#)),
        (&ann, "POST", "/notes", json(r#"{"title": "Bread"}"#)),
        (&ann, "POST", "/notes", json(r#"{"titel": "Bread"}"#)),
        (&ann, "POST", "/notes", json(r#"{"title": "#)),
        (&ann, "POST", "/notes", json(r#"{"title": "a\u0000b"}"#)),
        (&ann, "POST", "/notes", Send::Nothing),
        (&nobody, "GET", "/notes/1", Send::Nothing),
        (&nobody, "GET", "/notes/99", Send::Nothing),
        (&nobody, "GET", "/notes/milk", Send::Nothing),
        (&nobody, "GET", "/notes?size=2", Send::Nothing),
        (&nobody, "GET", "/notes?size=2&cursor=32", Send::Nothing),
        (&nobody, "GET", "/notes?size=0", Send::Nothing),
        (&nobody, "GET", "/notes?cursor=milk", Send::Nothing),
        (&ann, "POST", "/notes/import", Send::Text("Rice\n\nTea\n")),
        (&ann, "POST", "/notes/import", Send::Text(&too_long)),
        (&nobody, "GET", "/notes/1/file", Send::Nothing),
        (&nobody, "GET", "/notes/99/file", Send::Nothing),
        (&nobody, "POST", "/users/form", Send::Form("name=")),
        (&nobody, "PUT", "/notes/1/picture", picture),
        (&ann, "PUT", "/notes/99/picture", picture),
        (&ann, "PUT", "/notes/1/picture", json("{}")),
        (&ann, "PUT", "/notes/1/picture", picture),
        (&nobody, "GET", "/notes/2/preview", Send::Nothing),
        (&nobody, "GET", "/notes/2/thumbnail", Send::Nothing),
        (&nobody, "DELETE", "/notes/1", Send::Nothing),
        (&nobody, "GET", "/", Send::Nothing),
        (&nobody, "GET", "/milk", Send::Nothing),
        (&nobody, "GET", "/health", Send::Nothing),
        (&nobody, "GET", "/health/ready", Send::Nothing),
    ] {
        let answer = caller.call(copy.address, method, path, send).await;
        answers.push(in_one_line(method, path, answer));
    }
    let preview = nobody.preview(copy.address, 1).await;
    answers.push(in_one_line("GET", "/notes/1/preview", preview));
    copy.stop().await;
    Some(answers)
}

type Headers = Vec<(String, String)>;

/// Leaves out what is another one each time: the id of the request and the time, and with them the
/// length of an error.
fn in_one_line(method: &str, path: &str, answer: Answer) -> (String, Headers) {
    assert!(answer.complete, "{answer:?}");
    let (mut content, mut headers) = (answer.body, answer.headers);
    headers.retain(|(name, _)| name != "x-request-id");
    let error: Option<Value> = serde_json::from_str(&content).ok();
    if let Some(error) = error.as_ref().and_then(|body| body.get("error")) {
        headers.retain(|(name, _)| name != "content-length");
        content = format!("{}: {}", error["code"], error["message"]).replace('"', "");
    }
    let status = answer.status.unwrap_or_default();
    let line = format!("{method} {path} -> {status} {content}");
    (line.trim_end().to_owned(), headers)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_killed_copy_loses_no_job_and_the_others_go_on_answering() {
    join_all(Variant::ALL.map(kill_in_the_middle_of_three_jobs)).await;
}

async fn kill_in_the_middle_of_three_jobs(variant: Variant) {
    let Some(home) = Home::new(variant).await else {
        return;
    };
    // This copy takes requests and runs no jobs, so they wait.
    let mut front = home.start("serve").await;
    let ann = Caller::sign_up(front.address).await;
    let notes = [1, 2, 3];
    for note in notes {
        ann.add_note_with_picture(front.address, note).await;
    }
    let pictures = home.files().join("files/pictures+");
    let mut held = notes.map(|note| HeldPicture::instead_of(pictures.join(note.to_string())));

    let mut first = home.start("").await;
    // All at once: the storage opens one file after the other, and nobody knows which is first.
    join_all(held.iter_mut().map(HeldPicture::is_read)).await;
    let mut second = home.start("").await;
    for note in notes {
        let path = format!("/notes/{note}/preview");
        let preview = ann.get(second.address, &path).await;
        assert_eq!(preview.status, Some(404), "its job has not ended");
    }

    first.kill();
    held.into_iter().for_each(HeldPicture::release);
    ann.add_note_with_picture(second.address, 4).await;
    for note in [1, 2, 3, 4] {
        // It asks many times until the preview is there, and each time the copy has to answer.
        let preview = ann.preview(second.address, note).await;
        let expected = format!("unknown kind, {note} bytes");
        assert_eq!((preview.status, preview.body), (Some(200), expected));
        let shown = ann.get(front.address, &format!("/notes/{note}")).await;
        assert_eq!(shown.status, Some(200));
    }
    home.finishes_every_job().await;
    second.stop().await;
    front.stop().await;
}

/// `config/production.yaml` is complete except for the bucket, which everyone names themselves.
#[tokio::test]
async fn production_is_ready_once_its_bucket_has_a_name() {
    let Some(home) = Home::new(Variant::ALL[0]).await else {
        return;
    };
    let (ready, log) = home.check_in_production(&[]);
    let missing = "missing setting `storage.bucket`: set NOTES_STORAGE_BUCKET";
    assert!(!ready && log.contains(missing), "{log}");

    let (endpoint, bucket) = (aws_endpoint(), unique("starter"));
    if !available("S3", &endpoint).await {
        return;
    }
    let filled_in = [
        ("NOTES_STORAGE_BUCKET", bucket.as_str()),
        // The rest is for the stand-in for S3.
        ("NOTES_STORAGE_PATH_STYLE", "true"),
        ("NOTES_AWS_ENDPOINT", &endpoint),
        ("NOTES_AWS_ACCESS_KEY", "test"),
        ("NOTES_AWS_SECRET_KEY", "test"),
    ];
    let folder = concat!(env!("CARGO_MANIFEST_DIR"), "/examples/starter/config");
    let loader = Loader::new("NOTES").config_dir(folder);
    // The section of the starter's own.
    let loader = loader.section::<jobs::preview::Webhooks>("webhooks");
    let settings = loader.environment("production").vars(filled_in);
    let settings = settings.load_config().unwrap();
    let files = S3::connect(settings.storage.as_ref().unwrap(), &settings).await;
    files.unwrap().ensure_bucket().await.unwrap();
    let (ready, log) = home.check_in_production(&filled_in);
    assert!(ready, "{log}");
}
