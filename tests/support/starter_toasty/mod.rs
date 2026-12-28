//! The starter app on Toasty, in the same folders. Only what names the ORM is here: the addresses,
//! the jobs, the requests and answers, and the settings are the starter's own.

mod db;
mod handlers;
/// It takes the handlers from the module beside it, and here those are the ones on Toasty.
#[path = "../../../examples/starter/src/routes.rs"]
mod routes;
mod schema;

use dayzero::{Axum, prelude::*, toasty};

use crate::jobs;
use db::entities::{note::Note, user::User};

pub fn app() -> App {
    App::new("notes")
        .server(Axum)
        .migrations(db::migrations())
        .models(toasty::models!(Note, User))
        .caller(handlers::users::who_is_calling)
        .settings::<jobs::preview::Webhooks>("webhooks")
        .routes(routes::all())
        .jobs(jobs::all())
}
