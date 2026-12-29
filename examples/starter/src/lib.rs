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
        // The only place that names the web framework.
        .server(Axum)
        .migrations(db::Migrator)
        .caller(handlers::users::who_is_calling)
        .settings::<jobs::preview::Webhooks>("webhooks")
        .routes(routes::all())
        .jobs(jobs::all())
}
