//! `src/notes.rs` of the example in the README.

use crate::db::note;
use dayzero::prelude::*;
use dayzero::sea_orm::{ActiveModelTrait, DbConn, EntityTrait, Set};
use serde::{Deserialize, Serialize};

const PREVIEW: JobName<i64> = JobName::new("make-preview");
const MAX_BYTES: usize = 5 * 1024 * 1024;

#[derive(Deserialize)]
struct NewNote {
    title: String,
}

#[derive(Serialize)]
struct NoteResponse {
    id: i64,
    title: String,
}

impl From<note::Model> for NoteResponse {
    fn from(note: note::Model) -> Self {
        Self {
            id: note.id,
            title: note.title,
        }
    }
}

pub fn routes() -> Routes {
    Routes::new("/notes")
        .post("/", create, Access::needs("notes:write"))
        .get("/{id}", show, Access::Public)
        .put("/{id}/picture", add_picture, Access::needs("notes:write"))
}

pub fn jobs() -> Jobs {
    Jobs::new().on(PREVIEW, preview)
}

async fn create(db: DbConn, Json(new): Json<NewNote>) -> Result<Json<NoteResponse>> {
    let note = note::ActiveModel {
        title: Set(new.title),
        ..Default::default()
    };
    Ok(Json(note.insert(&db).await?.into()))
}

async fn show(db: DbConn, Path(id): Path<i64>) -> Result<Json<NoteResponse>> {
    let note = note::Entity::find_by_id(id).one(&db).await?;
    Ok(Json(note.ok_or(Error::not_found("note"))?.into()))
}

async fn add_picture(
    files: Storage,
    queue: Queue,
    Path(id): Path<i64>,
    mut form: Upload,
) -> Result<()> {
    let picture = form.file("picture").await?.limit(MAX_BYTES);
    files.put(&format!("pictures/{id}"), picture).await?;
    queue.send(PREVIEW, id).await
}

async fn preview(files: Storage, Job(id): Job<i64>) -> Result<()> {
    let picture = files.get(&format!("pictures/{id}"), MAX_BYTES).await?;
    // Making it smaller is up to you.
    files.put(&format!("previews/{id}"), picture).await?;
    Ok(())
}
