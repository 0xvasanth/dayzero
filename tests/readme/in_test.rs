//! `tests/notes.rs` of the example in the README.

use crate::library as notes;

use dayzero::{prelude::*, testing::TestApp};
use serde_json::{Value, json};

pub async fn a_note_and_its_picture() -> Result<()> {
    let app = TestApp::new(notes::app())
        .replace(Storage::temporary())
        .start()
        .await?;

    let new = json!({ "title": "Buy milk" });
    app.post("/notes").json(&new).await.expect_status(401);
    let note: Value = app
        .post("/notes")
        .bearer("ann")
        .json(&new)
        .await
        .expect_status(200)
        .json();
    let path = format!("/notes/{}", note["id"]);
    let shown: Value = app.get(&path).await.expect_status(200).json();
    assert_eq!(shown["title"], "Buy milk");

    let picture = app.put(&format!("{path}/picture")).bearer("ann");
    picture
        .file("picture", "milk.png", "image/png", "white")
        .await
        .expect_status(200);
    assert_eq!(app.finish_jobs().await?, 1);
    let files: Storage = app.clients().get()?;
    let preview = files.get(&format!("previews/{}", note["id"]), 100).await?;
    assert_eq!(preview, "white");
    Ok(())
}
