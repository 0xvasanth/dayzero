//! What the description says about the API as a whole.

use std::sync::Arc;

use schemars::JsonSchema;
use serde_json::{Map, Value, json};

use crate::server::routes::openapi::SignIn;
use crate::server::routes::openapi::operation::{Edit, Make, make};

/// What the description says about the API as a whole, for
/// [`Routes::openapi`](crate::Routes::openapi).
///
/// ```
/// use dayzero::openapi::{OpenApi, SignIn};
/// use dayzero::prelude::*;
///
/// let about = OpenApi::new("Notes", "1.0.0")
///     .description("Write notes, and find them again.")
///     .contact("Support", "help@example.com")
///     .license("MIT", "https://opensource.org/license/mit")
///     .server("https://api.example.com", "Production")
///     .tag("notes", "Reading and writing notes")
///     .sign_in("session", SignIn::cookie("session"));
///
/// let file = Routes::new("/").openapi(&about);
/// assert_eq!(file["servers"][0]["url"], "https://api.example.com");
/// ```
#[derive(Clone)]
pub struct OpenApi {
    pub(super) all: Value,
    /// By their name. Without one, it is a bearer token.
    pub(super) sign_ins: Map<String, Value>,
    pub(super) webhooks: Vec<Webhook>,
    pub(super) edits: Vec<Edit>,
}

/// A request that the app sends to somebody else.
#[derive(Clone)]
pub(super) struct Webhook {
    pub name: String,
    pub summary: String,
    pub body: Make,
}

impl OpenApi {
    /// The name of the API, and its version.
    pub fn new(title: impl Into<String>, version: impl Into<String>) -> Self {
        let (title, version) = (title.into(), version.into());
        Self {
            all: json!({ "openapi": "3.1.0", "info": { "title": title, "version": version } }),
            sign_ins: Map::new(),
            webhooks: Vec::new(),
            edits: Vec::new(),
        }
    }

    /// What the API is for, in Markdown.
    pub fn description(mut self, text: &str) -> Self {
        self.all["info"]["description"] = json!(text);
        self
    }

    /// The address of the terms of use.
    pub fn terms(mut self, url: &str) -> Self {
        self.all["info"]["termsOfService"] = json!(url);
        self
    }

    /// Who to ask, and their email address.
    pub fn contact(mut self, name: &str, email: &str) -> Self {
        self.all["info"]["contact"] = json!({ "name": name, "email": email });
        self
    }

    /// The license of the API, and the address of its text.
    pub fn license(mut self, name: &str, url: &str) -> Self {
        self.all["info"]["license"] = json!({ "name": name, "url": url });
        self
    }

    /// An address where the API runs. Without any, it is the one that the description came from.
    pub fn server(self, url: &str, description: &str) -> Self {
        self.push("servers", json!({ "url": url, "description": description }))
    }

    /// What is in the group `name`, which routes join with [`Routes::tag`](crate::Routes::tag).
    /// Tools show the groups in the order in which they are described.
    pub fn tag(self, name: &str, description: &str) -> Self {
        self.push("tags", json!({ "name": name, "description": description }))
    }

    fn push(mut self, list: &str, item: Value) -> Self {
        match &mut self.all[list] {
            Value::Array(items) => items.push(item),
            empty => *empty = json!([item]),
        }
        self
    }

    /// The address of more docs.
    pub fn docs(mut self, url: &str, description: &str) -> Self {
        self.all["externalDocs"] = json!({ "url": url, "description": description });
        self
    }

    /// A way to sign in, by a name of its own. With several, a caller chooses one. Without any, it
    /// is a bearer token.
    pub fn sign_in(mut self, name: &str, way: SignIn) -> Self {
        self.sign_ins.insert(name.to_owned(), way.into_value());
        self
    }

    /// A request that the app sends on its own: a `POST` with a `T` in JSON, to an address that the
    /// receiver chose.
    pub fn webhook<T: JsonSchema>(mut self, name: &str, summary: &str) -> Self {
        self.webhooks.push(Webhook {
            name: name.to_owned(),
            summary: summary.to_owned(),
            body: make::<T>,
        });
        self
    }

    /// Change the finished document, for everything of OpenAPI that has no method here.
    pub fn edit(mut self, change: impl Fn(&mut Value) + Send + Sync + 'static) -> Self {
        self.edits.push(Arc::new(change));
        self
    }
}
