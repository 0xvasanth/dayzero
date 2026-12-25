//! Looking one name up: in a module, in what it imports, and in other crates.

use super::Crate;
use super::parse::{Name, Scope};
use super::resolve::{Found, Open, Place, Resolver};

/// Crates that every program can name.
const BUILT_IN: &[&str] = &["std", "core", "alloc", "proc_macro", "test"];
/// Imports may pass through this many others. Real code comes nowhere near.
const MAX_STEPS: usize = 64;

impl<'a> Resolver<'a> {
    fn krate(&self, place: Place) -> &'a Crate {
        &self.ws.crates[place.krate]
    }

    fn scope(&self, place: Place) -> &'a Scope {
        &self.krate(place).trees[place.tree].modules[place.module].scope
    }

    /// `without` is a name whose imports do not count, because it is being imported:
    /// `use shop;` does not refer to itself.
    pub(super) fn name(
        &self,
        from: Place,
        name: &Name,
        without: Option<&str>,
        open: &mut Open,
    ) -> Vec<Found> {
        let Some((first, rest)) = name.segments.split_first() else {
            return Vec::new();
        };
        if name.global {
            return self.outside(from, first, rest, true, open);
        }
        match first.as_str() {
            "crate" => self.inside(Place { module: 0, ..from }, rest, open),
            "self" | "super" => self.inside(from, &name.segments, open),
            _ => {
                let (mut found, certain) = self.member(from, &name.segments, without, open);
                if !certain {
                    let is_new = found.is_empty();
                    found.extend(self.outside(from, first, rest, is_new, open));
                }
                found
            }
        }
    }

    /// Follow a path that starts in a module.
    fn inside(&self, mut at: Place, mut path: &[String], open: &mut Open) -> Vec<Found> {
        while let Some((first, rest)) = path.split_first() {
            match first.as_str() {
                "self" => {}
                "super" => match self.scope(at).parent {
                    Some(parent) => at.module = parent,
                    None => return Vec::new(),
                },
                _ => break,
            }
            path = rest;
        }
        let here = Found::Here {
            place: at,
            rest: path.to_vec(),
        };
        if path.is_empty() {
            return vec![here];
        }
        let (found, _) = self.member(at, path, None, open);
        if found.is_empty() { vec![here] } else { found }
    }

    /// Look up the first name of a path in a module. Also returns whether the module
    /// certainly has that name, which hides a crate with the same one.
    fn member(
        &self,
        at: Place,
        path: &[String],
        without: Option<&str>,
        open: &mut Open,
    ) -> (Vec<Found>, bool) {
        let (mut found, certain) = self.own_member(at, path, without, open);
        if !found.is_empty() {
            return (found, certain);
        }
        let sources = |place: &Place| self.globs.get(place).cloned().unwrap_or_default();
        let mut next = sources(&at);
        let mut seen = vec![at];
        while let Some(place) = next.pop() {
            if !seen.contains(&place) {
                seen.push(place);
                found.extend(self.own_member(place, path, None, open).0);
                next.extend(sources(&place));
            }
        }
        (found, certain)
    }

    /// [`member`](Self::member) without what comes from `*` imports.
    fn own_member(
        &self,
        at: Place,
        path: &[String],
        without: Option<&str>,
        open: &mut Open,
    ) -> (Vec<Found>, bool) {
        let mut found = Vec::new();
        let mut certain = false;
        let Some((first, rest)) = path.split_first() else {
            return (found, certain);
        };
        let scope = self.scope(at);
        for (name, child) in &scope.children {
            if name == first {
                certain |= !scope.optional.contains(name);
                let child = Place {
                    module: *child,
                    ..at
                };
                found.extend(self.inside(child, rest, open));
            }
        }
        if scope.types.contains(first) || scope.values.contains(first) {
            certain |= scope.types.contains(first);
            found.push(Found::Here {
                place: at,
                rest: path.to_vec(),
            });
        }
        let imports = scope.bindings.get(first).filter(|_| without != Some(first));
        let step = (at, path.to_vec());
        if open.len() > MAX_STEPS || open.contains(&step) {
            return (found, certain);
        }
        open.push(step);
        for binding in imports.into_iter().flatten() {
            certain |= binding.certain;
            let mut target = binding.target.clone();
            target.segments.extend_from_slice(rest);
            let itself = binding.target.segments.first() == Some(first);
            let without = itself.then_some(first.as_str());
            found.extend(self.name(at, &target, without, open));
        }
        open.pop();
        (found, certain)
    }

    /// A path that starts with the name of a crate. With `guess`, a name that is not a
    /// known dependency is taken to be one if it looks like it.
    fn outside(
        &self,
        from: Place,
        name: &str,
        rest: &[String],
        guess: bool,
        open: &mut Open,
    ) -> Vec<Found> {
        let krate = self.krate(from);
        let is_own_lib = !krate.trees[from.tree].is_lib && krate.lib_name.as_deref() == Some(name);
        if is_own_lib {
            return self.library(from.krate, rest, open);
        }
        // `extern crate shop as s;` in the root file adds `s` to every module.
        let root = Place { module: 0, ..from };
        let renamed = self.scope(root).bindings.get(name).and_then(|bindings| {
            bindings
                .iter()
                .find(|b| b.target.global && b.target.segments.len() == 1)
                .map(|binding| binding.target.segments[0].as_str())
        });
        let name = renamed.unwrap_or(name);
        if let Some(dependency) = krate.dependencies.get(name) {
            if let (Some(member), Some(stop_at)) = (dependency.member, self.stop_at)
                && !stop_at.contains(&member)
            {
                return self.library(member, rest, open);
            }
            return vec![Found::Outside {
                krate: dependency.name.clone(),
                member: dependency.member,
                rest: rest.to_vec(),
            }];
        }
        let looks_like_one = guess && name.starts_with(|c: char| c.is_ascii_lowercase());
        if BUILT_IN.contains(&name) || (looks_like_one && !rest.is_empty()) {
            return vec![Found::Outside {
                krate: name.to_string(),
                member: None,
                rest: rest.to_vec(),
            }];
        }
        Vec::new()
    }

    fn library(&self, krate: usize, rest: &[String], open: &mut Open) -> Vec<Found> {
        let tree = self.ws.crates[krate].trees.iter().position(|t| t.is_lib);
        let Some(tree) = tree else {
            return Vec::new();
        };
        let root = Place {
            krate,
            tree,
            module: 0,
        };
        self.inside(root, rest, open)
    }
}
