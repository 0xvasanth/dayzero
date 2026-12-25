//! The starter's own answers, made from the rows of Toasty.

use super::db::entities::{note::Note, user::User};
use crate::schema::{notes::NoteResponse, users::SignedUp};

impl From<Note> for NoteResponse {
    fn from(note: Note) -> Self {
        Self {
            id: note.id,
            title: note.title,
        }
    }
}

impl From<User> for SignedUp {
    fn from(user: User) -> Self {
        Self {
            id: user.id,
            token: user.token,
        }
    }
}
