//! Reading and writing notes, as in the starter.

use dayzero::openapi::api;
use dayzero::prelude::*;
use dayzero::server::routes::Created;
use dayzero::toasty::Db;
use serde_json::json;

use super::super::db::service;
use crate::jobs::preview::{LARGEST_PICTURE, NewPicture, PREVIEW};
use crate::schema::notes::{NewNote, NoteId, NoteResponse, titles_in};

pub use crate::handlers::notes::{show_preview, show_thumbnail};

/// All notes, page by page.
///
/// The next page is at `cursor`, with the `next_cursor` of the page before.
#[api(operation_id = "listNotes")]
pub async fn list(
    mut db: Db,
    ValidQuery(params): ValidQuery<CursorParams<i64>>,
) -> Result<Json<Page<NoteResponse>>> {
    let page = service::notes::list(&mut db, &params).await?;
    Ok(Json(page.map(NoteResponse::from)))
}

/// Write a note.
#[api(
    operation_id = "writeNote",
    examples(
        "errand" = json!({ "title": "Buy milk" }),
        "reminder" = json!({ "title": "Call Ann on Friday" }),
    ),
    responses(
        (status = 201, description = "The new note", example = json!({ "id": 1, "title": "Buy milk" })),
        (status = 409, description = "The first request with this `idempotency-key` is not done yet"),
    ),
    params((
        "idempotency-key",
        Header,
        description = "Makes it safe to send this again: the same key gets the same answer",
        example = json!("7f3c9a52"),
    )),
)]
pub async fn create(
    mut db: Db,
    ValidJson(new): ValidJson<NewNote>,
) -> Result<Created<Json<NoteResponse>>> {
    let note = service::notes::create(&mut db, new.title).await?;
    Ok(Created(Json(note.into())))
}

/// Write many notes at once.
///
/// Either all of them are saved, or none.
#[api(
    operation_id = "importNotes",
    tags = ["notes", "files"],
    request_body(content_type = "text/plain"),
    example = json!("Buy milk\nCall Ann\n"),
    responses((status = 422, description = "A line is too long, or there are too many")),
    params(("idempotency-key", Header, description = "Makes it safe to send this again")),
    edit = |operation| {
        operation["requestBody"]["description"] = json!("One title on each line, 100 at most");
    },
)]
pub async fn import(mut db: Db, text: String) -> Result<Created<Json<Vec<NoteResponse>>>> {
    let titles = titles_in(&text)?;
    let notes = service::notes::create_all(&mut db, titles).await?;
    Ok(Created(Json(
        notes.into_iter().map(NoteResponse::from).collect(),
    )))
}

/// One note.
#[api(
    operation_id = "showNote",
    responses((status = 404, description = "There is no such note")),
)]
pub async fn show(
    mut db: Db,
    ValidPath(NoteId { id }): ValidPath<NoteId>,
) -> Result<Json<NoteResponse>> {
    let note = service::notes::find(&mut db, id).await?;
    Ok(Json(note.into()))
}

/// A note as a text file.
#[api(
    operation_id = "saveNote",
    tags = ["notes", "files"],
    responses(
        (
            status = 200,
            description = "The title of the note",
            headers(("content-disposition", description = "The name of the file")),
            example = json!("Buy milk"),
        ),
        (status = 404, description = "There is no such note"),
    ),
)]
pub async fn save(
    mut db: Db,
    ValidPath(NoteId { id }): ValidPath<NoteId>,
) -> Result<([(&'static str, String); 1], String)> {
    let note = service::notes::find(&mut db, id).await?;
    let name = format!("attachment; filename=\"note-{id}.txt\"");
    Ok(([("content-disposition", name)], note.title))
}

/// Add a picture to a note.
///
/// Its preview comes a moment later.
#[api(
    operation_id = "addPicture",
    form(("picture", File), ("caption", Text, optional)),
    responses((status = 404, description = "There is no such note")),
)]
pub async fn add_picture(
    mut db: Db,
    files: Storage,
    queue: Queue,
    ValidPath(NoteId { id }): ValidPath<NoteId>,
    mut form: Upload,
) -> Result<()> {
    service::notes::find(&mut db, id).await?;
    let picture = form.file("picture").await?.limit(LARGEST_PICTURE);
    files.put(&format!("pictures/{id}"), picture).await?;
    // After the picture: a caption that came before it is kept until here.
    let caption = form.optional_text("caption").await?;
    queue.send(PREVIEW, NewPicture { note: id, caption }).await
}
