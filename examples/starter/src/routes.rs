//! Every address of the app, and who may call it.

use dayzero::openapi::{OpenApi, SignIn, doc};
use dayzero::prelude::*;
use dayzero::server::middleware::{IdempotencyConfig, Per, idempotency};
use serde_json::json;

use super::handlers::{notes, users, welcome};
use crate::schema::notes::PreviewReady;

/// Everyone who signed up: `users::who_is_calling` gives them this permission.
const WRITER: Access = Access::needs("notes:write");

/// `doc!` puts the answer of a handler, the comment above it and its `#[api(…)]` into the
/// description of the API at `/openapi.json`.
pub fn all() -> Routes {
    let notes = Routes::new("/notes")
        .get("/", doc!(notes::list), Access::Public)
        .post("/", doc!(notes::create), WRITER)
        .post("/import", doc!(notes::import), WRITER)
        .get("/{id}", doc!(notes::show), Access::Public)
        .get("/{id}/file", doc!(notes::save), Access::Public)
        .put("/{id}/picture", doc!(notes::add_picture), WRITER)
        .get("/{id}/preview", doc!(notes::show_preview), Access::Public)
        .get(
            "/{id}/thumbnail",
            doc!(notes::show_thumbnail),
            Access::Public,
        )
        .tag("notes")
        // Reads the header `idempotency-key`.
        .layer(idempotency(IdempotencyConfig::default(), Per::caller()));
    let users = Routes::new("/users")
        .post("/", doc!(users::sign_up), Access::Public)
        .post("/form", doc!(users::sign_up_with_form), Access::Public)
        .tag("users");
    // For people who open the address in a browser, and not part of the API.
    let welcome = Routes::new("/")
        .get("/", welcome, Access::Public)
        .undocumented();
    let about = about();
    Routes::new("/")
        .nest(welcome)
        .nest(notes)
        .nest(users)
        .serve_openapi("/openapi.json", &about, Access::Public)
        .serve_openapi("/openapi.yaml", &about, Access::Public)
}

/// What the description says about the API as a whole.
fn about() -> OpenApi {
    let token = "The `token` from signing up";
    OpenApi::new("Notes", env!("CARGO_PKG_VERSION"))
        .description("Write notes, and add a picture to them.")
        .terms("https://example.com/terms")
        .contact("Support", "help@example.com")
        .license("MIT", "https://opensource.org/license/mit")
        .docs("https://docs.rs/dayzero", "The library behind this app")
        // Wherever the app runs. Name the address of your servers here.
        .server("/", "This server")
        .tag("notes", "Notes and their pictures")
        .tag("files", "Notes as text files")
        .tag("users", "Signing up")
        .sign_in("token", SignIn::bearer().description(token))
        .webhook::<PreviewReady>("preview-ready", "The preview of a picture is ready")
        .edit(|file| file["info"]["summary"] = json!("The starter app of dayzero"))
}

#[cfg(test)]
mod tests {
    /// Fails for a new route that somebody forgot to describe.
    #[test]
    fn every_route_is_described() {
        assert_eq!(super::all().undescribed(), [""; 0]);
    }
}
