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
//! | One route: other answers, examples, headers, cookies, that it is deprecated | [`Doc`] |
//! | The comment above a handler, as its summary and description | [`doc_comments`] and [`doc!`](macro@doc) |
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
mod comments;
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
pub use comments::Comments;
pub use doc::{Doc, Documented, doc};
pub use operation::Operation;
pub use param::Param;
pub use sign_in::SignIn;

#[doc(inline)]
pub use crate::{__openapi_doc as doc, __openapi_doc_comments as doc_comments};
/// Runs a `macro_rules!` macro as an attribute, for [`doc_comments`].
pub use macro_rules_attribute::apply;
