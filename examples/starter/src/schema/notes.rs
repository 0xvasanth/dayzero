//! Notes, as a caller sends and sees them.

use serde::{Deserialize, Serialize};

use crate::db::entities::note;

#[derive(Deserialize)]
pub struct NewNote {
    pub title: String,
}

#[derive(Serialize)]
pub struct NoteResponse {
    pub id: i64,
    pub title: String,
}

impl From<note::Model> for NoteResponse {
    fn from(note: note::Model) -> Self {
        Self {
            id: note.id,
            title: note.title,
        }
    }
}
