//! One crate, and the modules in it.

use std::cell::OnceCell;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use super::parse::{Scope, Tree};

/// A crate of the workspace.
#[derive(Debug)]
pub struct Crate {
    pub(super) name: String,
    pub(super) role: Option<String>,
    pub(super) manifest: String,
    pub(super) inherits_lints: bool,
    /// The name that code uses for the library.
    pub(super) lib_name: Option<String>,
    /// The packages that code can name, by that name.
    pub(super) dependencies: BTreeMap<String, Dependency>,
    /// The library first, if there is one, and then each binary.
    pub(super) trees: Vec<Tree>,
}

#[derive(Debug, Clone)]
pub(super) struct Dependency {
    /// The name to show, whatever it is renamed to.
    pub(super) name: String,
    /// Its place in the workspace, if it is a member.
    pub(super) member: Option<usize>,
}

impl Crate {
    /// The package name.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The role from its `Cargo.toml`.
    pub fn role(&self) -> Option<&str> {
        self.role.as_deref()
    }

    /// Every module of the library and binaries.
    pub fn modules(&self) -> impl Iterator<Item = &Module> {
        self.trees.iter().flat_map(|tree| &tree.modules)
    }

    pub(super) fn lib(&self) -> Option<&Tree> {
        self.trees.iter().find(|tree| tree.is_lib)
    }
}

/// A module, either a file or inline.
pub struct Module {
    pub(super) path: Vec<String>,
    pub(super) file: String,
    pub(super) items: Vec<syn::Item>,
    pub(super) scope: Scope,
    pub(super) references: OnceCell<BTreeSet<String>>,
}

impl Module {
    /// Its path from the crate root, such as `services::cart`. Empty for the root itself.
    pub fn path(&self) -> String {
        self.path.join("::")
    }

    /// The file it is in, from the workspace root.
    pub fn file(&self) -> &str {
        &self.file
    }

    /// Its parsed items. Items of child modules are in those modules.
    pub fn items(&self) -> &[syn::Item] {
        &self.items
    }

    /// Every path it uses, such as `serde_json::Value` or `crate::cart::total`, with imports
    /// and renames followed as far as the edge of the crate. A glob import ends in `<glob>`.
    /// Local variables and names from the standard prelude are left out.
    pub fn references(&self) -> impl Iterator<Item = &str> {
        self.references
            .get()
            .into_iter()
            .flatten()
            .map(String::as_str)
    }
}

impl fmt::Debug for Module {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Module")
            .field("path", &self.path())
            .field("file", &self.file)
            .finish_non_exhaustive()
    }
}
