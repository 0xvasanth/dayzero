//! The sections that an app adds to dayzero's.

use std::any::TypeId;

use serde::de::DeserializeOwned;

use crate::config::OwnSections;
use crate::config::loader::error::Mistake;
use crate::config::loader::options::Loader;
use crate::config::loader::probe::{Node, probe};
use crate::config::loader::read::Reader;
use crate::config::loader::schema::{Probe, dayzero_setting};

/// A section of the app's own, and how to read it.
#[derive(Clone)]
pub(crate) struct OwnSection {
    pub(crate) name: &'static str,
    pub(crate) probe: Probe,
    pub(crate) read: fn(&'static str, &mut Reader<'_>, &mut OwnSections),
    kind: TypeId,
}

impl OwnSection {
    pub(crate) fn new<T>(name: &'static str) -> Self
    where
        T: DeserializeOwned + Clone + Send + Sync + 'static,
    {
        Self {
            name,
            probe: probe::<T>,
            read: |name, reader, own| {
                if let Some(section) = reader.read::<T>(&[name.to_string()]) {
                    own.insert(name, section);
                }
            },
            kind: TypeId::of::<T>(),
        }
    }
}

impl Loader {
    /// What is wrong with the calls on this loader, whatever the settings are.
    pub(crate) fn setup_mistakes(&self) -> Vec<Mistake> {
        let mut mistakes = Vec::new();
        if self.prefix.is_empty() {
            mistakes.push("the prefix is empty".to_string());
        }
        for (at, own) in self.sections.iter().enumerate() {
            let name = own.name;
            let is_plain = name.starts_with(|c: char| c.is_ascii_lowercase())
                && name
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_');
            if !is_plain {
                mistakes.push(format!(
                    "the section name `{name}` may have only small letters, digits and `_`"
                ));
            }
            if dayzero_setting(&[name.to_string()]) != Node::Absent {
                mistakes.push(format!(
                    "the section `{name}` belongs to dayzero, so the app's own needs another name"
                ));
            }
            for earlier in &self.sections[..at] {
                if earlier.name == name {
                    mistakes.push(format!("the section `{name}` is added twice"));
                } else if earlier.kind == own.kind {
                    mistakes.push(format!(
                        "the sections `{}` and `{name}` have the same type, so they could not be \
                         told apart: give each its own",
                        earlier.name
                    ));
                }
            }
        }
        mistakes.into_iter().map(Mistake::Setup).collect()
    }
}
