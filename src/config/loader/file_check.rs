//! What is refused in a settings file, although it is valid YAML.

use std::collections::BTreeMap;

use serde_json::Value;

use crate::config::loader::error::Mistake;
use crate::config::loader::merge::SAME_KEY;
use crate::config::loader::names::{Path, child, env_form};
use crate::config::loader::nearest::{nearest_first, slips};
use crate::config::loader::probe::Node;
use crate::config::loader::report::Report;
use crate::config::loader::schema::Schema;
use crate::config::loader::tree::{Kind, Leaves, Origin, lookup};
use crate::config::loader::yaml::YamlFile;
use crate::config::secrets::{holds_secret, is_secret_key};

/// Checks what one file may not hold: unknown keys and, in production, secrets.
pub(crate) struct FileCheck<'a> {
    pub(crate) prefix: &'a str,
    pub(crate) is_production: bool,
    pub(crate) schema: &'a Schema,
    pub(crate) leaves: &'a Leaves,
    pub(crate) file: &'a YamlFile,
    pub(crate) tree: &'a Value,
}

impl FileCheck<'_> {
    pub(crate) fn run(&self, report: &mut Report) {
        self.check(&[], report);
    }

    fn check(&self, path: &[String], report: &mut Report) {
        match lookup(self.tree, path) {
            Some(Value::Object(section)) => {
                let allowed = self.schema.keys(path);
                let is_known = |key: &&String| {
                    let allowed = allowed.as_ref();
                    allowed.is_none_or(|allowed| allowed.contains(&key.as_str()))
                };
                self.check_forms(path, section.keys().filter(is_known), report);
                for key in section.keys() {
                    let path = child(path, key);
                    match &allowed {
                        Some(allowed) if !allowed.contains(&key.as_str()) => {
                            let mistake = self.unknown(&path, key, allowed);
                            report.add(path, mistake);
                        }
                        _ => self.check(&path, report),
                    }
                }
            }
            Some(Value::Array(items)) => {
                for number in 0..items.len() {
                    self.check(&child(path, &number.to_string()), report);
                }
            }
            Some(value) if self.is_production && self.is_secret(path, value) => {
                let mistake = Mistake::SecretInFile {
                    key: path.join("."),
                    place: self.locate(path, value),
                    variable: self.schema.variable(self.prefix, path),
                };
                // Not with its place: the value is read all the same, and the section around it can
                // have a mistake of its own, such as a name that no variable reaches.
                report.mistakes.push(mistake);
            }
            _ => {}
        }
    }

    /// Finds keys that are there twice, in different forms.
    fn check_forms<'k>(
        &self,
        path: &[String],
        keys: impl Iterator<Item = &'k String>,
        report: &mut Report,
    ) {
        let mut seen: BTreeMap<String, Path> = BTreeMap::new();
        for key in keys {
            let here = child(path, key);
            let Some(first) = seen.insert(self.schema.form(path, key), here.clone()) else {
                continue;
            };
            let place = |path: &Path| {
                let node = lookup(self.tree, path).unwrap_or(&Value::Null);
                self.locate(path, node)
            };
            let mut sources = vec![place(&first), place(&here)];
            sources.sort_unstable();
            sources.dedup();
            let mistake = Mistake::Invalid {
                key: here.join("."),
                sources,
                reason: SAME_KEY.into(),
            };
            report.add(here, mistake);
        }
    }

    fn unknown(&self, path: &Path, key: &str, allowed: &[&str]) -> Mistake {
        let mut allowed = allowed.to_vec();
        allowed.sort_unstable();
        let compared = allowed
            .iter()
            .map(|name| (name.to_string(), slips(&env_form(key), &env_form(name))));
        let node = lookup(self.tree, path).unwrap_or(&Value::Null);
        Mistake::UnknownKey {
            key: path.join("."),
            place: self.locate(path, node),
            allowed: nearest_first(compared.collect()),
        }
    }

    fn is_secret(&self, path: &[String], value: &Value) -> bool {
        let Some(leaf) = self.leaves.get(value) else {
            return false;
        };
        if leaf.text.is_empty() || matches!(leaf.kind, Kind::Null | Kind::Bool(_)) {
            return false;
        }
        holds_secret(&leaf.text) || self.has_secret_name(path)
    }

    /// Goes by the setting's name. The items of a list or map are called what it is called.
    fn has_secret_name(&self, path: &[String]) -> bool {
        let Some((key, parent)) = path.split_last() else {
            return false;
        };
        let is_collection = matches!(lookup(self.tree, parent), Some(Value::Array(_)))
            || self.schema.at(parent) == Node::Map;
        is_secret_key(key) || (is_collection && self.has_secret_name(parent))
    }

    fn locate(&self, path: &[String], node: &Value) -> String {
        // An alias may have moved the setting, so its own record is the second choice.
        let place = self.file.locate(path).or_else(|| {
            let below = self.leaves.below(node);
            below.into_iter().find_map(|leaf| match &leaf.origin {
                Origin::File(_, original) => self.file.locate(original),
                _ => None,
            })
        });
        place.unwrap_or_else(|| self.file.name())
    }
}
