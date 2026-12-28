//! What the description of the API says about one route.

use std::sync::Arc;

use schemars::{JsonSchema, SchemaGenerator};
use serde_json::{Map, Value};

use crate::server::routes::openapi::{Answer, Param};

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
    pub(super) description: Option<String>,
    pub(super) id: Option<String>,
    pub(super) tags: Vec<String>,
    pub(super) deprecated: bool,
    /// Left out of the description.
    pub(super) hidden: bool,
    pub(super) path: Option<Make>,
    pub(super) query: Option<Make>,
    /// Headers and cookies.
    pub(super) params: Vec<Param>,
    /// The body that a checked argument reads.
    pub(super) body: Option<(&'static str, Make)>,
    /// The content types of a body that the handler reads itself.
    pub(super) own_body: Vec<(&'static str, Option<Make>)>,
    /// The fields of the form that it takes, if it takes one with files.
    pub(super) form: Option<Vec<Field>>,
    /// Examples of the body.
    pub(super) examples: Map<String, Value>,
    /// What its type says about the answer.
    pub(super) answer: Option<Answer>,
    pub(super) more_answers: Vec<Answer>,
    pub(super) edits: Vec<Edit>,
}

/// One field of a form with files.
#[derive(Clone)]
pub(super) struct Field {
    pub name: String,
    pub is_file: bool,
    pub required: bool,
}

impl Operation {
    /// The body is a `T` of this content type.
    #[cfg_attr(not(feature = "validator"), allow(dead_code))]
    pub(crate) fn body<T: JsonSchema>(&mut self, kind: &'static str) {
        self.body = Some((kind, make::<T>));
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

    /// Whether the description says what the body is.
    pub(super) fn has_body(&self) -> bool {
        self.body.is_some() || !self.own_body.is_empty() || self.form.is_some()
    }
}
