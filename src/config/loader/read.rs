//! Building a type from the merged tree, and finding every mistake on the way.
//!
//! serde stops at the first mistake. So each one is noted and taken out of the tree, and
//! reading starts again, until nothing is left to complain about.

use std::collections::{BTreeMap, BTreeSet};

use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::config::loader::error::Mistake;
use crate::config::loader::fault::Problem;
use crate::config::loader::names::Path;
use crate::config::loader::report::Report;
use crate::config::loader::schema::Schema;
use crate::config::loader::setting::Setting;
use crate::config::loader::tree::{Kind, Leaf, Leaves, Origin, empty, lookup, remove, replace};
use crate::config::loader::yaml::YamlFile;

/// Values that most types accept, tried in this order where a required one is missing.
const PLACEHOLDERS: [&str; 2] = ["1", "http://x"];

/// Everything that was read, on its way into the app's types.
pub(crate) struct Reader<'a> {
    pub(crate) tree: Value,
    pub(crate) leaves: Leaves,
    pub(crate) files: &'a [YamlFile],
    pub(crate) schema: &'a Schema,
    pub(crate) report: Report,
    /// Says how to supply a missing setting.
    pub(crate) hint: &'a dyn Fn(&[String]) -> String,
}

impl Reader<'_> {
    /// Reads the section at `base` into a `T`. The report holds what was wrong; only if it
    /// stays empty is the result what the settings say.
    pub(crate) fn read<T: DeserializeOwned>(&mut self, base: &[String]) -> Option<T> {
        if lookup(&self.tree, base).is_none() {
            replace(&mut self.tree, base, empty());
        }
        let mut tries = BTreeMap::new();
        let mut missing_sections = BTreeSet::new();
        let built = loop {
            let setting = Setting {
                node: lookup(&self.tree, base)?,
                path: base,
                leaves: &self.leaves,
            };
            let fault = match T::deserialize(setting) {
                Ok(value) => break Some(value),
                Err(fault) => fault,
            };
            let mut path = fault.path.unwrap_or_else(|| base.to_vec());
            match fault.problem {
                Problem::Missing(field) => {
                    path.push(field.into());
                    // What is missing inside the section says more, if anything is.
                    if self.schema.is_section(&path) {
                        missing_sections.insert(path.clone());
                    } else {
                        self.missing(&path);
                    }
                }
                Problem::Invalid(reason) => self.invalid(&path, reason),
            }
            if !self.repair(base, path, &mut tries) {
                break None;
            }
        };
        for path in missing_sections {
            self.missing(&path);
        }
        built
    }

    fn missing(&mut self, path: &[String]) {
        // What a section needs depends on its provider, so without one nothing is known.
        let mut provider = path.to_vec();
        provider.pop();
        provider.push("provider".into());
        let is_known = !self.report.covers(&provider);
        if self.report.incomplete || self.report.covers(path) || !is_known {
            return;
        }
        let mistake = Mistake::Missing {
            key: path.join("."),
            hint: (self.hint)(path),
        };
        self.report.add(path.to_vec(), mistake);
    }

    fn invalid(&mut self, path: &[String], reason: String) {
        if self.report.covers(path) {
            return;
        }
        let key = if path.is_empty() {
            "(top level)".into()
        } else {
            path.join(".")
        };
        let mistake = Mistake::Invalid {
            key,
            sources: self.sources(path),
            reason,
        };
        self.report.add(path.to_vec(), mistake);
    }

    /// The variables, and the files with their lines, that supply what is at `path`.
    fn sources(&self, path: &[String]) -> Vec<String> {
        // An item of a list in a variable has no node of its own.
        let node = (0..=path.len())
            .rev()
            .find_map(|end| lookup(&self.tree, &path[..end]));
        let leaves = node.map(|node| self.leaves.below(node)).unwrap_or_default();
        let mut sources: BTreeSet<String> = leaves
            .into_iter()
            .filter_map(|leaf| match &leaf.origin {
                Origin::Variable(name) => Some(name.clone()),
                Origin::File(number, original) => {
                    let file = &self.files[*number];
                    let place = file.locate(path).or_else(|| file.locate(original));
                    Some(place.unwrap_or_else(|| file.name()))
                }
                Origin::Placeholder => None,
            })
            .collect();
        if sources.is_empty() {
            // An empty section holds no value that knows where it comes from.
            sources.extend(self.files.iter().filter_map(|file| file.locate(path)));
        }
        sources.into_iter().collect()
    }

    /// Changes the tree so that reading gets past the mistake at `path`: first without the
    /// setting, then with a placeholder, and at last the same for the section around it.
    /// Returns false when nothing is left to try.
    fn repair(&mut self, base: &[String], path: Path, tries: &mut BTreeMap<Path, usize>) -> bool {
        let mut path = self.existing(path);
        while path.len() > base.len() {
            let tried = tries.entry(path.clone()).or_insert(0);
            *tried += 1;
            let is_section = self.schema.is_section(&path);
            match *tried {
                1 => remove(&mut self.tree, &path),
                2 if is_section => replace(&mut self.tree, &path, empty()),
                number if !is_section && number - 2 < PLACEHOLDERS.len() => {
                    let leaf = self.leaves.add(Leaf {
                        text: PLACEHOLDERS[number - 2].into(),
                        kind: Kind::Variable,
                        origin: Origin::Placeholder,
                    });
                    replace(&mut self.tree, &path, leaf);
                }
                _ => {
                    path.pop();
                    continue;
                }
            }
            return true;
        }
        false
    }

    /// Cuts off what lies inside a single value: an item of a list in a variable.
    fn existing(&self, mut path: Path) -> Path {
        for end in 0..path.len() {
            if lookup(&self.tree, &path[..end]).is_some_and(|node| {
                let has_text = |leaf: &Leaf| !matches!(leaf.kind, Kind::Null);
                self.leaves.get(node).is_some_and(has_text)
            }) {
                path.truncate(end);
                break;
            }
        }
        path
    }
}
