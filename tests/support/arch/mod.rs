//! Small workspaces written to a temporary directory.

use std::{fs, path::Path, process::Command};

use dayzero::testing::structure::{ArchError, Finding, Workspace};

pub const ROLES: &[&str] = &["service", "core", "app"];

pub struct Fixture(tempfile::TempDir);

impl Fixture {
    /// A workspace with these files. A `Cargo.toml` for the workspace is added.
    pub fn new(files: &[(&str, &str)]) -> Self {
        let fixture = Self(tempfile::tempdir().unwrap());
        let workspace = "[workspace]\nresolver = '3'\nmembers = ['crates/*']\n\
                         [workspace.lints.rust]\nunused = 'allow'\n";
        fixture.write("Cargo.toml", workspace);
        for (path, text) in files {
            fixture.write(path, text);
        }
        fixture
    }

    /// Add a crate that inherits the lints. `extra` is more of its `Cargo.toml`.
    pub fn krate(self, name: &str, role: &str, extra: &str, files: &[(&str, &str)]) -> Self {
        let manifest = format!(
            "[package]\nname = '{name}'\nedition = '2024'\n[package.metadata.dayzero]\n\
             role = '{role}'\n[lints]\nworkspace = true\n{extra}"
        );
        self.write(&format!("crates/{name}/Cargo.toml"), &manifest);
        for (path, text) in files {
            self.write(&format!("crates/{name}/{path}"), text);
        }
        self
    }

    pub fn write(&self, path: &str, text: &str) {
        let path = self.path().join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    pub fn path(&self) -> &Path {
        self.0.path()
    }

    pub fn load(&self) -> Result<Workspace, ArchError> {
        Workspace::load(self.path(), ROLES)
    }

    /// Check that the compiler accepts the workspace, so that a test about code that breaks
    /// a rule is about code that someone could really write.
    pub fn assert_compiles(&self) {
        let output = Command::new(env!("CARGO"))
            .args(["check", "--offline", "--quiet", "--workspace"])
            .current_dir(self.path())
            .env("CARGO_TARGET_DIR", self.path().join("target"))
            .output()
            .unwrap();
        let errors = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{errors}");
    }
}

pub fn ids(found: &[Finding]) -> Vec<&str> {
    found.iter().map(|finding| finding.id.as_str()).collect()
}
