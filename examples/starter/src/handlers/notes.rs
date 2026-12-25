//! Reading and writing notes, and their pictures.

use dayzero::prelude::*;
use dayzero::sea_orm::DbConn;
use dayzero::server::routes::Download;
use dayzero::storage::StorageError;

use crate::db::service;
use crate::jobs::preview::{LARGEST_PICTURE, PREVIEW};
use crate::schema::notes::{NewNote, NoteResponse};

/// `GET /notes?size=10`, and then `?size=10&cursor=…` with the `next_cursor` of the page before.
pub async fn list(
    db: DbConn,
    Query(params): Query<CursorParams<i64>>,
) -> Result<Json<Page<NoteResponse>>> {
    let page = service::notes::list(&db, &params).await?;
    Ok(Json(page.map(NoteResponse::from)))
}

pub async fn create(db: DbConn, Json(new): Json<NewNote>) -> Result<Json<NoteResponse>> {
    let note = service::notes::create(&db, new.title).await?;
    Ok(Json(note.into()))
}

pub async fn show(db: DbConn, Path(id): Path<i64>) -> Result<Json<NoteResponse>> {
    let note = service::notes::find(&db, id).await?;
    Ok(Json(note.into()))
}

/// Takes a web form with a file. The preview comes a moment later, from the job.
pub async fn add_picture(
    db: DbConn,
    files: Storage,
    queue: Queue,
    Path(id): Path<i64>,
    mut form: Upload,
) -> Result<()> {
    service::notes::find(&db, id).await?;
    let picture = form.file("picture").await?.limit(LARGEST_PICTURE);
    files.put(&format!("pictures/{id}"), picture).await?;
    queue.send(PREVIEW, id).await
}

pub async fn show_preview(files: Storage, Path(id): Path<i64>) -> Result<Download> {
    let preview = match files.read(&format!("previews/{id}")).await {
        // A missing file is a fault of the app, status 500, unless you say otherwise.
        Err(StorageError::NotFound(_)) => return Err(Error::not_found("preview")),
        read => read?,
    };
    Ok(Download::new(preview.content_type().to_owned(), preview))
}
