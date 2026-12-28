//! dayzero runs the backend of an app: you write routes, jobs and database models, and it brings
//! the rest.
//!
//! Settings, logs, errors, health checks and a clean stop are always there. A web framework, an
//! ORM or a client for a service is a feature, and none is on by default. A feature only makes
//! something available: the settings turn it on, and a route or a job asks for it by naming it as
//! an argument.
//!
#![cfg_attr(feature = "axum", doc = "```no_run")]
#![cfg_attr(not(feature = "axum"), doc = "```ignore")]
//! use dayzero::{Axum, prelude::*};
//!
//! async fn save(files: Storage, Path(name): Path<String>, text: String) -> Result<()> {
//!     files.put(&name, text).await?;
//!     Ok(())
//! }
//!
//! fn app() -> App {
//!     let routes = Routes::new("/files").put("/{name}", save, Access::needs("files:write"));
//!     App::new("notes").server(Axum).caller(who_is_calling).routes(routes)
//! }
//!
//! /// What a token means is up to the app.
//! async fn who_is_calling(token: Token) -> Result<Option<Caller>> {
//!     let is_ann = token.0.as_deref() == Some("a long random text");
//!     Ok(is_ann.then(|| Caller::new("ann").permissions(["files:write"])))
//! }
//!
//! fn main() -> dayzero::Result<()> {
//!     app().run()
//! }
//! ```
//!
//! # What to read first
//!
//! 1. [`App`]: what an app consists of, and [`App::run`] with its commands.
//! 2. [`Routes`] and [`Access`]: addresses, and who may call them. [`server::routes`] has
//!    everything that a handler can ask for and return.
//! 3. [`config`]: the settings, from files and environment variables.
//! 4. [`Error`] and the module [`error`]: what a caller is told when something fails.
//! 5. [`testing::TestApp`]: the whole app inside a test.
//!
//! Then, as the app needs them: [`jobs`] and [`queue`] for work in the background, [`storage`]
//! for files, [`email`], [`database`] for transactions and migrations, [`server::middleware`] for
//! limits and layers of your own, [`runtime`] for tasks that run beside the requests, and
//! [`types`] for ids, times and pages.
//!
//! [`prelude`] has the names that most files of an app use. This page has them too, with the rest
//! of what an app names itself. Everything else is in the module of its topic.
//!
//! # Features
//!
//! | Feature | What it adds |
//! | --- | --- |
//! | `axum`, `actix` | `Axum` and `Actix`, for [`App::server`] |
//! | `seaorm`, `toasty` | The ORM as `sea_orm` or `toasty`. Each needs `postgres` |
//! | `postgres` | Postgres for these ORMs |
//! | `redis` | The module `cache`, and a provider for [`queue`]. Rate limits are then shared by all copies of the app |
//! | `sqs` | A provider for [`queue`] |
//! | `kafka` | The module `kafka` |
//! | `kafka-tls` | The same with TLS and passwords. Needs OpenSSL on the build machine |
//! | `s3`, `gcs` | Providers for [`storage`] |
//! | `ses` | A provider for [`email`] |
//! | `aws-kms`, `gcp-kms` | Providers for [`encryption`] |
//! | `cloudfront`, `gcp-cdn` | Providers for [`cdn`] |
//! | `clickhouse` | The module `clickhouse` |
//! | `http` | The module `http`, for calls to any other API |
//! | `aws` | What the AWS clients share. They bring it along |
//! | `gcp` | The module `gcp`, for any Google API. The Google clients bring it along |
//! | `auth` | The module `auth`: passwords and signed tokens |
//! | `oidc` | Sign-in through another provider, or being one, in `auth::oidc` |
//! | `crypto` | The module `security`: encryption and signatures |
//! | `csv`, `json` | The modules `csv` and `json`, for large files |
//! | `metrics`, `otel` | The modules `metrics` and `otel` |
//! | `openapi` | The module [`openapi`]: a description of the API for tools such as Swagger |
//! | `validator` | `ValidJson`, `ValidForm`, `ValidQuery` and `ValidPath`, which check a request with the `validator` crate. Brings `openapi` along |
//! | `full` | All of the above except `kafka-tls` |
//! | `arch` | `testing::structure`: tests that keep an app to its own folder structure |

// A page may link to a type whose feature is off. The docs of the whole crate have every link.
#![cfg_attr(not(feature = "full"), allow(rustdoc::broken_intra_doc_links))]

mod app;
pub mod auth;
mod clients;
pub mod config;
pub mod context;
pub mod error;
mod files;
pub mod jobs;
mod observability;
pub mod runtime;
#[cfg(feature = "crypto")]
pub mod security;
pub mod server;
pub mod testing;
pub mod types;

pub mod prelude;

/// For an app on Actix that keeps its own `main`, and for handlers written directly in Actix.
#[cfg(feature = "actix")]
pub mod actix {
    pub use crate::server::adapters::actix::{inside, service};
}

pub use app::{App, Start};
#[cfg(feature = "clickhouse")]
pub use clients::analytics::clickhouse;
#[cfg(feature = "redis")]
pub use clients::cache;
#[cfg(feature = "toasty")]
pub use clients::database::toasty::reexport as toasty;
#[cfg(feature = "kafka")]
pub use clients::events::kafka;
#[cfg(feature = "http")]
pub use clients::http;
#[cfg(feature = "gcp")]
pub use clients::providers::gcp;
#[cfg(feature = "redis")]
pub use clients::providers::redis;
pub use clients::{Clients, Main, Name, Named, cdn, database, email, encryption, queue, storage};
pub use context::Caller;
pub use error::{Error, Result};
#[cfg(feature = "csv")]
pub use files::csv;
#[cfg(feature = "json")]
pub use files::json;
pub use observability::log;
#[cfg(feature = "metrics")]
pub use observability::metrics;
#[cfg(feature = "otel")]
pub use observability::otel;
#[cfg(feature = "toasty")]
pub use sea_query;
#[doc(inline)]
#[cfg(feature = "actix")]
pub use server::adapters::Actix;
#[doc(inline)]
#[cfg(feature = "axum")]
pub use server::adapters::Axum;
#[cfg(feature = "openapi")]
pub use server::routes::openapi;
#[doc(inline)]
pub use server::routes::{
    Access, Argument, Body, Form, IntoResponse, Json, Path, Query, Request, Response, Routes,
    State, StatusCode, Token, Upload,
};
#[doc(inline)]
#[cfg(feature = "validator")]
pub use server::routes::{ValidForm, ValidJson, ValidPath, ValidQuery};
#[cfg(feature = "seaorm")]
pub use {sea_orm, sea_orm_migration};
