//! The schemas of all types that the routes name.

use std::collections::BTreeSet;

use schemars::SchemaGenerator;
use schemars::generate::SchemaSettings;
use serde_json::{Map, Value};

use crate::server::routes::openapi::operation::Make;

const PLACE: &str = "#/components/schemas/";

/// A type is not always read in the shape in which it is written: a field with a default can be left
/// out in a request, but is always there in an answer. So each direction has its own schemas.
pub(super) struct Schemas {
    read: SchemaGenerator,
    written: SchemaGenerator,
}

impl Schemas {
    pub fn new() -> Self {
        let mut settings = SchemaSettings::draft2020_12();
        settings.definitions_path = "/components/schemas".into();
        settings.meta_schema = None;
        Self {
            read: settings.clone().for_deserialize().into_generator(),
            written: settings.for_serialize().into_generator(),
        }
    }

    /// What a caller sends.
    pub fn read(&mut self, make: Make) -> Value {
        make(&mut self.read)
    }

    /// What a caller gets.
    pub fn written(&mut self, make: Make) -> Value {
        make(&mut self.written)
    }

    /// What a caller sends as single values: the schema with its fields, and not a link to it.
    pub fn read_fields(&mut self, make: Make) -> Value {
        let schema = make(&mut self.read);
        let name = schema["$ref"]
            .as_str()
            .and_then(|to| to.strip_prefix(PLACE));
        let found = name.and_then(|name| self.read.definitions().get(name));
        found.cloned().unwrap_or(schema)
    }

    /// All schemas by their name. A type with two shapes gets `Input` behind its name for the one
    /// that is read, and `sent` are the places that have to follow.
    pub fn finish<'a>(mut self, sent: impl Iterator<Item = &'a mut Value>) -> Map<String, Value> {
        let read = self.read.take_definitions(true);
        let mut all = self.written.take_definitions(true);
        let names: Vec<_> = two_shapes(&read, &all)
            .into_iter()
            .map(|name| (link(&name), link(&free_name(&name, &read, &all)), name))
            .collect();
        let follow = |value: &mut Value| {
            each_link(value, &mut |to| {
                if let Some((_, new, _)) = names.iter().find(|(old, ..)| old == to) {
                    to.clone_from(new);
                }
            });
        };
        sent.for_each(&follow);
        for (name, mut schema) in read {
            follow(&mut schema);
            let new = names.iter().find(|(.., old)| *old == name);
            let name = new.map_or(name, |(_, new, _)| new[PLACE.len()..].to_owned());
            all.insert(name, schema);
        }
        all
    }
}

fn link(name: &str) -> String {
    format!("{PLACE}{name}")
}

/// The names that stand for different schemas in the two lists, also if only something that they
/// link to is different.
fn two_shapes(read: &Map<String, Value>, written: &Map<String, Value>) -> BTreeSet<String> {
    let both = || read.iter().filter(|(name, _)| written.contains_key(*name));
    let mut found: BTreeSet<_> = both()
        .filter(|(name, schema)| written[*name] != **schema)
        .map(|(name, _)| name.clone())
        .collect();
    loop {
        let before = found.len();
        for (name, schema) in both() {
            let mut follows = false;
            each_link(&mut schema.clone(), &mut |to| {
                follows |= found.contains(to.trim_start_matches(PLACE));
            });
            if follows {
                found.insert(name.clone());
            }
        }
        if found.len() == before {
            return found;
        }
    }
}

/// `NoteInput`, unless the app has a type of that name itself.
fn free_name(name: &str, read: &Map<String, Value>, written: &Map<String, Value>) -> String {
    let mut name = format!("{name}Input");
    while read.contains_key(&name) || written.contains_key(&name) {
        name.push('_');
    }
    name
}

/// Show `see` every link to a schema in `value`.
fn each_link(value: &mut Value, see: &mut impl FnMut(&mut String)) {
    match value {
        Value::Object(fields) => {
            for (key, value) in fields {
                match value {
                    Value::String(to) if key == "$ref" => see(to),
                    value => each_link(value, see),
                }
            }
        }
        Value::Array(list) => list.iter_mut().for_each(|value| each_link(value, see)),
        _ => {}
    }
}
