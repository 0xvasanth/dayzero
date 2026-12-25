//! Which settings a type has, and which of them a variable name means.

use crate::config::Config;
use crate::config::loader::names::{Path, child, env_form, joined};
use crate::config::loader::nearest::{nearest_first, slips};
use crate::config::loader::probe::{Node, probe};

/// Says what a type expects at a path.
pub(crate) type Probe = fn(&[String]) -> Node;

/// What dayzero's own sections expect at `path`. Stands in for an app type wherever that
/// type hides its fields behind `#[serde(flatten)]`.
pub(crate) fn dayzero_setting(path: &[String]) -> Node {
    probe::<Config>(path)
}

/// The settings that can be loaded: those of one type, and the app's own sections.
pub(crate) struct Schema {
    probe: Probe,
    own: Vec<(&'static str, Probe)>,
}

impl Schema {
    pub(crate) fn new(probe: Probe, own: Vec<(&'static str, Probe)>) -> Self {
        Self { probe, own }
    }

    /// What the type expects at `path`.
    pub(crate) fn at(&self, path: &[String]) -> Node {
        let own = path.split_first().and_then(|(section, rest)| {
            let (_, probe) = self.own.iter().find(|(name, _)| name == section)?;
            Some(probe(rest))
        });
        own.unwrap_or_else(|| (self.probe)(path))
    }

    /// The keys that are allowed at `path`, or `None` if they cannot be listed.
    pub(crate) fn keys(&self, path: &[String]) -> Option<Vec<&'static str>> {
        let Node::Struct(fields) = self.at(path) else {
            return None;
        };
        let mut keys = fields.to_vec();
        if path.is_empty() {
            keys.extend(self.own.iter().map(|(name, _)| name));
        }
        Some(keys)
    }

    /// Whether a value can be put at `path`. True when the type hides the answer.
    pub(crate) fn accepts(&self, path: &[String]) -> bool {
        self.at(path) != Node::Absent
    }

    /// Whether `path` holds other settings rather than a value.
    pub(crate) fn is_section(&self, path: &[String]) -> bool {
        matches!(self.at(path), Node::Struct(_) | Node::Flatten | Node::Map)
    }

    /// Settings under `base` that `name`, a single-underscore name, can mean.
    pub(crate) fn single(&self, base: &[String], name: &str) -> Vec<Path> {
        let mut found = Vec::new();
        self.search(base, name, &mut found);
        found
    }

    /// The setting that `name`, with `__` between keys, means under `base`.
    pub(crate) fn double(&self, base: &[String], name: &str) -> Option<Path> {
        let mut path = base.to_vec();
        for part in name.split("__") {
            if part.is_empty() {
                return None;
            }
            let key = match self.at(&path) {
                Node::Struct(_) => {
                    let keys = self.keys(&path)?;
                    keys.iter().find(|key| env_form(key) == part)?.to_string()
                }
                Node::Map | Node::Flatten | Node::Any => part.to_lowercase(),
                Node::Text | Node::Bool | Node::Scalar | Node::Absent => return None,
            };
            path.push(key);
        }
        is_value(self.at(&path)).then_some(path)
    }

    /// The variable for the setting at `path`: with single underscores if that is clear. The
    /// item of a list has none of its own, so it gets the one for the list.
    pub(crate) fn variable(&self, prefix: &str, path: &[String]) -> Option<String> {
        let is_it = |found: &Path| self.forms(found) == self.forms(path);
        let single = joined(path, "_");
        if matches!(&*self.single(&[], &single), [found] if is_it(found)) {
            return Some(format!("{prefix}_{single}"));
        }
        let double = joined(path, "__");
        let found = self.double(&[], &double);
        if found.is_some_and(|found| is_it(&found)) {
            return Some(format!("{prefix}__{double}"));
        }
        let (last, list) = path.split_last()?;
        last.parse::<usize>().ok()?;
        self.variable(prefix, list)
    }

    /// The variable names that are allowed where `name` went wrong, the most similar first.
    /// `name` comes without the prefix, and has `separator` between its keys.
    pub(crate) fn alternatives(&self, prefix: &str, name: &str, separator: &str) -> Vec<String> {
        let (path, wrong) = self.closest_section(name, separator);
        let mut keys = self.keys(&path).unwrap_or_default();
        keys.sort_unstable();
        let words = wrong.split(separator).collect::<Vec<_>>();
        let choices = keys.iter().map(|key| {
            let (path, form) = (child(&path, key), env_form(key));
            let full = format!("{prefix}{separator}{}", joined(&path, separator));
            if !self.is_section(&path) {
                return (full, slips(&wrong, &form));
            }
            // Only the start of the name can be the section.
            let length = form.split(separator).count().min(words.len());
            let start = words[..length].join(separator);
            (format!("{full}{separator}*"), slips(&start, &form))
        });
        nearest_first(choices.collect())
    }

    /// The innermost section that the start of `name` spells correctly, and the rest.
    fn closest_section(&self, name: &str, separator: &str) -> (Path, String) {
        let (mut path, mut rest) = (Path::new(), name.to_uppercase());
        loop {
            let next = match self.at(&path) {
                Node::Struct(_) => self
                    .keys(&path)
                    .unwrap_or_default()
                    .into_iter()
                    .filter_map(|key| {
                        Some((key.to_string(), after(&rest, &env_form(key), separator)?))
                    })
                    .filter(|(key, _)| self.is_section(&child(&path, key)))
                    .min_by_key(|(_, rest)| rest.len()),
                Node::Map => rest
                    .split_once(separator)
                    .map(|(key, rest)| (key.to_lowercase(), rest.to_string())),
                _ => None,
            };
            let Some((key, shorter)) = next else {
                return (path, rest);
            };
            path.push(key);
            rest = shorter;
        }
    }

    fn search(&self, path: &[String], name: &str, found: &mut Vec<Path>) {
        let node = self.with_hidden(path);
        match node {
            Node::Struct(fields) => {
                let mut seen = Vec::new();
                for field in self.keys(path).unwrap_or_else(|| fields.to_vec()) {
                    let form = env_form(field);
                    // Two spellings of one field, such as a serde alias.
                    if seen.contains(&form) {
                        continue;
                    }
                    let child = child(path, field);
                    if form == name {
                        if is_value(self.with_hidden(&child)) {
                            found.push(child);
                        }
                    } else if let Some(rest) = name
                        .strip_prefix(&form)
                        .and_then(|rest| rest.strip_prefix('_'))
                    {
                        self.search(&child, rest, found);
                    }
                    seen.push(form);
                }
            }
            Node::Map | Node::Flatten => {
                for (at, _) in name.match_indices('_') {
                    let (key, rest) = (&name[..at], &name[at + 1..]);
                    if !key.is_empty() && !rest.is_empty() {
                        self.search(&child(path, &key.to_lowercase()), rest, found);
                    }
                }
                let whole = child(path, &name.to_lowercase());
                let kind = self.with_hidden(&whole);
                // An unlisted key of a flattened struct may not exist, and serde
                // would ignore it without a word.
                if is_value(kind) && !(node == Node::Flatten && kind == Node::Any) {
                    found.push(whole);
                }
            }
            Node::Text | Node::Bool | Node::Scalar | Node::Any | Node::Absent => {}
        }
    }

    /// Like `at`, but fills in what a flattened type hides from dayzero's own sections.
    pub(crate) fn with_hidden(&self, path: &[String]) -> Node {
        let node = self.at(path);
        if node != Node::Any {
            return node;
        }
        if path.is_empty() {
            return Node::Flatten;
        }
        let hidden = (0..path.len()).any(|end| match self.at(&path[..end]) {
            Node::Flatten => true,
            Node::Any => end == 0,
            _ => false,
        });
        match dayzero_setting(path) {
            known if hidden && known != Node::Absent => known,
            _ => Node::Any,
        }
    }
}

/// What is left of `name` after a section, or `None` if it does not start with it.
fn after(name: &str, section: &str, separator: &str) -> Option<String> {
    let rest = name.strip_prefix(section)?;
    if rest.is_empty() {
        return Some(String::new());
    }
    rest.strip_prefix(separator).map(str::to_string)
}

/// Whether one variable can supply the node, as opposed to a section.
fn is_value(node: Node) -> bool {
    matches!(node, Node::Text | Node::Bool | Node::Scalar | Node::Any)
}
