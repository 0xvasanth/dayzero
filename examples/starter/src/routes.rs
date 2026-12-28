//! Every address of the app, and who may call it.

use dayzero::openapi::{OpenApi, doc};
use dayzero::prelude::*;

use super::handlers::{notes, users};

/// Everyone who signed up: `users::who_is_calling` gives them this permission.
const WRITER: Access = Access::needs("notes:write");

/// `doc!` puts the answer of a handler, and the comment above it, into the description of the API at
/// `/openapi.json`.
pub fn all() -> Routes {
    let notes = Routes::new("/notes")
        .get("/", doc!(notes::list), Access::Public)
        .post("/", doc!(notes::create), WRITER)
        .get("/{id}", doc!(notes::show), Access::Public)
        .put(
            "/{id}/picture",
            doc!(notes::add_picture).file("picture"),
            WRITER,
        )
        .get("/{id}/preview", doc!(notes::show_preview), Access::Public)
        .tag("notes");
    let users = Routes::new("/users")
        .post("/", doc!(users::sign_up), Access::Public)
        .tag("users");
    let about = OpenApi::new("Notes", env!("CARGO_PKG_VERSION"))
        .tag("notes", "Notes and their pictures")
        .tag("users", "Signing up");
    Routes::new("/")
        .nest(notes)
        .nest(users)
        .serve_openapi("/openapi.json", &about, Access::Public)
}

#[cfg(test)]
mod tests {
    /// Fails for a new route that somebody forgot to describe.
    #[test]
    fn every_route_is_described() {
        assert_eq!(super::all().undescribed(), [""; 0]);
    }
}
