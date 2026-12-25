//! The crates of a project, and comparing what a check finds with what is allowed.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use super::{ArchError, Crate, Finding, load};

/// A Cargo workspace, or a single crate, with its source parsed.
#[derive(Debug)]
pub struct Workspace {
    pub(super) root: PathBuf,
    pub(super) roles: Vec<String>,
    pub(super) crates: Vec<Crate>,
}

impl Workspace {
    /// Load the workspace that the crate in `dir` belongs to. Pass
    /// `env!("CARGO_MANIFEST_DIR")`, and the roles that crates may have, or `&[]` if you do
    /// not use roles.
    pub fn load(dir: impl AsRef<Path>, roles: &[&str]) -> Result<Self, ArchError> {
        load::workspace(dir.as_ref(), roles)
    }

    /// The directory of the workspace.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Every crate.
    pub fn all(&self) -> Crates<'_> {
        Crates {
            ws: self,
            members: (0..self.crates.len()).collect(),
        }
    }

    /// The crates with a role. A role that was not given to [`load`](Self::load) is an
    /// error, since a misspelt one would check nothing.
    pub fn role(&self, role: &str) -> Result<Crates<'_>, ArchError> {
        if !self.roles.iter().any(|known| known == role) {
            return Err(ArchError::Role(format!(
                "the role {role:?} was not given to Workspace::load"
            )));
        }
        let has_role = |index: &usize| self.crates[*index].role() == Some(role);
        Ok(Crates {
            ws: self,
            members: (0..self.crates.len()).filter(has_role).collect(),
        })
    }

    /// Fail the test unless the findings are exactly those listed in
    /// `architecture/allowlists/<rule>.txt`. Without that file there must be none. The file
    /// has one finding per line, and `#` starts a comment.
    ///
    /// # Panics
    ///
    /// If there is a finding that is not listed, if a listed one no longer occurs, or if
    /// the file cannot be read. `text` says in the message what the rule is.
    #[track_caller]
    pub fn assert_clean(&self, rule: &str, text: &str, found: impl IntoIterator<Item = Finding>) {
        let file = format!("architecture/allowlists/{rule}.txt");
        let listed = match fs::read_to_string(self.root.join(&file)) {
            Ok(listed) => listed,
            Err(error) if error.kind() == ErrorKind::NotFound => String::new(),
            Err(error) => panic!("{rule}: cannot read {file}: {error}"),
        };
        if let Some(problem) = compare(&listed, found) {
            panic!("\n{rule}: {text}\n\n{}", problem.replace("{file}", &file));
        }
    }
}

/// What is new or no longer needed, or `None` if the findings match the list.
fn compare(listed: &str, found: impl IntoIterator<Item = Finding>) -> Option<String> {
    let listed: BTreeSet<&str> = listed
        .lines()
        .map(|line| match line.split_once(" #") {
            Some((entry, _)) => entry.trim(),
            None => line.trim(),
        })
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .collect();
    let mut places = BTreeMap::new();
    for finding in found {
        places.entry(finding.id).or_insert(finding.at);
    }
    let mut message = String::new();
    for (id, at) in &places {
        if !listed.contains(id.as_str()) {
            message.push_str(&format!("{id}  ({at})\n"));
        }
    }
    let fixed: Vec<_> = listed
        .into_iter()
        .filter(|entry| !places.contains_key(*entry))
        .collect();
    if !fixed.is_empty() {
        message.push_str("\nNo longer found, so delete from {file}:\n");
        message.push_str(&fixed.join("\n"));
        message.push('\n');
    }
    (!message.is_empty()).then_some(message)
}

/// Some of the crates of a [`Workspace`], and the checks that can be made on them.
#[derive(Debug, Clone)]
pub struct Crates<'a> {
    pub(super) ws: &'a Workspace,
    pub(super) members: Vec<usize>,
}

impl<'a> Crates<'a> {
    /// The crates themselves, for your own checks.
    pub fn iter(&self) -> impl Iterator<Item = &'a Crate> + '_ {
        self.members.iter().map(|index| &self.ws.crates[*index])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(ids: &[&str]) -> Vec<Finding> {
        ids.iter().map(|id| Finding::new(*id, "a.rs")).collect()
    }

    #[test]
    fn findings_must_match_the_list_exactly() {
        let list = "# old code\na: pub fn x  # until June\n\n  b: pub use y\n";
        assert_eq!(compare(list, found(&["a: pub fn x", "b: pub use y"])), None);
        assert_eq!(compare("", found(&[])), None);

        let both = compare(list, found(&["a: pub fn x", "c: new", "c: new"])).unwrap();
        assert_eq!(both.matches("c: new  (a.rs)").count(), 1, "{both}");
        assert!(
            both.contains("delete from {file}:\nb: pub use y\n"),
            "{both}"
        );
        assert!(!both.contains("a: pub fn x"), "{both}");
    }
}
