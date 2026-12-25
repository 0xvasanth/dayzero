//! Checks that keep a project to its structure, written as ordinary tests.
//!
//! The compiler stops code from using private items. It does not stop someone from making
//! an item public, adding another crate to a layer, or tying two modules in a knot. A test
//! can. Add dayzero as a dev-dependency with the `arch` feature and write:
//!
//! ```no_run
//! use dayzero::testing::structure::{ArchError, Workspace};
//!
//! #[test]
//! fn modules_form_no_cycles() -> Result<(), ArchError> {
//!     let ws = Workspace::load(env!("CARGO_MANIFEST_DIR"), &[])?;
//!     ws.assert_clean("cycles", "modules must not depend on each other", ws.all().cycles(""));
//!     Ok(())
//! }
//! ```
//!
//! # Roles
//!
//! In a workspace, give each crate a role in its `Cargo.toml`. The names are yours:
//!
//! ```toml
//! [package.metadata.dayzero]
//! role = "service"
//! ```
//!
//! List the roles in [`Workspace::load`]. A crate without a role, or with one that is not
//! listed, is an error, so a new crate cannot slip past the checks.
//!
//! ```no_run
//! # use dayzero::testing::structure::{ArchError, Workspace};
//! # fn main() -> Result<(), ArchError> {
//! let ws = Workspace::load(env!("CARGO_MANIFEST_DIR"), &["service", "core", "app"])?;
//! let services = ws.role("service")?;
//!
//! // Which crates have the role, and which modules their root file declares.
//! ws.assert_clean("core", "there is one core crate", ws.role("core")?.names(&["core"]));
//! ws.assert_clean("app", "the app only wires", ws.role("app")?.modules(&["mod routes"]));
//! // What lib.rs makes public, and then what its `api` module does.
//! ws.assert_clean(
//!     "exports",
//!     "only api and build are public",
//!     services.exports("", &["pub mod api", "pub use api::build"]),
//! );
//! ws.assert_clean(
//!     "api",
//!     "api holds the trait, build and types",
//!     services.exports("api", &["pub trait {Crate}Api", "pub fn build", "pub use crate::types::*"]),
//! );
//! // Others use a service through its api, and hold its trait rather than its struct.
//! ws.assert_clean(
//!     "foreign",
//!     "use another service through its api",
//!     ws.all().foreign(&services, &["api::**", "!api::{Crate}Service"]),
//! );
//! ws.assert_clean("lints", "every crate inherits the lints", ws.all().lints());
//! # Ok(())
//! # }
//! ```
//!
//! # Allowed lists
//!
//! Each entry is the text of a finding without the crate name. `*` stands for one name,
//! and never for a glob import, a rename or an inline module. `{Crate}` stands for the
//! crate's name in the style of a type: `shop-cart` is `ShopCart`. In
//! [`foreign`](Crates::foreign), `api::**` is `api` and all below it, and an entry starting
//! with `!` takes away what the others allow.
//!
//! # Adopting a rule in an existing project
//!
//! [`Workspace::assert_clean`] accepts the findings listed in
//! `architecture/allowlists/<rule>.txt`. It fails when a listed one no longer occurs, so
//! the list can only get shorter.
//!
//! # Your own checks
//!
//! Return a list of [`Finding`]s. [`Module::references`] gives every path that a module
//! uses, with imports and renames already followed. For more, [`Module::items`] gives the
//! parsed source; add `syn` 3 to your dev-dependencies to work with it.
//!
//! ```no_run
//! # use dayzero::testing::structure::{ArchError, Finding, Workspace};
//! # fn main() -> Result<(), ArchError> {
//! # let ws = Workspace::load(env!("CARGO_MANIFEST_DIR"), &[])?;
//! let mut found = Vec::new();
//! for krate in ws.all().iter() {
//!     for module in krate.modules().filter(|module| module.path() != "storage") {
//!         for path in module.references().filter(|path| path.starts_with("sqlx::")) {
//!             found.push(Finding::new(format!("{}: {path}", krate.name()), module.file()));
//!         }
//!     }
//! }
//! ws.assert_clean("sql", "only the storage module talks to the database", found);
//! # Ok(())
//! # }
//! ```
//!
//! # What it reads
//!
//! The library and binaries of every workspace member, starting from each root file and
//! following `mod` as the compiler does, with `#[path]`, `include!` and code for every
//! platform and feature. Code inside macro calls is read too. A file that does not parse is
//! an error, and code that cannot be followed is a finding.
//!
//! It cannot see what macros and build scripts generate, including paths that a macro
//! puts together from pieces. In a macro call, the `name` of `name: value`, `name = value`
//! and `"{name}"` counts as a label and not as a use. Tests, examples, benches and crates
//! that the workspace excludes are not read.

mod checks;
mod cycles;
mod exports;
mod krate;
mod load;
mod lookup;
mod parse;
mod pattern;
mod resolve;
mod workspace;

pub use krate::{Crate, Module};
pub use workspace::{Crates, Workspace};

/// Errors from loading a workspace.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum ArchError {
    /// `cargo metadata` could not describe the workspace.
    #[error("cargo metadata failed: {0}")]
    Metadata(String),
    /// A role is missing, unknown or misspelt.
    #[error("{0}")]
    Role(String),
    /// A file could not be read or parsed.
    #[error("{path}: {reason}")]
    Source {
        /// The file.
        path: String,
        /// What went wrong.
        reason: String,
    },
}

/// One thing that breaks a rule.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Finding {
    /// What was found, such as `shop: pub mod storage`. This is the text that an allowlist
    /// holds, so leave out line numbers and anything else that changes by itself.
    pub id: String,
    /// The file it is in, from the workspace root.
    pub at: String,
}

impl Finding {
    /// Create a finding for your own check.
    pub fn new(id: impl Into<String>, at: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            at: at.into(),
        }
    }
}
