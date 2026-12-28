//! A description of the API for tools such as Swagger, built from the list of routes.
//!
//! What a route asks for comes from its checked arguments, [`ValidJson`](crate::ValidJson),
//! [`ValidQuery`](crate::ValidQuery) and [`ValidPath`](crate::ValidPath). The rules that check a
//! request are the ones that the description shows, so the two cannot differ. Who may call it comes
//! from [`Access`](crate::Access), and what it answers from the type that the handler returns, once
//! [`doc`](fn@doc) is around it.
//!
//! The app needs the crates `schemars` and `validator` in its own `Cargo.toml`:
//! `schemars = "1.2"` and `validator = { version = "0.21", features = ["derive"] }`.
//!
#![cfg_attr(feature = "validator", doc = "```")]
#![cfg_attr(not(feature = "validator"), doc = "```ignore")]
//! use dayzero::openapi::{OpenApi, doc};
//! use dayzero::prelude::*;
//! use schemars::JsonSchema;
//! use serde::{Deserialize, Serialize};
//! use validator::Validate;
//!
//! #[derive(Deserialize, JsonSchema, Validate)]
//! struct NewNote {
//!     /// Shown in lists.
//!     #[validate(length(min = 1, max = 100))]
//!     title: String,
//! }
//!
//! #[derive(Serialize, JsonSchema)]
//! struct Note { id: i64, title: String }
//!
//! async fn create(ValidJson(new): ValidJson<NewNote>) -> Result<Json<Note>> {
//!     Ok(Json(Note { id: 1, title: new.title }))
//! }
//!
//! let notes = Routes::new("/notes")
//!     .post("/", doc(create).summary("Write a note"), Access::needs("notes:write"))
//!     .tag("notes");
//! let routes = Routes::new("/v1").nest(notes);
//!
//! let file = routes.openapi(&OpenApi::new("Notes", "1.0.0"));
//! assert_eq!(file["paths"]["/v1/notes"]["post"]["summary"], "Write a note");
//! assert_eq!(file["components"]["schemas"]["NewNote"]["properties"]["title"]["maxLength"], 100);
//!
//! // Nothing is missing. In a test, this finds a route that somebody forgot to describe.
//! assert_eq!(routes.undescribed(), [""; 0]);
//!
//! // Or let the app answer with it.
//! let routes = routes.serve_openapi("/openapi.json", &OpenApi::new("Notes", "1.0.0"), Access::Public);
//! ```
//!
//! # What no type can say
//!
//! | About | Where |
//! | --- | --- |
//! | One route: its comment, other answers, examples, headers, cookies, that it is deprecated | [`#[api(…)]`](macro@api) above the handler, or the methods of [`Doc`] |
//! | The whole API: its servers, contact, license, ways to sign in, webhooks | [`OpenApi`] |
//! | Anything else that OpenAPI knows | [`Doc::edit`] and [`OpenApi::edit`] |
//!
//! Nothing checks these against what the app does.
//!
//! # What it does not show
//!
//! - The rules `custom`, `must_match`, `exclusive_min` and `exclusive_max` of `validator`. They are
//!   checked, but the schema does not have them. Say it in the docs of the field.
//! - A body, a query or a path that is read with `Json`, `Query` or `Path`, because nothing checks
//!   its rules. [`Routes::undescribed`](crate::Routes::undescribed) lists the first and the last.
//! - What a layer asks for, such as a header, unless [`Doc::param`] says it.
//!
//! A type of another crate that has no schema, such as a `jiff::Timestamp`, takes
//! `#[schemars(with = "String")]` on its field.

mod about;
mod answer;
mod answer_types;
mod attribute;
mod details;
mod doc;
mod document;
mod operation;
mod param;
mod parts;
mod schemas;
mod sign_in;

pub use about::OpenApi;
pub use answer::{Answer, DescribeAnswer};
#[doc(hidden)]
pub use attribute::Described;
pub use doc::{Doc, Documented, doc};
pub use operation::Operation;
pub use param::Param;
pub use sign_in::SignIn;

/// Describe a route above its handler, and leave only [`doc!(handler)`](macro@doc) to the list of
/// routes.
///
/// The first paragraph of the comment is the summary, and the rest the description. Everything in
/// the attribute is optional:
///
/// ```
/// use dayzero::openapi::{OpenApi, api, doc};
/// use dayzero::prelude::*;
/// use serde_json::json;
///
/// /// Save a note.
/// ///
/// /// The old one is **gone**.
/// #[api(
///     tag = "notes",
///     responses(
///         (status = 201, body = u64, description = "It is new"),
///         (status = 409, description = "Somebody else changed it"),
///     ),
///     params(("x-request-id", Header, description = "Comes back in the logs")),
///     example = json!({ "title": "Milk" }),
/// )]
/// async fn save() -> Json<u64> { Json(1) }
///
/// let routes = Routes::new("/notes").put("/", doc!(save), Access::Public);
///
/// let file = routes.openapi(&OpenApi::new("Notes", "1.0.0"));
/// let save = &file["paths"]["/notes"]["put"];
/// assert_eq!(save["summary"], "Save a note.");
/// assert_eq!(save["responses"]["409"]["description"], "Somebody else changed it");
/// ```
///
/// The handler stays a function that a test can call. It takes the same things as the methods of
/// [`Doc`]:
///
/// | Entry | Says |
/// | --- | --- |
/// | `summary = "…"`, `description = "…"` | The same as the comment, and wins over it |
/// | `operation_id = "saveNote"` | [`Doc::id`] |
/// | `tag = "notes"`, `tags = ["notes", "admin"]` | [`Doc::tag`] |
/// | `deprecated` | [`Doc::deprecated`] |
/// | `responses((status = 200, …), …)` | [`Doc::answer`], see below |
/// | `params(("x-try" = u32, Header, required), ("theme", Cookie))` | [`Doc::param`], with `description` and `example` as well. Without a type, it is a text |
/// | `form(("picture", File), ("note", Text, optional))` | [`Doc::file`] and [`Doc::text`], for a form that [`Upload`](crate::Upload) reads |
/// | `request_body(content_type = "text/csv")` | [`Doc::body`], or [`Doc::body_of`] with `content = Order` as well |
/// | `example = json!(…)`, `examples("short" = json!(…), …)` | [`Doc::example`] |
/// | `edit = \|operation\| …` | [`Doc::edit`] |
///
/// A response has a `status`, as a number or a [`StatusCode`](crate::StatusCode), and can have a
/// `description`, a `body`, a `content_type`, `headers(("etag", description = "…"))`, an `example`
/// and `examples(…)`. The body is JSON unless there is a `content_type`. An error without a body has
/// the one that all errors of dayzero have. With the status that the type of the answer has already,
/// it adds to that one.
///
/// The method, the address and who may call the route stay in the list of routes. The path, the query
/// and the body come from what checks them, such as [`ValidJson`](crate::ValidJson).
pub use dayzero_macros::api;

#[doc(inline)]
pub use crate::__openapi_doc as doc;
