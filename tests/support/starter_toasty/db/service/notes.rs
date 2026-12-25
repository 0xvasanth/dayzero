//! The queries on notes.

use dayzero::prelude::*;
use dayzero::toasty::{self, Db};

use super::super::entities::note::Note;

pub async fn list(db: &mut Db, params: &CursorParams<i64>) -> Result<Page<Note>> {
    let after = params.cursor().copied().unwrap_or_default();
    let notes = Note::filter(Note::fields().id().gt(after))
        .order_by(Note::fields().id().asc())
        .limit(params.fetch_limit() as usize)
        .exec(db)
        .await?;
    Ok(Page::from_cursor(notes, params, |last| last.id))
}

pub async fn create(db: &mut Db, title: String) -> Result<Note> {
    let note = toasty::create!(Note { title });
    Ok(note.exec(db).await?)
}

pub async fn find(db: &mut Db, id: i64) -> Result<Note> {
    let note = Note::filter_by_id(id).first().exec(db).await?;
    note.ok_or(Error::not_found("note"))
}
