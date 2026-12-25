//! Where the app runs: in production, or on a developer's machine.

use std::fmt;

/// The names under which the rules of production do not apply.
const RELAXED: [&str; 2] = ["development", "test"];

/// Where the app runs, such as `production`, `staging` or `development`.
///
/// The rules of production apply everywhere except in `development` and `test`. An app
/// that was not told where it runs counts as production too.
///
/// ```
/// use dayzero::config::Environment;
///
/// assert!(!Environment::new("development").is_production());
/// assert!(Environment::new("staging").is_production());
/// assert!(Environment::default().is_production());
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Environment(String);

impl Environment {
    /// The environment with this name.
    pub fn new(name: impl Into<String>) -> Self {
        Self(name.into())
    }

    /// Whether the rules of production apply.
    pub fn is_production(&self) -> bool {
        !RELAXED.contains(&self.name())
    }

    /// Its name. This is `production` if nothing names the environment.
    pub fn name(&self) -> &str {
        &self.0
    }
}

impl Default for Environment {
    /// Production, so that a forgotten name never relaxes a rule.
    fn default() -> Self {
        Self::new("production")
    }
}

impl fmt::Display for Environment {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}
