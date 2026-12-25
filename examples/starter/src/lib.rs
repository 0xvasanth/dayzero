//! An app that keeps notes, and makes a preview of each picture in the background.

mod db;
mod handlers;
mod jobs;
mod routes;
mod schema;

use dayzero::{Axum, prelude::*};

/// The whole app. `main` runs it, and the tests start it without a port.
pub fn app() -> App {
    App::new("notes")
        .server(Axum)
        .migrations(db::Migrator)
        .caller(handlers::users::who_is_calling)
        .routes(routes::all())
        .jobs(jobs::all())
}
