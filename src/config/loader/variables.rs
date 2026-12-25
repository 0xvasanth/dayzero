//! The environment variables in effect, with those from a `.env` file.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::io::ErrorKind;
use std::path::PathBuf;

use crate::config::loader::error::Mistake;

/// Which `.env` file to read.
#[derive(Clone)]
pub(crate) enum Dotenv {
    /// The nearest one, from the current directory upwards.
    Search,
    File(PathBuf),
}

/// Who set a variable, the weakest first.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum SetBy {
    Dotenv,
    Process,
    Test,
}

/// The variables in effect. Blank ones are kept apart, to explain a missing setting.
#[derive(Default)]
pub(crate) struct Variables {
    set: BTreeMap<String, (SetBy, OsString)>,
    blank: Vec<String>,
}

impl Variables {
    /// The given variables, or those of the process.
    pub(crate) fn new(given: Option<&[(OsString, OsString)]>) -> Self {
        let mut variables = Self::default();
        let mut add = |name, value| variables.add(name, value, SetBy::Process);
        match given {
            Some(given) => given
                .iter()
                .for_each(|(name, value)| add(name.clone(), value.clone())),
            None => std::env::vars_os().for_each(|(name, value)| add(name, value)),
        }
        variables
    }

    /// Adds a variable unless an earlier source set it.
    fn add(&mut self, name: OsString, value: OsString, by: SetBy) {
        // A name that is not UTF-8 cannot match a setting.
        let Ok(name) = name.into_string() else { return };
        if value.to_str().is_some_and(|value| value.trim().is_empty()) {
            self.blank.push(name);
        } else {
            self.set.entry(name).or_insert((by, value));
        }
    }

    /// Sets a variable, whatever an earlier source says. A blank one counts too.
    pub(crate) fn set(&mut self, name: &str, value: &str) {
        self.set.insert(name.into(), (SetBy::Test, value.into()));
    }

    /// Adds what a `.env` file sets. A missing file is fine.
    pub(crate) fn add_dotenv(&mut self, dotenv: &Dotenv) -> Result<(), Mistake> {
        let path = match dotenv {
            Dotenv::Search => nearest_dotenv(),
            Dotenv::File(path) => Some(path.clone()),
        };
        let Some(path) = path else { return Ok(()) };
        let fail = |problem: String| Mistake::File {
            path: path.clone(),
            line: None,
            problem,
        };
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(fail(format!("it could not be read: {e}"))),
        };
        // Some editors on Windows put this mark at the beginning.
        let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
        let mut last = None;
        for entry in dotenvy::from_read_iter(text.as_bytes()) {
            // dotenvy's message quotes the whole line.
            let (name, value) = entry.map_err(|_| {
                fail(match &last {
                    Some(name) => format!("cannot parse the line after {name}"),
                    None => "cannot parse the first line".into(),
                })
            })?;
            last = Some(name.clone());
            self.add(name.into(), value.into(), SetBy::Dotenv);
        }
        Ok(())
    }

    /// The names of the variables that are set, in alphabetical order, and who set them.
    pub(crate) fn names(&self) -> impl Iterator<Item = (&String, SetBy)> {
        self.set.iter().map(|(name, (by, _))| (name, *by))
    }

    /// The names of the variables that are set but blank.
    pub(crate) fn blank(&self) -> &[String] {
        &self.blank
    }

    /// Whether the variable is set and its text passes `test`.
    pub(crate) fn has(&self, name: &str, test: impl Fn(&str) -> bool) -> bool {
        let value = self.set.get(name).and_then(|(_, value)| value.to_str());
        value.is_some_and(test)
    }

    pub(crate) fn get(&self, name: &str) -> Result<Option<&str>, Mistake> {
        self.set
            .get(name)
            .map(|(_, value)| {
                value
                    .to_str()
                    .ok_or_else(|| Mistake::NotUnicode { name: name.into() })
            })
            .transpose()
    }
}

/// The one in the current directory or the nearest parent that has one.
fn nearest_dotenv() -> Option<PathBuf> {
    let folder = std::env::current_dir().ok()?;
    let mut files = folder.ancestors().map(|folder| folder.join(".env"));
    // One that is there and cannot be reached is not skipped. Reading it says why.
    files.find(|path| match std::fs::metadata(path) {
        Ok(found) => found.is_file(),
        Err(error) => error.kind() != ErrorKind::NotFound,
    })
}
