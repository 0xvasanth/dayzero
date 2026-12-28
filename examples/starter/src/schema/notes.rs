//! Notes, as a caller sends and sees them.

use dayzero::prelude::*;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use validator::Validate;

use crate::db::entities::note;

#[derive(Deserialize, JsonSchema, Validate)]
pub struct NewNote {
    /// Shown in lists.
    #[validate(length(min = 1, max = 100))]
    pub title: String,
}

/// The most notes that one request can bring.
const MOST_NOTES: usize = 100;

/// The title on each line of a text. Each one follows the rules of a [`NewNote`].
pub fn titles_in(text: &str) -> Result<Vec<String>> {
    let lines = text.lines().map(str::trim).filter(|line| !line.is_empty());
    let mut titles = Vec::new();
    for title in lines.map(str::to_owned) {
        let new = NewNote { title };
        new.validate()?;
        titles.push(new.title);
    }
    if titles.len() > MOST_NOTES {
        let text = format!("There are more than {MOST_NOTES} titles");
        return Err(Error::validation(text, Vec::new()));
    }
    Ok(titles)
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

/// What the app sends to the address in `webhooks.preview_ready` of the settings.
#[derive(Serialize, JsonSchema)]
pub struct PreviewReady {
    /// The id of the note.
    pub note: i64,
}

impl From<note::Model> for NoteResponse {
    fn from(note: note::Model) -> Self {
        Self {
            id: note.id,
            title: note.title,
        }
    }
}
