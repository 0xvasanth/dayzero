//! The parts of one operation, in the words of OpenAPI.

use http::StatusCode;
use serde_json::{Map, Value, json};

use crate::server::routes::Access;
use crate::server::routes::openapi::Operation;
use crate::server::routes::openapi::schemas::Schemas;
use crate::server::routes::table::Route;

/// The name of the way to sign in.
pub(super) const SIGN_IN: &str = "bearer";

/// One route as an operation.
pub(super) fn operation(route: &Route, schemas: &mut Schemas) -> Value {
    let known = &route.operation;
    let mut all = Map::new();
    if let Some(summary) = &known.summary {
        all.insert("summary".into(), json!(summary));
    }
    if let Some(tag) = &known.tag {
        all.insert("tags".into(), json!([tag]));
    }
    let mut parameters = path(&route.path, known, schemas);
    parameters.extend(query(known, schemas));
    if !parameters.is_empty() {
        all.insert("parameters".into(), parameters.into());
    }
    if let Some(body) = body(known, schemas) {
        all.insert("requestBody".into(), body);
    }
    all.insert("responses".into(), answers(route, schemas));
    match route.access {
        Access::Public => None,
        Access::SignedIn => all.insert("security".into(), json!([{ SIGN_IN: [] }])),
        Access::Needs(permission) => {
            all.insert("security".into(), json!([{ SIGN_IN: [permission] }]))
        }
    };
    all.into()
}

/// The address as OpenAPI writes it, which has no sign for a parameter that takes all the rest.
pub(super) fn address(path: &str) -> String {
    path.replace("/{*", "/{")
}

fn path(path: &str, known: &Operation, schemas: &mut Schemas) -> Vec<Value> {
    let fields = known.path.map(|make| schemas.read_fields(make));
    let part = |part: &str| {
        let name = part.strip_prefix('{')?.strip_suffix('}')?;
        // `{{` is a brace that stands in the address itself.
        let name = (!name.starts_with('{')).then(|| name.trim_start_matches('*'))?;
        let schema = fields
            .as_ref()
            .and_then(|fields| fields["properties"].get(name));
        let schema = schema
            .cloned()
            .unwrap_or_else(|| json!({ "type": "string" }));
        Some(json!({ "name": name, "in": "path", "required": true, "schema": schema }))
    };
    path.split('/').filter_map(part).collect()
}

fn query(known: &Operation, schemas: &mut Schemas) -> Vec<Value> {
    let Some(make) = known.query else {
        return Vec::new();
    };
    let fields = schemas.read_fields(make);
    let required = fields["required"].as_array();
    let is_required =
        |name: &String| required.is_some_and(|list| list.iter().any(|one| one == name));
    let all = fields["properties"].as_object().into_iter().flatten();
    all.map(|(name, schema)| {
        let schema = without_null(schema.clone());
        json!({ "name": name, "in": "query", "required": is_required(name), "schema": schema })
    })
    .collect()
}

/// An address has no `null`: what an `Option` allows there is to leave the value out.
fn without_null(mut schema: Value) -> Value {
    if let Some(kinds) = schema["type"].as_array_mut() {
        kinds.retain(|kind| kind != "null");
        if let [kind] = kinds.as_slice() {
            schema["type"] = kind.clone();
        }
    }
    schema
}

fn body(known: &Operation, schemas: &mut Schemas) -> Option<Value> {
    let (kind, schema) = match (&known.form, known.body) {
        (Some(files), _) => {
            let file = json!({ "type": "string", "contentMediaType": "application/octet-stream" });
            let fields: Map<_, _> = files
                .iter()
                .map(|name| (name.clone(), file.clone()))
                .collect();
            let schema = json!({ "type": "object", "properties": fields, "required": files });
            ("multipart/form-data", schema)
        }
        (None, Some(make)) => ("application/json", schemas.read(make)),
        (None, None) => return None,
    };
    Some(json!({ "required": true, "content": { kind: { "schema": schema } } }))
}

fn answers(route: &Route, schemas: &mut Schemas) -> Value {
    let known = &route.operation;
    let mut all = Map::new();
    // What dayzero answers itself, before the handler runs.
    for (status, can_be) in [
        (StatusCode::UNAUTHORIZED, route.access != Access::Public),
        (
            StatusCode::FORBIDDEN,
            matches!(route.access, Access::Needs(_)),
        ),
        (StatusCode::UNPROCESSABLE_ENTITY, known.is_checked()),
    ] {
        if can_be {
            all.insert(status.as_str().into(), error(reason(status)));
        }
    }
    all.insert("default".into(), error("Any other error"));
    if let Some(answer) = &known.answer {
        let mut said = json!({ "description": reason(answer.status) });
        if let Some((kind, make)) = answer.content {
            let shape = make.map(|make| json!({ "schema": schemas.written(make) }));
            said["content"] = json!({ kind: shape.unwrap_or_else(|| json!({})) });
        }
        all.insert(answer.status.as_str().into(), said);
    }
    all.into()
}

fn reason(status: StatusCode) -> &'static str {
    status.canonical_reason().unwrap_or("An answer")
}

/// Every error has the same shape.
fn error(description: &str) -> Value {
    let schema = json!({ "$ref": "#/components/schemas/ErrorResponse" });
    json!({
        "description": description,
        "content": { "application/json": { "schema": schema } },
    })
}
