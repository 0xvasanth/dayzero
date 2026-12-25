//! The ready-made checks.

use std::collections::BTreeSet;

use syn::Item;

use super::exports::{describe_call, describe_mod, exported, exported_macro};
use super::parse::UseKind;
use super::pattern::is_allowed;
use super::resolve::{Found, Place, Resolver, places};
use super::{Crate, Crates, Finding, Module};

impl Crates<'_> {
    /// Crates whose name is not in `allowed`. This stops someone from giving a crate a role
    /// with fewer rules.
    pub fn names(&self, allowed: &[&str]) -> Vec<Finding> {
        self.iter()
            .filter(|krate| !is_allowed(&krate.name, allowed, &krate.name))
            .map(|krate| Finding::new(format!("{}: extra crate", krate.name), &krate.manifest))
            .collect()
    }

    /// Modules that the root files declare and `allowed` does not have, written like
    /// `mod routes`. A module with its body in place is `mod routes (inline)`, and one with
    /// `#[path]` is `mod routes (path)`. A macro call in a root file is `macro call name`,
    /// because it can declare modules.
    pub fn modules(&self, allowed: &[&str]) -> Vec<Finding> {
        self.each(|krate, found| {
            for root in krate.trees.iter().filter_map(|tree| tree.modules.first()) {
                let names = root.items.iter().filter_map(|item| match item {
                    Item::Mod(module) => Some(describe_mod(module)),
                    Item::Macro(call) if call.ident.is_none() => Some(describe_call(call)),
                    Item::Verbatim(_) => Some("unrecognised item".into()),
                    _ => None,
                });
                found.not_allowed(names, root, allowed);
            }
        })
    }

    /// Public items of one module of each library that `allowed` does not have. `module` is
    /// a path such as `api`, or empty for `lib.rs`. A crate without the module is a finding.
    ///
    /// Items are written like `pub fn build`, `pub mod api` or `pub use api::build`. Macro
    /// calls count, because they can create public items. For `lib.rs`, so does every
    /// `#[macro_export]` in the crate.
    pub fn exports(&self, module: &str, allowed: &[&str]) -> Vec<Finding> {
        self.each(|krate, found| {
            let Some(lib) = krate.lib() else {
                return found.add("no library", &krate.manifest);
            };
            let modules: Vec<_> = lib.modules.iter().filter(|m| m.path() == module).collect();
            if modules.is_empty() {
                return found.add(&format!("no module {module}"), &krate.manifest);
            }
            for module in modules {
                let names = module.items.iter().flat_map(exported);
                found.not_allowed(names, module, allowed);
            }
            if module.is_empty() {
                for module in &lib.modules {
                    let names = module.items.iter().filter_map(exported_macro);
                    found.not_allowed(names, module, allowed);
                }
            }
        })
    }

    /// Places where these crates reach into `others` further than `allowed`. An entry is a
    /// path inside the other crate, such as `api::**`, and its `{Crate}` is that crate.
    ///
    /// Imports, renames, and re-exports by crates in between are followed. Naming another
    /// crate as a whole is fine unless it is re-exported, since what is used through it is
    /// checked.
    pub fn foreign(&self, others: &Crates<'_>, allowed: &[&str]) -> Vec<Finding> {
        let resolver = Resolver::new(self.ws, Some(&others.members));
        self.each_place(|place, module, found| {
            for used in &module.scope.uses {
                for one in resolver.resolve(place, used) {
                    let Found::Outside {
                        krate,
                        member: Some(member),
                        rest,
                    } = one
                    else {
                        continue;
                    };
                    if member == place.krate || !others.members.contains(&member) {
                        continue;
                    }
                    let path = rest.join("::");
                    if path.is_empty() {
                        if used.kind == UseKind::Export {
                            found.add(&format!("pub use {krate}"), &module.file);
                        }
                    } else if !is_allowed(&path, allowed, &self.ws.crates[member].name) {
                        found.add(&format!("{krate}::{path}"), &module.file);
                    }
                }
            }
        })
    }

    /// Crates without `[lints] workspace = true`, which do not get the workspace's lints.
    pub fn lints(&self) -> Vec<Finding> {
        self.each(|krate, found| {
            if !krate.inherits_lints {
                found.add("missing [lints] workspace = true", &krate.manifest);
            }
        })
    }

    pub(super) fn each(&self, check: impl Fn(&Crate, &mut Findings<'_>)) -> Vec<Finding> {
        let mut all = Vec::new();
        for krate in self.iter() {
            let mut found = Findings::new(krate);
            check(krate, &mut found);
            all.extend(found.list);
        }
        all
    }

    /// Check every module, and report code that could not be followed.
    fn each_place(&self, check: impl Fn(Place, &Module, &mut Findings<'_>)) -> Vec<Finding> {
        let mut all = Vec::new();
        for &index in &self.members {
            let mut found = Findings::new(&self.ws.crates[index]);
            for (place, module) in places(self.ws, index) {
                found.unknown(module);
                check(place, module, &mut found);
            }
            all.extend(found.list);
        }
        all
    }
}

/// The findings for one crate, each reported once.
pub(super) struct Findings<'a> {
    krate: &'a Crate,
    seen: BTreeSet<String>,
    pub(super) list: Vec<Finding>,
}

impl<'a> Findings<'a> {
    pub(super) fn new(krate: &'a Crate) -> Self {
        Self {
            krate,
            seen: BTreeSet::new(),
            list: Vec::new(),
        }
    }

    pub(super) fn add(&mut self, what: &str, at: &str) {
        let id = format!("{}: {what}", self.krate.name);
        if self.seen.insert(id.clone()) {
            self.list.push(Finding::new(id, at));
        }
    }

    fn not_allowed(
        &mut self,
        names: impl Iterator<Item = String>,
        module: &Module,
        allowed: &[&str],
    ) {
        for name in names.filter(|name| !is_allowed(name, allowed, &self.krate.name)) {
            self.add(&name, &module.file);
        }
    }

    pub(super) fn unknown(&mut self, module: &Module) {
        for what in &module.scope.unknown {
            self.add(&format!("cannot follow {what}"), &module.file);
        }
    }
}
