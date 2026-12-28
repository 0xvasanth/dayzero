//! What the description of the API says about one route.

use std::sync::Arc;

use schemars::{JsonSchema, SchemaGenerator};
use serde_json::Value;

use crate::server::routes::openapi::Answer;

/// Makes the schema of a type. It runs only when the whole description is built, so that types of
/// the same name in different crates are told apart.
pub(super) type Make = fn(&mut SchemaGenerator) -> Value;

/// Changes a finished operation.
pub(super) type Edit = Arc<dyn Fn(&mut Value) + Send + Sync>;

pub(super) fn make<T: JsonSchema>(generator: &mut SchemaGenerator) -> Value {
    generator.subschema_for::<T>().into()
}

/// What the description of the API says about one route. The checked arguments of its handler
/// write into it.
#[derive(Clone, Default)]
pub struct Operation {
    pub(super) summary: Option<String>,
    pub(super) tag: Option<String>,
    /// Left out of the description.
    pub(super) hidden: bool,
    pub(super) path: Option<Make>,
    pub(super) query: Option<Make>,
    pub(super) body: Option<Make>,
    /// The names of the files in the form that it takes, if it takes one.
    pub(super) form: Option<Vec<String>>,
    pub(super) answer: Option<Answer>,
    pub(super) edits: Vec<Edit>,
}

impl Operation {
    /// The body is a `T` in JSON.
    #[cfg_attr(not(feature = "validator"), allow(dead_code))]
    pub(crate) fn body<T: JsonSchema>(&mut self) {
        self.body = Some(make::<T>);
    }

    /// The part of the address after the `?` has the fields of `T`.
    #[cfg_attr(not(feature = "validator"), allow(dead_code))]
    pub(crate) fn query<T: JsonSchema>(&mut self) {
        self.query = Some(make::<T>);
    }

    /// The parameters of the address are the fields of `T`.
    #[cfg_attr(not(feature = "validator"), allow(dead_code))]
    pub(crate) fn path<T: JsonSchema>(&mut self) {
        self.path = Some(make::<T>);
    }

    /// The body is a web form. Its fields are read one by one, so nobody knows their names yet.
    pub(crate) fn form(&mut self) {
        self.form.get_or_insert_default();
    }

    /// Whether what the caller sends is checked, which can end in a 422.
    pub(super) fn is_checked(&self) -> bool {
        self.path.is_some() || self.query.is_some() || self.body.is_some() || self.form.is_some()
    }
}
