//! Reading and writing notes, and their pictures.

use dayzero::openapi::api;
use dayzero::prelude::*;
use dayzero::sea_orm::DbConn;
use dayzero::server::routes::Download;
use dayzero::storage::StorageError;

use crate::db::service;
use crate::jobs::preview::{LARGEST_PICTURE, PREVIEW};
use crate::schema::notes::{NewNote, NoteId, NoteResponse};

/// All notes, page by page.
///
/// The next page is at `cursor`, with the `next_cursor` of the page before.
#[api]
pub async fn list(
    db: DbConn,
    ValidQuery(params): ValidQuery<CursorParams<i64>>,
) -> Result<Json<Page<NoteResponse>>> {
    let page = service::notes::list(&db, &params).await?;
    Ok(Json(page.map(NoteResponse::from)))
}

/// Write a note.
#[api]
pub async fn create(db: DbConn, ValidJson(new): ValidJson<NewNote>) -> Result<Json<NoteResponse>> {
    let note = service::notes::create(&db, new.title).await?;
    Ok(Json(note.into()))
}

/// One note.
#[api]
pub async fn show(
    db: DbConn,
    ValidPath(NoteId { id }): ValidPath<NoteId>,
) -> Result<Json<NoteResponse>> {
    let note = service::notes::find(&db, id).await?;
    Ok(Json(note.into()))
}

/// Add a picture to a note.
///
/// Its preview comes a moment later.
#[api(
    form(("picture", File)),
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
    queue.send(PREVIEW, id).await
}

/// The small picture of a note.
#[api]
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
