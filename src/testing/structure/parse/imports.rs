//! The names that a `use` brings in.

use syn::{UseTree, Visibility, ext::IdentExt};

use super::GLOB;

pub(in crate::testing::structure) enum Binds {
    Name(String),
    /// `*`
    All,
    /// `as _`
    Nothing,
}

/// One name that a `use` imports.
pub(in crate::testing::structure) struct Leaf {
    pub(in crate::testing::structure) segments: Vec<String>,
    pub(in crate::testing::structure) binds: Binds,
}

impl Leaf {
    /// As written, with a glob as `<glob>`.
    pub(in crate::testing::structure) fn text(&self) -> String {
        let path = self.segments.join("::");
        let last = self.segments.last().map_or("", String::as_str);
        match &self.binds {
            Binds::All if path.is_empty() => GLOB.to_string(),
            Binds::All => format!("{path}::{GLOB}"),
            Binds::Nothing => format!("{path} as _"),
            Binds::Name(name) if name == last => path,
            Binds::Name(name) => format!("{path} as {name}"),
        }
    }
}

pub(in crate::testing::structure) fn leaves(tree: &UseTree) -> Vec<Leaf> {
    let mut found = Vec::new();
    add_leaves(tree, Vec::new(), &mut found);
    found
}

fn add_leaves(tree: &UseTree, mut before: Vec<String>, found: &mut Vec<Leaf>) {
    let (name, rename) = match tree {
        UseTree::Path(path) => {
            before.push(path.ident.unraw().to_string());
            return add_leaves(&path.tree, before, found);
        }
        UseTree::Group(group) => {
            for tree in &group.items {
                add_leaves(tree, before.clone(), found);
            }
            return;
        }
        UseTree::Glob(_) => {
            return found.push(Leaf {
                segments: before,
                binds: Binds::All,
            });
        }
        UseTree::Name(name) => (name.ident.unraw().to_string(), None),
        UseTree::Rename(rename) => (
            rename.ident.unraw().to_string(),
            Some(rename.rename.unraw().to_string()),
        ),
    };
    // `a::{self}` names `a`.
    if name != "self" || before.is_empty() {
        before.push(name);
    }
    let bound = rename.or_else(|| before.last().cloned());
    found.push(Leaf {
        segments: before,
        binds: match bound {
            Some(name) if name != "_" => Binds::Name(name),
            _ => Binds::Nothing,
        },
    });
}

pub(in crate::testing::structure) fn is_public(vis: &Visibility) -> bool {
    matches!(vis, Visibility::Public(_))
}
