//! The parts of one operation, in the words of OpenAPI.

use http::StatusCode;
use serde_json::{Map, Value, json};

use crate::server::routes::Access;
use crate::server::routes::openapi::about::Webhook;
use crate::server::routes::openapi::operation::Field;
use crate::server::routes::openapi::schemas::Schemas;
use crate::server::routes::openapi::{Answer, Operation};
use crate::server::routes::table::Route;

/// One route as an operation. `sign_ins` are the names of the ways to sign in.
pub(super) fn operation(route: &Route, sign_ins: &[&String], schemas: &mut Schemas) -> Value {
    let known = &route.operation;
    let mut all = Map::new();
    for (name, text) in [
        ("summary", &known.summary),
        ("description", &known.description),
        ("operationId", &known.id),
    ] {
        if let Some(text) = text {
            all.insert(name.into(), json!(text));
        }
    }
    if !known.tags.is_empty() {
        all.insert("tags".into(), json!(known.tags));
    }
    if known.deprecated {
        all.insert("deprecated".into(), true.into());
    }
    let mut parameters = path(&route.path, known, schemas);
    parameters.extend(query(known, schemas));
    parameters.extend(known.params.iter().map(|param| param.finish(schemas)));
    if !parameters.is_empty() {
        all.insert("parameters".into(), parameters.into());
    }
    if let Some(body) = body(known, schemas) {
        all.insert("requestBody".into(), body);
    }
    all.insert("responses".into(), answers(route, schemas));
    let permissions = match route.access {
        Access::Public => return all.into(),
        Access::SignedIn => json!([]),
        Access::Needs(permission) => json!([permission]),
    };
    let ways = sign_ins
        .iter()
        .map(|way| json!({ (way.as_str()): permissions }));
    all.insert("security".into(), ways.collect());
    all.into()
}

/// A request that the app sends.
pub(super) fn webhook(hook: &Webhook, schemas: &mut Schemas) -> Value {
    let schema = schemas.written(hook.body);
    json!({ "post": {
        "summary": hook.summary,
        "requestBody": {
            "required": true,
            "content": { "application/json": { "schema": schema } },
        },
        "responses": { "2XX": { "description": "It arrived" } },
    } })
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
    if !known.has_body() {
        return None;
    }
    let mut all = Map::new();
    if let Some(fields) = &known.form {
        all.insert("multipart/form-data".into(), content(Some(form(fields))));
    }
    let checked = known.body.map(|(kind, make)| (kind, Some(make)));
    for (kind, make) in checked.into_iter().chain(known.own_body.iter().copied()) {
        let schema = make.map(|make| schemas.read(make));
        all.insert(kind.into(), content(schema));
    }
    for one in all.values_mut() {
        add_examples(one, &known.examples);
    }
    Some(json!({ "required": true, "content": all }))
}

fn form(fields: &[Field]) -> Value {
    let shape = |field: &Field| match field.is_file {
        true => json!({ "type": "string", "contentMediaType": "application/octet-stream" }),
        false => json!({ "type": "string" }),
    };
    let shapes: Map<_, _> = fields.iter().map(|f| (f.name.clone(), shape(f))).collect();
    let required = fields.iter().filter(|field| field.required);
    let required: Vec<_> = required.map(|field| &field.name).collect();
    json!({ "type": "object", "properties": shapes, "required": required })
}

fn content(schema: Option<Value>) -> Value {
    schema.map_or_else(|| json!({}), |schema| json!({ "schema": schema }))
}

fn add_examples(content: &mut Value, examples: &Map<String, Value>) {
    for (name, value) in examples {
        content["examples"][name] = json!({ "value": value });
    }
}

fn answers(route: &Route, schemas: &mut Schemas) -> Value {
    let known = &route.operation;
    let mut all = Map::new();
    let told: Vec<_> = known.answer.iter().chain(&known.more_answers).collect();
    // What dayzero answers itself, before the handler runs.
    for (status, can_be) in [
        (StatusCode::UNAUTHORIZED, route.access != Access::Public),
        (
            StatusCode::FORBIDDEN,
            matches!(route.access, Access::Needs(_)),
        ),
        (StatusCode::UNPROCESSABLE_ENTITY, known.is_checked()),
    ] {
        if can_be && told.iter().all(|answer| answer.status != status) {
            add_answer(&mut all, &Answer::error(status), schemas);
        }
    }
    for answer in told {
        add_answer(&mut all, answer, schemas);
    }
    let schema = json!({ "$ref": "#/components/schemas/ErrorResponse" });
    let other = json!({
        "description": "Any other error",
        "content": { "application/json": { "schema": schema } },
    });
    all.insert("default".into(), other);
    all.into()
}

/// Answers with the same status are one answer, with the content types of all.
fn add_answer(all: &mut Map<String, Value>, answer: &Answer, schemas: &mut Schemas) {
    let said = all
        .entry(answer.status.as_str())
        .or_insert_with(|| json!({ "description": reason(answer.status) }));
    if let Some(text) = &answer.description {
        said["description"] = json!(text);
    }
    for (name, text) in &answer.headers {
        said["headers"][name] = json!({ "description": text, "schema": { "type": "string" } });
    }
    if let Some((kind, make)) = answer.content {
        let mut content = content(make.map(|make| schemas.written(make)));
        add_examples(&mut content, &answer.examples);
        said["content"][kind] = content;
    } else if let Some(contents) = said.get_mut("content").and_then(Value::as_object_mut) {
        contents
            .values_mut()
            .for_each(|content| add_examples(content, &answer.examples));
    }
}

fn reason(status: StatusCode) -> &'static str {
    status.canonical_reason().unwrap_or("An answer")
}
