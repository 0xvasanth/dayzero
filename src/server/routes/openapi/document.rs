//! The whole description, for all routes of a list.

use bytes::Bytes;
use serde_json::{Map, Value, json};

use crate::error::ErrorResponse;
use crate::server::routes::openapi::operation::make;
use crate::server::routes::openapi::parts::{address, operation, webhook};
use crate::server::routes::openapi::schemas::Schemas;
use crate::server::routes::openapi::{OpenApi, SignIn};
use crate::server::routes::table::Route;
use crate::server::routes::{Access, Routes};

impl Routes {
    /// Show every route added so far in the group `name`, unless it has a group already.
    pub fn tag(mut self, name: &str) -> Self {
        for route in &mut self.list {
            let tags = &mut route.operation.tags;
            if tags.is_empty() {
                tags.push(name.to_owned());
            }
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
    pub fn openapi(&self, about: &OpenApi) -> Value {
        let mut sign_ins = about.sign_ins.clone();
        if sign_ins.is_empty() {
            sign_ins.insert("bearer".into(), SignIn::bearer().into_value());
        }
        let ways: Vec<_> = sign_ins.keys().collect();
        let mut schemas = Schemas::new();
        // First, so that a type of the app with the same name gets the other name.
        schemas.written(make::<ErrorResponse>);
        let mut paths = Map::<String, Value>::new();
        for route in self.described() {
            let place = paths
                .entry(address(&route.path))
                .or_insert_with(|| json!({}));
            place[method(route)] = operation(route, &ways, &mut schemas);
        }
        let hooks = about.webhooks.iter();
        let hooks = hooks.map(|hook| (hook.name.clone(), webhook(hook, &mut schemas)));
        let hooks: Map<_, _> = hooks.collect();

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

        for route in self.described() {
            let finished = &mut paths[&address(&route.path)][method(route)];
            route.operation.edits.iter().for_each(|edit| edit(finished));
        }
        let mut all = about.all.clone();
        all["paths"] = paths.into();
        if !hooks.is_empty() {
            all["webhooks"] = hooks.into();
        }
        all["components"] = json!({ "schemas": schemas, "securitySchemes": sign_ins });
        about.edits.iter().for_each(|edit| edit(&mut all));
        all
    }

    /// The same document in YAML.
    pub fn openapi_yaml(&self, about: &OpenApi) -> String {
        serde_yaml::to_string(&self.openapi(about)).expect("JSON can always be written as YAML")
    }

    /// Answer `GET` at `path` with the description of every route added so far. It is not in there
    /// itself. If `path` ends with `.yaml` or `.yml`, it is in YAML, and otherwise in JSON.
    pub fn serve_openapi(self, path: &str, about: &OpenApi, access: Access) -> Self {
        let (kind, file) = if path.ends_with(".yaml") || path.ends_with(".yml") {
            ("application/yaml", self.openapi_yaml(about))
        } else {
            ("application/json", self.openapi(about).to_string())
        };
        let file = Bytes::from(file);
        let show = move || std::future::ready(([("content-type", kind)], file.clone()));
        let mut routes = self.get(path, show, access);
        if let Some(route) = routes.list.last_mut() {
            route.operation.hidden = true;
        }
        routes
    }

    fn described(&self) -> impl Iterator<Item = &Route> {
        self.list.iter().filter(|route| !route.operation.hidden)
    }

    /// What the description leaves out, one line each: bodies and paths that are read without a
    /// check, and answers without [`doc`](fn@super::doc). Empty if everything is described.
    pub fn undescribed(&self) -> Vec<String> {
        let mut missing = Vec::new();
        for route in self.described() {
            let (known, label) = (&route.operation, route.label());
            if let Some(reader) = route.needs.body.first().filter(|_| !known.has_body()) {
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
                missing.push(format!(
                    "{label}: the fields of its form need `Doc::file` or `Doc::text`"
                ));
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

/// The method of a route, as OpenAPI writes it.
fn method(route: &Route) -> String {
    route.method.as_str().to_lowercase()
}
