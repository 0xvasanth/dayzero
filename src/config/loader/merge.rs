//! Putting one source over another, also where the two write one key in different ways.

use serde_json::{Map, Value};

use crate::config::loader::names::{Path, child, env_form};
use crate::config::loader::probe::Node;
use crate::config::loader::schema::{Schema, dayzero_setting};

/// The maps of dayzero whose keys have several forms, by section and field, and what `_` stands for
/// in them. Capital and small letters are the same there.
const FORMS: [(&str, &str, &str); 2] = [("server", "headers", "-"), ("kafka", "options", ".")];

/// Why a source cannot hold one key in two forms.
pub(crate) const SAME_KEY: &str =
    "these mean the same key, written in two ways, so only one of them can be set";

/// What is put over the sources before it.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Above {
    File,
    /// It cannot spell every key: `FREE_PLAN` also stands for `free-plan`.
    Variables,
}

impl Schema {
    /// Puts one source over another, setting by setting. A list takes the place of a whole list.
    /// `path` is where the two stand.
    pub(crate) fn merge(&self, path: &[String], below: Value, above: Value, kind: Above) -> Value {
        let (mut below, above) = match (below, above) {
            (Value::Object(below), Value::Object(above)) => (below, above),
            (_, above) => return above,
        };
        for (key, value) in above {
            let (old, new) = self.same_key(path, &below, key, kind);
            let known = below.remove(&old).unwrap_or(Value::Null);
            let merged = self.merge(&child(path, &new), known, value, kind);
            below.insert(new, merged);
        }
        Value::Object(below)
    }

    /// The key in `below` that means the same as `key`, and the one of the two that stays.
    fn same_key(
        &self,
        path: &[String],
        below: &Map<String, Value>,
        key: String,
        kind: Above,
    ) -> (String, String) {
        if below.contains_key(&key) {
            return (key.clone(), key);
        }
        let form = self.form(path, &key);
        if let Some(known) = below.keys().find(|known| self.form(path, known) == form) {
            return (known.clone(), key);
        }
        if kind == Above::Variables {
            let is_meant =
                |known: &&String| spells(&key, known) && self.accepts(&child(path, known));
            let mut meant = below.keys().filter(is_meant);
            // The app looks for its own spelling.
            if let (Some(known), None) = (meant.next(), meant.next()) {
                return (known.clone(), known.clone());
            }
        }
        (key.clone(), key)
    }

    /// The same text for every form of one key at `path`. Only the app knows what the keys in a map
    /// of its own mean, so there each form is another key.
    pub(crate) fn form(&self, path: &[String], key: &str) -> String {
        if let Some(separator) = self.separator(path) {
            return key.trim().to_ascii_lowercase().replace('_', separator);
        }
        match self.with_hidden(path) {
            Node::Struct(_) => env_form(key),
            _ => key.to_owned(),
        }
    }

    /// The same path for every form of its keys.
    pub(crate) fn forms(&self, path: &[String]) -> Path {
        let keys = path.iter().enumerate();
        keys.map(|(at, key)| self.form(&path[..at], key)).collect()
    }

    /// What `_` stands for in the keys of the map at `path`, if they have several forms. The
    /// section around it can stand anywhere, so it is known by its fields.
    fn separator(&self, path: &[String]) -> Option<&'static str> {
        let (map, section) = path.split_last()?;
        let is_it = |(known, field, _): &&(&str, &str, &str)| {
            field == map && self.with_hidden(section) == dayzero_setting(&[known.to_string()])
        };
        FORMS.iter().find(is_it).map(|(.., separator)| *separator)
    }
}

/// Whether a variable that ends in `name` can mean `key`. It has `_` for every other character, and
/// perhaps between the words of `freePlan`.
fn spells(name: &str, key: &str) -> bool {
    let plain = key
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { '_' });
    name == plain.collect::<String>().to_lowercase() || name == env_form(key).to_lowercase()
}
