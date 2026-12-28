//! What a route says about itself in its own words, where no type can say it.

use std::sync::Arc;

use http::StatusCode;
use schemars::JsonSchema;
use serde_json::Value;

use crate::server::routes::openapi::operation::{Field, make};
use crate::server::routes::openapi::{Answer, Doc, Param};

impl<H, Args> Doc<H, Args> {
    /// One line that says what the route does.
    pub fn summary(mut self, text: impl Into<String>) -> Self {
        self.operation.summary = Some(text.into());
        self
    }

    /// Everything else that there is to say about it, in Markdown.
    pub fn description(mut self, text: impl Into<String>) -> Self {
        self.operation.description = Some(text.into());
        self
    }

    /// The name of the route for tools that make a client from the description. No other route may
    /// have it.
    pub fn id(mut self, name: impl Into<String>) -> Self {
        self.operation.id = Some(name.into());
        self
    }

    /// Show the route in the group `name`. It can be in several, and
    /// [`Routes::tag`](crate::Routes::tag) then adds no other.
    pub fn tag(mut self, name: impl Into<String>) -> Self {
        self.operation.tags.push(name.into());
        self
    }

    /// Nobody should use this route any more.
    pub fn deprecated(mut self) -> Self {
        self.operation.deprecated = true;
        self
    }

    /// A header or a cookie that the handler or a layer around it reads.
    pub fn param(mut self, param: Param) -> Self {
        self.operation.params.push(param);
        self
    }

    /// The name of a file in the form that the handler reads with [`Upload`](crate::Upload).
    pub fn file(self, field: impl Into<String>) -> Self {
        self.field(field, true, true)
    }

    /// A file that the form can leave out.
    pub fn optional_file(self, field: impl Into<String>) -> Self {
        self.field(field, true, false)
    }

    /// The name of a text in the form that the handler reads with [`Upload`](crate::Upload).
    pub fn text(self, field: impl Into<String>) -> Self {
        self.field(field, false, true)
    }

    /// A text that the form can leave out.
    pub fn optional_text(self, field: impl Into<String>) -> Self {
        self.field(field, false, false)
    }

    fn field(mut self, name: impl Into<String>, is_file: bool, required: bool) -> Self {
        let name = name.into();
        let form = self.operation.form.get_or_insert_default();
        form.push(Field {
            name,
            is_file,
            required,
        });
        self
    }

    /// The content type of a body that the handler reads itself, such as `text/csv` from a
    /// [`Body`](crate::Body). Call it once for each type that it takes.
    pub fn body(mut self, kind: &'static str) -> Self {
        self.operation.own_body.push((kind, None));
        self
    }

    /// The same for a body in the shape of a `T`, such as `application/xml`. For JSON and forms,
    /// use a checked argument instead: nothing checks what this says.
    pub fn body_of<T: JsonSchema>(mut self, kind: &'static str) -> Self {
        self.operation.own_body.push((kind, Some(make::<T>)));
        self
    }

    /// An example of the body that the route takes.
    pub fn example(mut self, name: impl Into<String>, value: Value) -> Self {
        self.operation.examples.insert(name.into(), value);
        self
    }

    /// One more answer. With a status that the route has already, it adds to that one, for example
    /// a second content type.
    ///
    /// ```
    /// use dayzero::openapi::{Answer, OpenApi, doc};
    /// use dayzero::prelude::*;
    ///
    /// async fn save() -> Json<u64> { Json(1) }
    ///
    /// let save = doc(save)
    ///     .answer(Answer::json::<u64>(StatusCode::CREATED).description("It is new"))
    ///     .error(StatusCode::CONFLICT, "Somebody else changed it");
    /// let file = Routes::new("/notes").put("/", save, Access::Public).openapi(&OpenApi::new("Notes", "1"));
    /// let answers = &file["paths"]["/notes"]["put"]["responses"];
    /// assert_eq!(answers["201"]["description"], "It is new");
    /// assert_eq!(answers["409"]["description"], "Somebody else changed it");
    /// ```
    pub fn answer(mut self, answer: Answer) -> Self {
        self.operation.more_answers.push(answer);
        self
    }

    /// Say when the route answers with this error. One with another shape goes into
    /// [`answer`](Self::answer).
    pub fn error(self, status: StatusCode, when: impl Into<String>) -> Self {
        self.answer(Answer::error(status).description(when))
    }

    /// Add to what the type of the answer says, such as a header or an example.
    pub fn answers(mut self, change: impl FnOnce(Answer) -> Answer) -> Self {
        self.operation.answer = self.operation.answer.take().map(change);
        self
    }

    /// Change the finished operation, for everything of OpenAPI that has no method here.
    ///
    /// Nothing checks what it says, so a test should compare it with a real answer.
    ///
    /// ```
    /// use dayzero::openapi::{OpenApi, doc};
    /// use dayzero::prelude::*;
    ///
    /// async fn list() -> String { "all notes".into() }
    ///
    /// let list = doc(list).edit(|operation| operation["x-cost"] = 5.into());
    /// let routes = Routes::new("/notes").get("/", list, Access::Public);
    /// let file = routes.openapi(&OpenApi::new("Notes", "1.0.0"));
    /// assert_eq!(file["paths"]["/notes"]["get"]["x-cost"], 5);
    /// ```
    pub fn edit(mut self, change: impl Fn(&mut Value) + Send + Sync + 'static) -> Self {
        self.operation.edits.push(Arc::new(change));
        self
    }
}
