//! Every address of the app, and who may call it.

use dayzero::prelude::*;

use super::handlers::{notes, users};

/// Everyone who signed up: `users::who_is_calling` gives them this permission.
const WRITER: Access = Access::needs("notes:write");

pub fn all() -> Routes {
    Routes::new("/")
        .get("/notes", notes::list, Access::Public)
        .post("/notes", notes::create, WRITER)
        .get("/notes/{id}", notes::show, Access::Public)
        .put("/notes/{id}/picture", notes::add_picture, WRITER)
        .get("/notes/{id}/preview", notes::show_preview, Access::Public)
        .post("/users", users::sign_up, Access::Public)
}
