//! Notes, as a caller sends and sees them.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use validator::Validate;

use crate::db::entities::note;

#[derive(Deserialize, JsonSchema, Validate)]
pub struct NewNote {
    #[validate(length(min = 1, max = 100))]
    pub title: String,
}

/// The note that an address names.
#[derive(Deserialize, JsonSchema, Validate)]
pub struct NoteId {
    #[validate(range(min = 1))]
    pub id: i64,
}

#[derive(Serialize, JsonSchema)]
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
