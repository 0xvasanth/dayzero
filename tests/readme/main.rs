//! The example of the README: it compiles, it answers, and the README shows this very code.
//!
//! The files beside this one are the files of the example, and the first part of this one is
//! its `src/lib.rs`.
#![cfg(all(
    feature = "axum",
    feature = "http",
    feature = "postgres",
    feature = "seaorm"
))]
#![allow(missing_docs, reason = "the README explains the code around it")]

mod db;
mod notes;
mod users;

use dayzero::{Axum, prelude::*};

pub fn app() -> App {
    App::new("notes")
        .server(Axum)
        .migrations(db::Migrator)
        .caller(users::who_is_calling)
        .routes(notes::routes())
        .jobs(notes::jobs())
}

/// What the program and the tests of the example know as the library `notes`.
mod library {
    pub(crate) use crate::app;
}

#[path = "../support/http/mod.rs"]
mod calls;
#[path = "../support/clients/mod.rs"]
mod common;
mod in_test;
#[allow(dead_code, reason = "it would run until it is stopped")]
mod program;
mod weather;

use calls::{Reply, Server};
use dayzero::testing::TestApp;

const README: &str = include_str!("../../README.md");

/// The blocks of the README that are in this language, without their fences.
fn blocks(language: &str) -> Vec<&'static str> {
    let fence = format!("```{language}\n");
    let blocks = README.split(&fence).skip(1);
    blocks
        .map(|rest| rest.split("```").next().unwrap())
        .collect()
}

/// The code without line breaks and indents, which are the one thing that may differ.
fn words(code: &str) -> String {
    code.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[test]
fn the_readme_shows_this_code() {
    let files = [
        ("// src/lib.rs", include_str!("main.rs")),
        ("// src/main.rs", include_str!("program.rs")),
        ("// src/notes.rs", include_str!("notes.rs")),
        ("// src/weather.rs", include_str!("weather.rs")),
        ("// tests/notes.rs", include_str!("in_test.rs")),
    ];
    for (name, content) in files {
        let mut shown = blocks("rust")
            .into_iter()
            .filter_map(|block| block.strip_prefix(name));
        let shown = shown
            .next()
            .unwrap_or_else(|| panic!("the README has no `{name}`"));
        let content = words(content);
        // Here one test calls the example's test, after it has found the settings.
        for part in shown.replace("#[tokio::test]\n", "").split("\n\n") {
            assert!(content.contains(&words(part)), "not in `{name}`:\n{part}");
        }
    }
    assert_eq!(
        blocks("yaml").first(),
        Some(&include_str!("config/base.yaml"))
    );
}

/// The image makes a database with the name of its user.
#[test]
fn the_readme_starts_the_database_that_its_settings_name() {
    let settings = blocks("yaml")[0];
    let url = settings.lines().find_map(|line| line.split_once("url: "));
    let (_, address) = url.unwrap().1.split_once("://").unwrap();
    let database = address.rsplit('/').next().unwrap();
    assert_eq!(address, format!("{database}@localhost/{database}"));
    let user = format!("-e POSTGRES_USER={database} ");
    let starts_it = |block: &&str| block.contains("docker run") && block.contains(&user);
    assert!(blocks("sh").iter().any(starts_it), "nothing has `{user}`");
}

/// Where an app finds `config/base.yaml`, and `config/test.yaml` for the database.
fn enter_the_folder_of_the_example() {
    let folder = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/readme");
    std::env::set_current_dir(folder).unwrap();
}

#[tokio::test]
async fn the_example_answers() {
    if !common::available("Postgres", &common::postgres_url()).await {
        return;
    }
    enter_the_folder_of_the_example();
    in_test::a_note_and_its_picture().await.unwrap();
}

#[tokio::test]
async fn a_client_of_the_apps_own_calls_its_service() {
    enter_the_folder_of_the_example();
    let service = Server::start(|request, _| {
        assert_eq!(request.header("authorization"), Some("Bearer a-key"));
        Reply::status(200).body(format!("rain, {}", request.target))
    })
    .await;
    let app = weather::add_to(App::new("weather").server(Axum));
    let app = TestApp::new(app)
        .replace(Storage::temporary())
        .set("weather.url", format!("{}/today", service.url))
        .set("weather.api_key", "a-key");
    let app = app.start().await.unwrap();
    let answer = app.get("/weather/Oslo").await.expect_status(200);
    assert_eq!(answer.text(), "rain, /today?city=Oslo");
}
