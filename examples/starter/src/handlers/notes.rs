//! Reading and writing notes, and their pictures.

use dayzero::openapi::api;
use dayzero::prelude::*;
use dayzero::sea_orm::DbConn;
use dayzero::server::routes::{Created, Download};
use dayzero::storage::StorageError;
use serde_json::json;

use crate::db::service;
use crate::jobs::preview::{LARGEST_PICTURE, NewPicture, PREVIEW};
use crate::schema::notes::{NewNote, NoteId, NoteResponse, titles_in};

/// All notes, page by page.
///
/// The next page is at `cursor`, with the `next_cursor` of the page before.
#[api(operation_id = "listNotes")]
pub async fn list(
    db: DbConn,
    ValidQuery(params): ValidQuery<CursorParams<i64>>,
) -> Result<Json<Page<NoteResponse>>> {
    let page = service::notes::list(&db, &params).await?;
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
    db: DbConn,
    ValidJson(new): ValidJson<NewNote>,
) -> Result<Created<Json<NoteResponse>>> {
    let note = service::notes::create(&db, new.title).await?;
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
pub async fn import(db: DbConn, text: String) -> Result<Created<Json<Vec<NoteResponse>>>> {
    let titles = titles_in(&text)?;
    let notes = service::notes::create_all(&db, titles).await?;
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
    db: DbConn,
    ValidPath(NoteId { id }): ValidPath<NoteId>,
) -> Result<Json<NoteResponse>> {
    let note = service::notes::find(&db, id).await?;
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
    db: DbConn,
    ValidPath(NoteId { id }): ValidPath<NoteId>,
) -> Result<([(&'static str, String); 1], String)> {
    let note = service::notes::find(&db, id).await?;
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
    db: DbConn,
    files: Storage,
    queue: Queue,
    ValidPath(NoteId { id }): ValidPath<NoteId>,
    mut form: Upload,
) -> Result<()> {
    service::notes::find(&db, id).await?;
    let picture = form.file("picture").await?.limit(LARGEST_PICTURE);
    files.put(&format!("pictures/{id}"), picture).await?;
    // After the picture: a caption that came before it is kept until here.
    let caption = form.optional_text("caption").await?;
    queue.send(PREVIEW, NewPicture { note: id, caption }).await
}

/// The small picture of a note.
#[api(
    operation_id = "showPreview",
    responses((status = 404, description = "There is no picture, or its preview is not ready")),
)]
pub async fn show_preview(
    files: Storage,
    ValidPath(NoteId { id }): ValidPath<NoteId>,
) -> Result<Download> {
    let preview = match files.read(&format!("previews/{id}")).await {
        // A missing file is a fault of the app, status 500, unless you say otherwise.
        Err(StorageError::NotFound(_)) => return Err(Error::not_found("preview")),
        read => read?,
    };
    Ok(Download::new(preview.content_type().to_owned(), preview))
}

/// The old address of the preview.
///
/// Use `/notes/{id}/preview`.
#[api(operation_id = "showThumbnail", deprecated)]
pub async fn show_thumbnail(files: Storage, id: ValidPath<NoteId>) -> Result<Download> {
    show_preview(files, id).await
}
