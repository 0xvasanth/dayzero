//! `note.title` instead of `note.0.title`, for handlers that do not take the argument apart.

use std::ops::{Deref, DerefMut};

use crate::server::routes::arguments::{Extension, Form, Json, Path, Query, State};

macro_rules! deref {
    ($($(#[$meta:meta])* $name:ident)*) => {$(
        $(#[$meta])*
        impl<T> Deref for $name<T> {
            type Target = T;

            fn deref(&self) -> &T {
                &self.0
            }
        }

        $(#[$meta])*
        impl<T> DerefMut for $name<T> {
            fn deref_mut(&mut self) -> &mut T {
                &mut self.0
            }
        }
    )*};
}

#[cfg(feature = "validator")]
use crate::server::routes::arguments::{ValidForm, ValidJson, ValidPath, ValidQuery};

deref! {
    Extension
    Form
    Json
    Path
    Query
    State
    #[cfg(feature = "validator")]
    ValidForm
    #[cfg(feature = "validator")]
    ValidJson
    #[cfg(feature = "validator")]
    ValidPath
    #[cfg(feature = "validator")]
    ValidQuery
}
