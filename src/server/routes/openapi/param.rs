//! A header or a cookie that a route reads.

use schemars::JsonSchema;
use serde_json::{Value, json};

use crate::server::routes::openapi::operation::{Make, make};
use crate::server::routes::openapi::schemas::Schemas;

/// A header or a cookie that a route reads, for [`Doc::param`](super::Doc::param).
///
/// It is a text that can be left out, unless you say otherwise.
///
/// ```
/// use dayzero::openapi::Param;
///
/// let key = Param::header("idempotency-key").description("The same for each new try").required();
/// let theme = Param::cookie("theme").example("dark");
/// let limit = Param::header("x-limit").shape::<u32>();
/// ```
#[derive(Clone)]
pub struct Param {
    name: String,
    place: &'static str,
    description: Option<String>,
    required: bool,
    shape: Make,
    example: Option<Value>,
}

impl Param {
    /// The header `name`. The sign-in and the content types have their own places in the
    /// description, so tools ignore `authorization`, `accept` and `content-type` here.
    pub fn header(name: impl Into<String>) -> Self {
        Self::new(name.into(), "header")
    }

    /// The cookie `name`.
    pub fn cookie(name: impl Into<String>) -> Self {
        Self::new(name.into(), "cookie")
    }

    fn new(name: String, place: &'static str) -> Self {
        Self {
            name,
            place,
            description: None,
            required: false,
            shape: make::<String>,
            example: None,
        }
    }

    /// What it is for.
    pub fn description(mut self, text: impl Into<String>) -> Self {
        self.description = Some(text.into());
        self
    }

    /// The route does not work without it.
    pub fn required(mut self) -> Self {
        self.required = true;
        self
    }

    /// Its value has the shape of a `T`, such as a number.
    pub fn shape<T: JsonSchema>(mut self) -> Self {
        self.shape = make::<T>;
        self
    }

    /// An example of its value.
    pub fn example(mut self, value: impl Into<Value>) -> Self {
        self.example = Some(value.into());
        self
    }

    pub(super) fn finish(&self, schemas: &mut Schemas) -> Value {
        let schema = schemas.read(self.shape);
        let (name, place, required) = (&self.name, self.place, self.required);
        let mut all = json!({ "name": name, "in": place, "required": required, "schema": schema });
        if let Some(text) = &self.description {
            all["description"] = json!(text);
        }
        if let Some(value) = &self.example {
            all["example"] = value.clone();
        }
        all
    }
}
