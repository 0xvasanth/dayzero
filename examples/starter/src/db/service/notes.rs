//! The queries on notes.

use dayzero::database::transaction;
use dayzero::prelude::*;
use dayzero::sea_orm::{ActiveModelTrait, ConnectionTrait, DbConn, EntityTrait, Set};

use crate::db::entities::note;

/// One page, the oldest note first.
pub async fn list(db: &DbConn, params: &CursorParams<i64>) -> Result<Page<note::Model>> {
    let mut notes = note::Entity::find().cursor_by(note::Column::Id);
    if let Some(after) = params.cursor() {
        notes.after(*after);
    }
    let notes = notes.first(params.fetch_limit()).all(db).await?;
    Ok(Page::from_cursor(notes, params, |last| last.id))
}

pub async fn create(db: &impl ConnectionTrait, title: String) -> Result<note::Model> {
    let note = note::ActiveModel {
        title: Set(title),
        ..Default::default()
    };
    Ok(note.insert(db).await?)
}

/// All of them, or none if one fails.
pub async fn create_all(db: &DbConn, titles: Vec<String>) -> Result<Vec<note::Model>> {
    transaction(db, async |tx| {
        let mut notes = Vec::new();
        for title in titles {
            notes.push(create(tx, title).await?);
        }
        Ok(notes)
    })
    .await
}

/// A note that is not there is an error, which the caller sees as status 404.
pub async fn find(db: &DbConn, id: i64) -> Result<note::Model> {
    let note = note::Entity::find_by_id(id).one(db).await?;
    note.ok_or(Error::not_found("note"))
}
