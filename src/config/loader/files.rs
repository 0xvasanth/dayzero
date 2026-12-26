//! Which settings files are read.

use std::path::Path as FilePath;

use serde_json::Value;

use crate::config::Environment;
use crate::config::loader::alias::{Alias, rename_keys};
use crate::config::loader::error::Mistake;
use crate::config::loader::options::Loader;
use crate::config::loader::report::Report;
use crate::config::loader::schema::Schema;
use crate::config::loader::tree::Leaves;
use crate::config::loader::variables::Variables;
use crate::config::loader::yaml::YamlFile;

/// The name of the file that every environment shares.
const BASE: &str = "base";

/// The settings files, and what each of them sets.
#[derive(Default)]
pub(crate) struct Files {
    pub(crate) files: Vec<YamlFile>,
    pub(crate) trees: Vec<Value>,
}

/// The names of the files for this environment, the stronger one last.
pub(crate) fn file_names(environment: Option<&str>) -> Vec<String> {
    let names = [Some(BASE), environment].into_iter().flatten();
    names.map(file_name).collect()
}

fn file_name(name: &str) -> String {
    format!("{name}.yaml")
}

impl Loader {
    /// Reads no settings files, for an app that has all its settings in variables. Every name of
    /// an environment then works, and the rules of production still apply to all but `development`
    /// and `test`. A `.env` file holds variables, so it is still read if you ask for it.
    ///
    /// ```
    /// use dayzero::config::Loader;
    ///
    /// let variables = [("NOTES_ENV", "production"), ("PORT", "9000")];
    /// let config = Loader::new("NOTES").without_files().vars(variables).load_config()?;
    ///
    /// assert!(config.environment.is_production());
    /// assert_eq!(config.server.port, 9000);
    /// # Ok::<(), dayzero::config::Error>(())
    /// ```
    pub fn without_files(mut self) -> Self {
        self.has_files = false;
        self
    }

    pub(crate) fn environment_variable(&self) -> String {
        format!("{}_ENV", self.prefix)
    }

    /// The name of the environment, if anything gives one.
    pub(crate) fn environment_name(
        &self,
        variables: &Variables,
    ) -> Result<Option<String>, Mistake> {
        let variable = self.environment_variable();
        let (name, from) = match &self.environment {
            Some(name) => (Some(name.as_str()), "the environment name"),
            None => (variables.get(&variable)?, variable.as_str()),
        };
        let is_no_file = |name: &str| name == BASE || name.contains(['/', '\\']);
        match name {
            Some("") => Err(Mistake::Setup(format!("{from} is empty"))),
            Some(name) if self.has_files && is_no_file(name) => Err(Mistake::Setup(format!(
                "{from} must be a plain name, not a path or `{BASE}`"
            ))),
            name => Ok(name.map(str::to_string)),
        }
    }

    /// Reads `base.yaml` and the file of the environment, the stronger one last. Nothing for an app
    /// without files.
    pub(crate) fn read_files(
        &self,
        environment: Option<&str>,
        aliases: &[Alias],
        schema: &Schema,
        leaves: &mut Leaves,
        report: &mut Report,
    ) -> Files {
        let mut found = Files::default();
        if !self.has_files {
            return found;
        }
        for name in [Some(BASE), environment].into_iter().flatten() {
            let path = self.config_dir.join(file_name(name));
            let file = match YamlFile::read(path.clone()) {
                Ok(Some(file)) => file,
                Ok(None) => {
                    if name != BASE && Environment::new(name).is_production() {
                        report.incomplete = true;
                        report.mistakes.push(Mistake::NoEnvironmentFile {
                            name: name.into(),
                            path,
                            existing: existing_files(&self.config_dir),
                        });
                    }
                    continue;
                }
                Err(mistakes) => {
                    report.incomplete = true;
                    report.mistakes.extend(mistakes);
                    continue;
                }
            };
            match file.tree(found.files.len(), leaves) {
                Ok(mut tree) => {
                    rename_keys(&mut tree, aliases, schema);
                    found.files.push(file);
                    found.trees.push(tree);
                }
                Err(mistake) => {
                    report.incomplete = true;
                    report.mistakes.push(mistake);
                }
            }
        }
        found
    }
}

fn existing_files(folder: &FilePath) -> Vec<String> {
    let entries = std::fs::read_dir(folder).into_iter().flatten().flatten();
    let mut names: Vec<String> = entries
        .map(|entry| entry.path())
        .filter(|path| {
            path.extension()
                .is_some_and(|end| end == "yaml" || end == "yml")
        })
        .map(|path| path.display().to_string())
        .collect();
    names.sort_unstable();
    names
}
