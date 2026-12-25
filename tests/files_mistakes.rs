//! What a mistake in a CSV or JSON file becomes with `?`: a 422 for whoever sent the file, or a 400
//! if it is no JSON, and a 500 for what the app does wrong itself.
#![cfg(all(feature = "csv", feature = "json"))]

#[path = "support/data/mod.rs"]
mod support;

use std::collections::HashMap;
use std::io;

use dayzero::{Access, App, Error, Routes, Upload, server::adapters::Plain, testing::TestApp};
use futures::{StreamExt, TryStreamExt};
use serde::Deserialize;
use support::Pieces;
use tokio_util::io::StreamReader;

mod csv {
    use dayzero::csv::Csv;

    use super::*;

    #[derive(Debug, Deserialize)]
    #[expect(dead_code, reason = "only its shape counts")]
    struct Row {
        id: u64,
        name: String,
        score: Option<f64>,
    }

    #[tokio::test]
    async fn a_wrong_file_is_a_mistake_of_whoever_sent_it() {
        async fn import(mut form: Upload) -> dayzero::Result<String> {
            let file = form.file("rows").await?.limit(40);
            let content = StreamReader::new(file.map_err(io::Error::other));
            let rows = Csv::default().read::<Row>(content);
            let rows: Vec<Row> = rows.try_collect().await?;
            Ok(rows.len().to_string())
        }
        let routes = Routes::new("/import").post("/", import, Access::Public);
        let app = App::new("notes").server(Plain).routes(routes);
        let app = TestApp::new(app).start().await.unwrap();
        let too_long = format!("id,name,score\n1,{},\n", "x".repeat(40));
        for (file, status, said) in [
            ("id,name,score\n1,a,2\n2,b,\n", 200, "2"),
            (
                "id,name,score\n1,a,hunter2\n",
                422,
                "csv record 1, column `score`: ",
            ),
            (
                "id,name,score\n1,hunter2\n",
                422,
                "expected 3 cells, found 2",
            ),
            (&too_long, 413, "The file `rows` is larger than 40 bytes"),
        ] {
            let answer = app
                .post("/import")
                .file("rows", "a.csv", "text/csv", file.to_owned());
            let answer = answer.await.expect_status(status);
            let text = answer.text();
            assert!(text.contains(said) && !text.contains("hunter2"), "{text}");
        }
    }

    #[tokio::test]
    async fn what_the_app_does_wrong_itself_is_told_only_to_its_log() {
        let mut writer = Csv::default().writer(Vec::new()).unwrap();
        let without_order = HashMap::from([("id", 1)]);
        let not_writable = writer.write(&without_order).await.unwrap_err();
        let failed = writer.finish().await.unwrap_err();
        let missing = Csv::default().read_file::<Row>("no/such.csv").await.err();
        let mut broken = Csv::default().read::<Row>(Pieces::failing("id,name,score\n"));
        for (error, cause) in [
            (not_writable, "cannot be written"),
            (failed, "an earlier csv write failed"),
            (missing.unwrap(), "cannot open no/such.csv"),
            (broken.next().await.unwrap().unwrap_err(), "at record 1"),
        ] {
            let error = Error::from(error);
            assert_eq!(
                (error.status, &*error.message),
                (500, "Something went wrong")
            );
            let logged = error.debug_context.as_deref().unwrap_or_default();
            assert!(logged.contains(cause), "{logged}");
        }
    }
}

mod json {
    use dayzero::json::{Json, JsonError};
    use futures::Stream;

    use super::*;

    #[derive(Debug, Deserialize)]
    #[expect(dead_code, reason = "only its shape counts")]
    struct Item {
        id: u64,
        name: String,
        #[serde(default)]
        kind: Kind,
    }

    #[derive(Debug, Default, Deserialize)]
    enum Kind {
        #[default]
        Note,
    }

    #[tokio::test]
    async fn a_wrong_file_is_a_mistake_of_whoever_sent_it() {
        async fn import(mut form: Upload) -> dayzero::Result<String> {
            let file = form.file("items").await?.limit(40);
            let content = StreamReader::new(file.map_err(io::Error::other));
            let items = Json::default().array_in::<Item>(content, "items");
            let items: Vec<Item> = items.try_collect().await?;
            Ok(items.len().to_string())
        }
        let routes = Routes::new("/import").post("/", import, Access::Public);
        let app = App::new("notes").server(Plain).routes(routes);
        let app = TestApp::new(app).start().await.unwrap();
        let too_long = format!(
            r#"{{"items": [{{"id": 1, "name": "{}"}}]}}"#,
            "x".repeat(40)
        );
        for (file, status, said) in [
            (r#"{"items": [{"id": 1, "name": "a"}]}"#, 200, "1"),
            (r#"{"items": [{"id": "hunter2"}]}"#, 422, "json item 1: "),
            (r#"{"items": [hunter2]}"#, 400, "invalid json near byte 11"),
            (r#"{"items": [{"id": 1"#, 400, "cut short after 19 bytes"),
            (
                r#"{"items": []} hunter2"#,
                400,
                "unexpected data after the end",
            ),
            (r#"{"items": hunter2}"#, 400, "invalid json near byte 10"),
            ("id,name\n1,hunter2", 400, "invalid json near byte 0"),
            (r#"{"items": "hunter2"}"#, 422, "expected an array in field"),
            (r#"{"item": []}"#, 422, "the json has no field `items`"),
            (
                r#"{"items": [], "items": []}"#,
                422,
                "the field `items` twice",
            ),
            (&too_long, 413, "The file `items` is larger than 40 bytes"),
        ] {
            let file = file.to_owned();
            let answer = app
                .post("/import")
                .file("items", "a.json", "application/json", file);
            let answer = answer.await.expect_status(status);
            let text = answer.text();
            assert!(text.contains(said) && !text.contains("hunter2"), "{text}");
        }
    }

    /// One bad item does not end the stream, so each says for itself whether it is JSON.
    #[tokio::test]
    async fn an_item_that_is_no_json_is_a_400_and_one_that_does_not_fit_is_a_422() {
        async fn statuses(items: impl Stream<Item = Result<Item, JsonError>>) -> Vec<u16> {
            let status =
                |item: Result<Item, _>| item.map_or_else(|e| Error::from(e).status, |_| 200);
            items.map(status).collect().await
        }
        let lines = [
            r#"{"id": 1, "name": "a"}"#,
            "hunter2",
            r#"{"id": "hunter2"}"#,
            r#"{"id": 1, "name": "a", "kind": null}"#,
            // The type is wrong before the text ends too early.
            r#"{"id": "hunter2", "name": "#,
            r#"{"id": 1, "name": "a"} {}"#,
            r#"{"id": 1"#,
        ];
        let lines = lines.join("\n");
        let lines = Json::default().lines(lines.as_bytes());
        assert_eq!(statuses(lines).await, [200, 400, 422, 422, 400, 400, 400]);

        let array = b"[{\"id\": 1, \"name\": \"\xff\"}, {\"id\": 1, \"name\": \"a\", \"kind\": 5}, {\"id\": 1}]";
        let items = Json::default().array(&array[..]);
        assert_eq!(statuses(items).await, [400, 422, 422]);
    }

    #[tokio::test]
    async fn what_the_app_does_wrong_itself_is_told_only_to_its_log() {
        let mut writer = Json::default().lines_writer(Vec::new());
        let keys_that_are_no_text = HashMap::from([((1, 2), 3)]);
        let not_writable = writer.write(&keys_that_are_no_text).await.unwrap_err();
        let failed = writer.finish().await.unwrap_err();
        let missing = Json::default()
            .write_lines_file("no/such/file.ndjson")
            .await;
        let mut broken = Json::default().array::<Item>(Pieces::failing("[{"));
        for (error, cause) in [
            (not_writable, "cannot be written"),
            (failed, "an earlier json write failed"),
            (missing.err().unwrap(), "cannot open no/such/file.ndjson"),
            (broken.next().await.unwrap().unwrap_err(), "at item 1"),
        ] {
            let error = Error::from(error);
            assert_eq!(
                (error.status, &*error.message),
                (500, "Something went wrong")
            );
            let logged = error.debug_context.as_deref().unwrap_or_default();
            assert!(logged.contains(cause), "{logged}");
        }
    }
}
