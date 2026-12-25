//! Parsing a crate's files into modules, and noting what each module names.

mod declaration;
mod files;
mod imports;
mod names;
mod tokens;

use std::collections::{BTreeMap, BTreeSet};

use super::Module;

pub(in crate::testing::structure) use declaration::has_custom_path;
pub(in crate::testing::structure) use files::tree;
pub(in crate::testing::structure) use imports::{is_public, leaves};

/// What a glob import is written as in findings.
pub(in crate::testing::structure) const GLOB: &str = "<glob>";
/// Files may include each other this deep.
const MAX_DEPTH: usize = 64;

/// The modules of one library or binary. The first is the root.
#[derive(Debug, Default)]
pub(in crate::testing::structure) struct Tree {
    pub(in crate::testing::structure) is_lib: bool,
    pub(in crate::testing::structure) modules: Vec<Module>,
}

/// The names a module has, and those it uses.
#[derive(Debug, Default)]
pub(in crate::testing::structure) struct Scope {
    pub(in crate::testing::structure) parent: Option<usize>,
    pub(in crate::testing::structure) children: Vec<(String, usize)>,
    /// Children that only some builds have.
    pub(in crate::testing::structure) optional: BTreeSet<String>,
    /// Names from `use` and `extern crate`.
    pub(in crate::testing::structure) bindings: BTreeMap<String, Vec<Binding>>,
    /// The modules whose contents are imported with `*`.
    pub(in crate::testing::structure) globs: Vec<Name>,
    /// Types and traits, which hide a crate of the same name.
    pub(in crate::testing::structure) types: BTreeSet<String>,
    /// Functions, constants and macros.
    pub(in crate::testing::structure) values: BTreeSet<String>,
    pub(in crate::testing::structure) uses: Vec<Use>,
    /// Code that could not be followed.
    pub(in crate::testing::structure) unknown: BTreeSet<String>,
}

/// A path as written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::testing::structure) struct Name {
    pub(in crate::testing::structure) segments: Vec<String>,
    /// It starts with `::`, so it names a crate.
    pub(in crate::testing::structure) global: bool,
}

#[derive(Debug, Clone)]
pub(in crate::testing::structure) struct Binding {
    pub(in crate::testing::structure) target: Name,
    /// It holds for the whole module in every build, so it hides a crate of that name.
    pub(in crate::testing::structure) certain: bool,
}

#[derive(Debug, Clone)]
pub(in crate::testing::structure) struct Use {
    pub(in crate::testing::structure) name: Name,
    pub(in crate::testing::structure) kind: UseKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::testing::structure) enum UseKind {
    /// Named in code.
    Path,
    Import,
    /// `pub use`
    Export,
    /// `use a::*`
    Glob,
}
