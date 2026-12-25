//! Following a name through imports and re-exports to what it stands for.

use std::collections::{BTreeSet, HashMap};

use super::parse::{GLOB, Tree, Use, UseKind};
use super::{Module, Workspace};

/// A module of the workspace.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) struct Place {
    pub(super) krate: usize,
    pub(super) tree: usize,
    pub(super) module: usize,
}

/// What a name stands for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Found {
    /// Something in a module, or with an empty `rest` the module itself.
    Here { place: Place, rest: Vec<String> },
    /// Something in another crate.
    Outside {
        krate: String,
        member: Option<usize>,
        rest: Vec<String>,
    },
}

pub(super) struct Resolver<'a> {
    pub(super) ws: &'a Workspace,
    /// Stop at the edge of these crates. Other members are looked into, to see what they
    /// re-export. `None` stops at every other crate.
    pub(super) stop_at: Option<&'a [usize]>,
    /// The modules that each module imports everything from.
    pub(super) globs: HashMap<Place, Vec<Place>>,
}

/// The lookups that led to the current one, so that circular imports end.
pub(super) type Open = Vec<(Place, Vec<String>)>;

impl<'a> Resolver<'a> {
    pub(super) fn new(ws: &'a Workspace, stop_at: Option<&'a [usize]>) -> Self {
        let mut resolver = Self {
            ws,
            stop_at,
            globs: HashMap::new(),
        };
        // `use a::*; use b::*;` can find `b` in `a`, so repeat until nothing is added.
        while resolver.add_globs() {}
        resolver
    }

    fn add_globs(&mut self) -> bool {
        let mut added = Vec::new();
        for krate in 0..self.ws.crates.len() {
            for (from, module) in places(self.ws, krate) {
                let known = self.globs.get(&from);
                for glob in &module.scope.globs {
                    for source in self.name(from, glob, None, &mut Open::new()) {
                        if let Found::Here { place, rest } = source
                            && rest.is_empty()
                            && known.is_none_or(|known| !known.contains(&place))
                            && !added.contains(&(from, place))
                        {
                            added.push((from, place));
                        }
                    }
                }
            }
        }
        for (from, place) in &added {
            self.globs.entry(*from).or_default().push(*place);
        }
        !added.is_empty()
    }

    /// Everything a use can stand for. There is more than one answer if the name depends
    /// on the build, or has different meanings in different functions.
    pub(super) fn resolve(&self, from: Place, used: &Use) -> Vec<Found> {
        let mut found = self.name(from, &used.name, None, &mut Open::new());
        for one in &mut found {
            if used.kind == UseKind::Glob {
                let (Found::Here { rest, .. } | Found::Outside { rest, .. }) = one;
                rest.push(GLOB.to_string());
            }
        }
        if used.kind == UseKind::Path && used.name.segments.len() == 1 {
            // A lone name that matches a module or crate is a variable.
            found.retain(|one| {
                let (Found::Here { rest, .. } | Found::Outside { rest, .. }) = one;
                !rest.is_empty()
            });
        }
        let mut unique = Vec::new();
        for one in found {
            if !unique.contains(&one) {
                unique.push(one);
            }
        }
        unique
    }
}

/// Every module of a crate, and where it is.
pub(super) fn places(ws: &Workspace, krate: usize) -> impl Iterator<Item = (Place, &Module)> {
    let trees = ws.crates[krate].trees.iter().enumerate();
    trees.flat_map(move |(tree, Tree { modules, .. })| {
        modules.iter().enumerate().map(move |(module, found)| {
            let place = Place {
                krate,
                tree,
                module,
            };
            (place, found)
        })
    })
}

/// Work out [`Module::references`] for every module.
pub(super) fn fill_references(ws: &Workspace) {
    let resolver = Resolver::new(ws, None);
    for krate in 0..ws.crates.len() {
        for (place, module) in places(ws, krate) {
            let uses = module.scope.uses.iter();
            let found = uses.flat_map(|used| resolver.resolve(place, used));
            let texts: BTreeSet<String> = found.map(|one| text(ws, one)).collect();
            // Set once, just after loading.
            let _ = module.references.set(texts);
        }
    }
}

fn text(ws: &Workspace, found: Found) -> String {
    let mut path = Vec::new();
    match found {
        Found::Here { place, rest } => {
            path.push("crate".to_string());
            let tree = &ws.crates[place.krate].trees[place.tree];
            path.extend(tree.modules[place.module].path.iter().cloned());
            path.extend(rest);
        }
        Found::Outside { krate, rest, .. } => {
            path.push(krate);
            path.extend(rest);
        }
    }
    path.join("::")
}
