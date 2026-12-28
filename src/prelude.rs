//! The names that most files of an app use.
//!
//! ```
//! use dayzero::prelude::*;
//! ```

#[doc(no_inline)]
#[cfg(feature = "redis")]
pub use crate::cache::Cache;
pub use crate::jobs::{Job, Jobs};
pub use crate::{
    Access, App, Body, Caller, Clients, Error, Form, IntoResponse, Json, Path, Query, Request,
    Response, Result, Routes, State, Token, Upload,
};
#[cfg(feature = "validator")]
pub use crate::{ValidForm, ValidJson, ValidPath, ValidQuery};
// Their own pages are in the modules they come from.
#[doc(no_inline)]
pub use crate::{
    StatusCode,
    email::Email,
    queue::{JobName, Queue},
    storage::Storage,
    types::{CursorParams, Page, PageParams},
};
