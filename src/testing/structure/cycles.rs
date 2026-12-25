//! Finding modules that depend on each other in a circle.

use std::collections::{BTreeMap, BTreeSet};

use super::checks::Findings;
use super::resolve::{Found, Resolver, places};
use super::{Crates, Finding};

impl Crates<'_> {
    /// Dependencies that form a cycle between the direct children of `module`, or of the
    /// crate root if it is empty. Each is written like `cart -> auth`, and removing the right
    /// one breaks the cycle. A crate without the module is a finding.
    pub fn cycles(&self, module: &str) -> Vec<Finding> {
        let parent: Vec<&str> = module.split("::").filter(|s| !s.is_empty()).collect();
        let child_of_parent = |path: &[String]| {
            let below = path.len() > parent.len() && path.iter().zip(&parent).all(|(a, b)| a == b);
            below.then(|| path[parent.len()].clone())
        };
        let resolver = Resolver::new(self.ws, None);
        let mut findings = self.each(|krate, found| {
            if !krate.modules().any(|candidate| candidate.path() == module) {
                found.add(&format!("no module {module}"), &krate.manifest);
            }
        });
        for &index in &self.members {
            let krate = &self.ws.crates[index];
            let mut found = Findings::new(krate);
            for tree in 0..krate.trees.len() {
                let mut edges: BTreeMap<String, BTreeMap<String, &str>> = BTreeMap::new();
                for (place, module) in places(self.ws, index).filter(|(p, _)| p.tree == tree) {
                    let Some(from) = child_of_parent(&module.path) else {
                        continue;
                    };
                    found.unknown(module);
                    for used in &module.scope.uses {
                        for one in resolver.resolve(place, used) {
                            let Found::Here { place: to, .. } = one else {
                                continue;
                            };
                            let target = &krate.trees[to.tree].modules[to.module];
                            match child_of_parent(&target.path) {
                                Some(to_name) if to.tree == tree && to_name != from => {
                                    let targets = edges.entry(from.clone()).or_default();
                                    targets.entry(to_name).or_insert(&module.file);
                                }
                                _ => {}
                            }
                        }
                    }
                }
                for (from, targets) in &edges {
                    for (to, file) in targets {
                        if reaches(&edges, to, from) {
                            found.add(&format!("{from} -> {to}"), file);
                        }
                    }
                }
            }
            findings.extend(found.list);
        }
        findings
    }
}

fn reaches(edges: &BTreeMap<String, BTreeMap<String, &str>>, from: &str, to: &str) -> bool {
    let mut seen = BTreeSet::new();
    let mut next = vec![from];
    while let Some(at) = next.pop() {
        if at == to {
            return true;
        }
        if seen.insert(at) {
            next.extend(
                edges
                    .get(at)
                    .into_iter()
                    .flat_map(BTreeMap::keys)
                    .map(String::as_str),
            );
        }
    }
    false
}
