//! The whole description, for all routes of a list.

use bytes::Bytes;
use serde_json::{Map, Value, json};

use crate::error::ErrorResponse;
use crate::server::routes::openapi::operation::make;
use crate::server::routes::openapi::parts::{SIGN_IN, address, operation};
use crate::server::routes::openapi::schemas::Schemas;
use crate::server::routes::{Access, Routes};

impl Routes {
    /// Show every route added so far in the group `name`, unless it has a group already.
    pub fn tag(mut self, name: &str) -> Self {
        for route in &mut self.list {
            route.operation.tag.get_or_insert_with(|| name.to_owned());
        }
        self
    }

    /// Leave every route added so far out of the description, such as those that only your own
    /// services call. They answer as before: who may call them is up to their [`Access`].
    pub fn undocumented(mut self) -> Self {
        for route in &mut self.list {
            route.operation.hidden = true;
        }
        self
    }

    /// The description of all routes, as an OpenAPI 3.1 document. See [`openapi`](super) for an
    /// example.
    ///
    /// A route that is not described is there as well, with its address and who may call it.
    pub fn openapi(&self, title: &str, version: &str) -> Value {
        let mut schemas = Schemas::new();
        // First, so that a type of the app with the same name gets the other name.
        schemas.written(make::<ErrorResponse>);
        let mut paths = Map::<String, Value>::new();
        for route in self.list.iter().filter(|route| !route.operation.hidden) {
            let place = paths
                .entry(address(&route.path))
                .or_insert_with(|| json!({}));
            place[route.method.as_str().to_lowercase()] = operation(route, &mut schemas);
        }

        let operations = paths.values_mut().filter_map(Value::as_object_mut);
        let operations = operations.flat_map(|place| place.values_mut());
        let sent = operations.filter_map(Value::as_object_mut).flat_map(|one| {
            let parts = one.iter_mut();
            parts.filter_map(|(part, value)| {
                ["parameters", "requestBody"]
                    .contains(&part.as_str())
                    .then_some(value)
            })
        });
        let schemas = schemas.finish(sent);

        for route in self.list.iter().filter(|route| !route.operation.hidden) {
            let place = &mut paths[&address(&route.path)];
            let finished = &mut place[route.method.as_str().to_lowercase()];
            route.operation.edits.iter().for_each(|edit| edit(finished));
        }
        json!({
            "openapi": "3.1.0",
            "info": { "title": title, "version": version },
            "paths": paths,
            "components": {
                "schemas": schemas,
                "securitySchemes": { SIGN_IN: { "type": "http", "scheme": "bearer" } },
            },
        })
    }

    /// Answer `GET` at `path` with the description of every route added so far. It is not in there
    /// itself.
    pub fn serve_openapi(self, path: &str, title: &str, version: &str, access: Access) -> Self {
        let file = Bytes::from(self.openapi(title, version).to_string());
        let show = move || {
            let answer = ([("content-type", "application/json")], file.clone());
            std::future::ready(answer)
        };
        let mut routes = self.get(path, show, access);
        if let Some(route) = routes.list.last_mut() {
            route.operation.hidden = true;
        }
        routes
    }

    /// What the description leaves out, one line each: bodies and paths that are read without a
    /// check, and answers without [`doc`](super::doc). Empty if everything is described.
    pub fn undescribed(&self) -> Vec<String> {
        let mut missing = Vec::new();
        for route in self.list.iter().filter(|route| !route.operation.hidden) {
            let (known, label) = (&route.operation, route.label());
            let has_body = known.body.is_some() || known.form.is_some();
            if let Some(reader) = route.needs.body.first().filter(|_| !has_body) {
                missing.push(format!(
                    "{label}: its body is read by `{reader}`, not `ValidJson`"
                ));
            }
            if route.needs.path && known.path.is_none() {
                missing.push(format!(
                    "{label}: its address is read by `Path`, not `ValidPath`"
                ));
            }
            if known.form.as_ref().is_some_and(Vec::is_empty) {
                missing.push(format!("{label}: the files of its form need `Doc::file`"));
            }
            if known.answer.is_none() {
                missing.push(format!(
                    "{label}: its answer needs `doc` around the handler"
                ));
            }
        }
        missing
    }
}
