//! Old names that keep working.

use serde_json::Value;

use crate::config::loader::error::Mistake;
use crate::config::loader::names::{Path, well_known};
use crate::config::loader::options::Loader;
use crate::config::loader::schema::Schema;
use crate::config::loader::tree::rename;

pub(crate) enum Old {
    Variable(String),
    Key(Path),
}

pub(crate) struct Alias {
    pub(crate) old: Old,
    pub(crate) new: Path,
}

impl Loader {
    /// Finds the setting behind each alias.
    pub(crate) fn resolve_aliases(&self, schema: &Schema) -> Vec<Result<Alias, Mistake>> {
        self.aliases
            .iter()
            .map(|(old, new)| {
                let path = self
                    .alias_target(new, schema)
                    .filter(|path| schema.accepts(path));
                let new = path.ok_or_else(|| {
                    Mistake::Setup(format!(
                        "alias `{old}` points to `{new}`, which is not a setting"
                    ))
                })?;
                let old = if is_variable(old) {
                    Old::Variable(old.clone())
                } else {
                    Old::Key(keys(old))
                };
                Ok(Alias { old, new })
            })
            .collect()
    }

    fn alias_target(&self, new: &str, schema: &Schema) -> Option<Path> {
        if !is_variable(new) {
            return Some(keys(new));
        }
        match self.split(new) {
            Some(("__", rest)) => schema.double(&[], rest),
            Some((_, rest)) => match schema.single(&[], rest).as_slice() {
                [path] => Some(path.clone()),
                _ => None,
            },
            None => well_known(new),
        }
    }
}

/// Moves what a settings file has under old keys to the new ones.
pub(crate) fn rename_keys(tree: &mut Value, aliases: &[Alias], schema: &Schema) {
    for alias in aliases {
        if let Old::Key(old) = &alias.old {
            rename(tree, old, &alias.new, schema);
        }
    }
}

/// Variable names are in capitals; anything else is a key path.
fn is_variable(name: &str) -> bool {
    name.chars()
        .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
}

fn keys(path: &str) -> Path {
    path.split('.').map(str::to_string).collect()
}
