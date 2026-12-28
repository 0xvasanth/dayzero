//! Reading and writing notes, as in the starter.

use dayzero::openapi::{apply, doc_comments};
use dayzero::prelude::*;
use dayzero::toasty::Db;

use super::super::db::service;
use crate::jobs::preview::{LARGEST_PICTURE, PREVIEW};
use crate::schema::notes::{NewNote, NoteId, NoteResponse};

pub use crate::handlers::notes::show_preview;

/// All notes, page by page.
///
/// The next page is at `cursor`, with the `next_cursor` of the page before.
#[apply(doc_comments)]
pub async fn list(
    mut db: Db,
    ValidQuery(params): ValidQuery<CursorParams<i64>>,
) -> Result<Json<Page<NoteResponse>>> {
    let page = service::notes::list(&mut db, &params).await?;
    Ok(Json(page.map(NoteResponse::from)))
}

/// Write a note.
#[apply(doc_comments)]
pub async fn create(mut db: Db, ValidJson(new): ValidJson<NewNote>) -> Result<Json<NoteResponse>> {
    let note = service::notes::create(&mut db, new.title).await?;
    Ok(Json(note.into()))
}

/// One note.
#[apply(doc_comments)]
pub async fn show(
    mut db: Db,
    ValidPath(NoteId { id }): ValidPath<NoteId>,
) -> Result<Json<NoteResponse>> {
    let note = service::notes::find(&mut db, id).await?;
    Ok(Json(note.into()))
}

/// Add a picture to a note.
///
/// Its preview comes a moment later.
#[apply(doc_comments)]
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
    queue.send(PREVIEW, id).await
}
