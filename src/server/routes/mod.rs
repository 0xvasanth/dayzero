//! What a route says: its address, its handler, and who may call it.
//!
//! | A handler asks for | It gets |
//! | --- | --- |
//! | [`Path`], [`Query`], [`Json`], [`Form`] | Parts of the request, read and checked |
//! | `ValidJson`, `ValidForm`, `ValidQuery`, `ValidPath`, with the feature `validator` | The same, with the app's own rules checked as well |
//! | [`Caller`](crate::Caller) | Who is calling, or an answer that asks to sign in |
//! | `DbConn`, [`Storage`](crate::storage::Storage), [`Queue`](crate::queue::Queue) and the others | A client that the settings switched on |
//! | [`State`] | Something the app added itself: a client, a value, or its own settings |
//! | [`Upload`], [`Body`] | Files from a form, or one large body, as they arrive |
//! | [`Token`], [`Cookies`], [`HeaderMap`], [`Peer`], [`Extension`] | Details of the request |
//! | [`WebSocketUpgrade`](sockets::WebSocketUpgrade) | A connection that stays open |
//!
//! It returns whatever is [`IntoResponse`]: text, [`Json`], [`Created`], a [`StatusCode`], a
//! [`Redirect`], a [`Download`], a stream of [`Event`]s, or a [`Result`](crate::Result) with one of them.
//!
//! In the code, `arguments/` holds what a handler can ask for, `answers/` what it can return, and
//! `sockets/` connections that stay open.

mod access;
mod answers;
mod argument;
mod arguments;
mod body;
mod check;
mod handler;
mod missing;
#[cfg(feature = "openapi")]
pub mod openapi;
mod param_error;
mod params;
mod response;
mod service;
pub mod sockets;
mod table;
mod upgrade;

pub use answers::{Created, Download, Event, Redirect, Sse};
pub use argument::Needs;
pub use arguments::{BodyLimit, Cookies, Extension, FormField, FormFile, HasSection, Peer};
pub use body::{BodyError, BoxError};
pub use handler::Handler;
pub use http::{HeaderMap, Method, Uri};
pub use service::{MatchedRoute, Service};
pub use table::RouteInfo;

// An app takes these from the root of the crate, and the docs show them only there.
#[doc(hidden)]
#[cfg(feature = "validator")]
pub use arguments::{ValidForm, ValidJson, ValidPath, ValidQuery};
#[doc(hidden)]
pub use {
    access::Access,
    argument::Argument,
    arguments::{Form, Json, Path, Query, State, Token, Upload},
    body::{Body, Request, Response},
    http::StatusCode,
    response::IntoResponse,
    table::Routes,
};

pub(crate) use argument::{CLOSURE, Need, short};
pub(crate) use arguments::{WhoIsCalling, who_is_calling};
pub(crate) use handler::{Call, erase};
pub(crate) use missing::{
    has_the_rules_of_production, left_to_the_app, missing, refused_in_production, stand_ins,
    takes_the_body,
};
pub(crate) use upgrade::{Io, Upgrade, is_websocket};
