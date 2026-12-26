//! What is wrong with the settings. Nothing here carries a setting's value.

use std::fmt;
use std::path::PathBuf;

/// Why settings could not be loaded: every mistake that was found, not only the first.
///
/// Its text has one line for each. It names the variable, or the key with its file and
/// line, and never shows a value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error {
    mistakes: Vec<Mistake>,
}

impl Error {
    pub(crate) fn new(mistakes: Vec<Mistake>) -> Self {
        Self { mistakes }
    }

    /// Every mistake, at least one.
    pub fn mistakes(&self) -> &[Mistake] {
        &self.mistakes
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let [mistake] = self.mistakes.as_slice() {
            return mistake.fmt(f);
        }
        write!(f, "the settings have {} mistakes:", self.mistakes.len())?;
        self.mistakes
            .iter()
            .try_for_each(|mistake| write!(f, "\n- {mistake}"))
    }
}

impl std::error::Error for Error {}

impl From<Error> for crate::Error {
    /// The app cannot start, and the message lists every mistake.
    fn from(error: Error) -> Self {
        Self::start(error.to_string())
    }
}

/// One thing that is wrong with the settings.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Mistake {
    /// The loader itself was set up wrongly.
    #[error("invalid loader setup: {0}")]
    Setup(String),
    /// A settings file exists but could not be used.
    #[error("cannot load {}{}: {problem}", path.display(), at_line(*line))]
    File {
        /// The file.
        path: PathBuf,
        /// The line, if the problem has one.
        line: Option<usize>,
        /// What is wrong.
        problem: String,
    },
    /// The environment has no settings file, so its name may be misspelt.
    #[error(
        "the environment `{name}` needs a file {}; {}. Only `development` and `test` work \
         without one{}",
        path.display(),
        existing_files(existing),
        without_any(existing)
    )]
    NoEnvironmentFile {
        /// The name of the environment.
        name: String,
        /// The file that is missing.
        path: PathBuf,
        /// The settings files that exist.
        existing: Vec<String>,
    },
    /// A key in a settings file that is not a setting.
    #[error("unknown key `{key}` ({place}); allowed here: {}", allowed.join(", "))]
    UnknownKey {
        /// The whole key.
        key: String,
        /// The file and line.
        place: String,
        /// The keys that are allowed at this place, with the most similar one first.
        allowed: Vec<String>,
    },
    /// A variable with the app's prefix that is not a setting.
    #[error("no setting matches {name}; {}", allowed_variables(allowed))]
    UnknownVariable {
        /// The variable.
        name: String,
        /// The names that are allowed at this place, with the most similar one first. A `*`
        /// stands for the settings of a section.
        allowed: Vec<String>,
    },
    /// A variable name that fits more than one setting.
    #[error("{name} could mean {}; use the {prefix}__SECTION__FIELD form", keys.join(" or "))]
    AmbiguousVariable {
        /// The app's prefix.
        prefix: String,
        /// The variable.
        name: String,
        /// The settings it fits.
        keys: Vec<String>,
    },
    /// A variable that sets a key which another variable uses as a section.
    #[error("{name} conflicts with another variable: `{key}` is both a value and a section")]
    ConflictingVariable {
        /// The variable.
        name: String,
        /// The key it sets.
        key: String,
    },
    /// A variable whose value is not UTF-8.
    #[error("{name} is not valid UTF-8")]
    NotUnicode {
        /// The variable.
        name: String,
    },
    /// A password or key in a settings file, which production does not allow.
    #[error(
        "`{key}` ({place}) holds a password or key; {}. Only `development` and `test` may keep \
         one in a settings file",
        secret_advice(variable.as_deref())
    )]
    SecretInFile {
        /// The setting's key.
        key: String,
        /// The file and line.
        place: String,
        /// The variable that should hold it. Some settings inside lists have none, and neither
        /// does one below a name that the app chose itself, with other characters than small
        /// letters, digits and `_`.
        variable: Option<String>,
    },
    /// A required setting that nothing supplies.
    #[error("missing setting `{key}`: {hint}")]
    Missing {
        /// The setting's key.
        key: String,
        /// How to supply it.
        hint: String,
    },
    /// A setting whose value has the wrong type or cannot work.
    #[error("invalid setting `{key}` (from {}): {reason}", sources.join(", "))]
    Invalid {
        /// The setting's key, or its section when the exact key is not known.
        key: String,
        /// The variables, or files and lines, that supplied it.
        sources: Vec<String>,
        /// What was expected.
        reason: String,
    },
}

fn at_line(line: Option<usize>) -> String {
    line.map(|line| format!(":{line}")).unwrap_or_default()
}

fn existing_files(names: &[String]) -> String {
    if names.is_empty() {
        "there are no settings files".into()
    } else {
        format!("there are only {}", names.join(", "))
    }
}

/// Where there are files, the name is most likely misspelt. Where there are none, the app may be
/// one that has none.
fn without_any(existing: &[String]) -> &'static str {
    if existing.is_empty() {
        ". An app without settings files says so with `App::without_settings_files`, or with \
         `Loader::without_files`"
    } else {
        ""
    }
}

fn allowed_variables(names: &[String]) -> String {
    let ignore = "a variable that is no setting can be passed to `App::ignore_variable`, or to \
                  `Loader::ignore`";
    if names.is_empty() {
        format!("spell it with `__` between section and field, or correct it; {ignore}")
    } else {
        format!("allowed here: {}; {ignore}", names.join(", "))
    }
}

fn secret_advice(variable: Option<&str>) -> String {
    match variable {
        Some(name) => format!("set {name} instead"),
        None => "no variable reaches this place: it is inside a list, or a name in it has other \
                 characters than small letters, digits and `_`. Change that, or keep it out of the \
                 settings"
            .into(),
    }
}
