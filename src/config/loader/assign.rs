//! Finding the setting that each variable supplies.

use std::cmp::Reverse;
use std::collections::BTreeMap;

use serde_json::Value;

use crate::config::loader::alias::{Alias, Old};
use crate::config::loader::error::Mistake;
use crate::config::loader::merge::SAME_KEY;
use crate::config::loader::names::{Path, is_from_kubernetes, joined, matches, well_known};
use crate::config::loader::options::Loader;
use crate::config::loader::report::Report;
use crate::config::loader::schema::Schema;
use crate::config::loader::tree::{Kind, Leaf, Leaves, Origin, empty, insert, remove};
use crate::config::loader::variables::{SetBy, Variables};

/// How strong a name is, weakest first. A new name beats an old one, and within each a
/// prefixed name beats an unprefixed one.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Rank {
    AliasUnprefixed,
    WellKnown,
    AliasSingle,
    AliasDouble,
    Single,
    Double,
}

const RANKS: usize = Rank::Double as usize + 1;

/// The setting a variable supplies, its rank, and the position of the alias used.
type Target = (Rank, usize, Path);

/// A variable that supplies a setting.
struct Found<'a> {
    name: &'a String,
    /// Two with the same strength cannot both count.
    strength: (Rank, Reverse<usize>, SetBy),
    path: Path,
}

impl Loader {
    /// Splits off the prefix, and says what separates the keys in the rest: `_` or `__`.
    pub(crate) fn split<'n>(&self, name: &'n str) -> Option<(&'static str, &'n str)> {
        let rest = name.strip_prefix(&self.prefix)?.strip_prefix('_')?;
        Some(match rest.strip_prefix('_') {
            Some(rest) => ("__", rest),
            None => ("_", rest),
        })
    }

    /// Builds one tree per rank, weakest first.
    pub(crate) fn variable_trees(
        &self,
        variables: &Variables,
        schema: &Schema,
        aliases: &[Alias],
        leaves: &mut Leaves,
        report: &mut Report,
    ) -> [Value; RANKS] {
        let mut found = Vec::new();
        for (name, by) in variables.names() {
            if self.is_ignored(name) || is_address_of_service(name, variables) {
                continue;
            }
            match self.target(name, schema, aliases) {
                Ok(Some((rank, order, path))) => found.push(Found {
                    name,
                    // The first alias declared goes in last.
                    strength: (rank, Reverse(order), by),
                    path,
                }),
                Ok(None) if *name == self.environment_variable() => {}
                Ok(None) if variables.has(name, |value| is_from_kubernetes(name, value)) => {}
                Ok(None) => {
                    if let Some((separator, rest)) = self.split(name) {
                        report.mistakes.push(Mistake::UnknownVariable {
                            name: name.clone(),
                            allowed: schema.alternatives(&self.prefix, rest, separator),
                        });
                    }
                }
                Err(paths) => {
                    let keys = paths.iter().map(|path| path.join(".")).collect();
                    report.mistakes.push(Mistake::AmbiguousVariable {
                        prefix: self.prefix.clone(),
                        name: name.clone(),
                        keys,
                    });
                    report.places.extend(paths);
                }
            }
        }
        found.sort_by_key(|found| found.strength);

        let mut trees = std::array::from_fn(|_| empty());
        let mut settings = BTreeMap::new();
        for found in found {
            let Found {
                name,
                strength,
                path,
            } = found;
            let rank = strength.0;
            let tree: &mut Value = &mut trees[rank as usize];
            let setting = (rank, schema.forms(&path));
            match settings.insert(setting, (name, strength, path.clone())) {
                Some((other, same, _)) if same == strength => {
                    let mistake = Mistake::Invalid {
                        key: path.join("."),
                        sources: vec![other.clone(), name.clone()],
                        reason: SAME_KEY.into(),
                    };
                    report.add(path, mistake);
                    continue;
                }
                Some((.., weaker)) => remove(tree, &weaker),
                None => {}
            }
            let text = match variables.get(name) {
                Ok(text) => text.unwrap_or_default().to_string(),
                Err(mistake) => {
                    report.add(path, mistake);
                    continue;
                }
            };
            let leaf = leaves.add(Leaf {
                text,
                kind: Kind::Variable,
                origin: Origin::Variable(name.clone()),
            });
            if insert(tree, &path, leaf).is_err() {
                let conflict = Mistake::ConflictingVariable {
                    name: name.clone(),
                    key: path.join("."),
                };
                report.add(path, conflict);
            }
        }
        trees
    }

    /// The setting that `name` supplies. Fails with all candidates if there are several.
    fn target(
        &self,
        name: &str,
        schema: &Schema,
        aliases: &[Alias],
    ) -> Result<Option<Target>, Vec<Path>> {
        let split = self.split(name);
        let alias_rank = match split {
            None => Rank::AliasUnprefixed,
            Some(("__", _)) => Rank::AliasDouble,
            Some(_) => Rank::AliasSingle,
        };
        for (order, alias) in aliases.iter().enumerate() {
            let exact = match (&alias.old, split) {
                (Old::Variable(old), _) => old == name,
                (Old::Key(old), Some((separator, rest))) => joined(old, separator) == rest,
                (Old::Key(_), None) => false,
            };
            if exact {
                return Ok(Some((alias_rank, order, alias.new.clone())));
            }
        }

        let Some((separator, rest)) = split else {
            let path = well_known(name).filter(|path| schema.accepts(path));
            return Ok(path.map(|path| (Rank::WellKnown, 0, path)));
        };
        let find = |base: &[String], rest: &str| {
            if separator == "__" {
                return Ok(schema.double(base, rest));
            }
            let mut paths = schema.single(base, rest);
            if paths.len() > 1 {
                return Err(paths);
            }
            Ok(paths.pop())
        };
        for (order, alias) in aliases.iter().enumerate() {
            let Old::Key(old) = &alias.old else { continue };
            let below = rest
                .strip_prefix(&joined(old, separator))
                .and_then(|rest| rest.strip_prefix(separator));
            if let Some(below) = below
                && let Some(path) = find(&alias.new, below)?
            {
                return Ok(Some((alias_rank, order, path)));
            }
        }
        let rank = if separator == "__" {
            Rank::Double
        } else {
            Rank::Single
        };
        Ok(find(&[], rest)?.map(|path| (rank, 0, path)))
    }

    fn is_ignored(&self, name: &str) -> bool {
        self.ignored.iter().any(|pattern| matches(pattern, name))
    }
}

/// Whether Kubernetes put the address of a service into this variable. Next to a service called
/// `notes-server`, the variable of the setting `server.port` holds something like
/// `tcp://10.0.0.1:80`, unless the container sets it. The host tells it from a real mistake.
fn is_address_of_service(name: &str, variables: &Variables) -> bool {
    name.strip_suffix("_PORT").is_some_and(|service| {
        variables.has(name, |value| value.contains("://"))
            && variables.has(&format!("{service}_SERVICE_HOST"), |_| true)
    })
}
