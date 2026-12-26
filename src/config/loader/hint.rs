//! Saying how to supply a missing setting.

use crate::config::loader::alias::{Alias, Old};
use crate::config::loader::names::{WELL_KNOWN, joined, matches, owned};
use crate::config::loader::options::Loader;
use crate::config::loader::schema::Schema;
use crate::config::loader::variables::Variables;
use crate::config::secrets::is_secret_key;

impl Loader {
    /// Says how to supply a missing setting or section, and which of the variables for it are
    /// set but blank.
    pub(crate) fn missing_hint(
        &self,
        path: &[String],
        schema: &Schema,
        variables: &Variables,
        aliases: &[Alias],
        is_production: bool,
    ) -> String {
        let section = schema.is_section(path);
        let spelled = |separator: &str| {
            let name = format!("{}{separator}{}", self.prefix, joined(path, separator));
            if section {
                format!("{name}{separator}*")
            } else {
                name
            }
        };
        // A setting inside a list of sections has no variable.
        let mut names = match schema.variable(&self.prefix, path) {
            None if section => vec![spelled("_")],
            variable => variable.into_iter().collect(),
        };
        names.extend(
            WELL_KNOWN
                .iter()
                .filter(|(_, known)| owned(known).starts_with(path))
                .map(|(name, _)| name.to_string()),
        );
        let is_secret = !section && path.last().is_some_and(|key| is_secret_key(key));
        let mut hint = if names.is_empty() {
            "add it to the settings file".into()
        } else if !self.has_files {
            format!("set {}", names.join(" or "))
        } else if is_production && is_secret {
            format!(
                "set {}; production allows no password or key in a settings file",
                names.join(" or ")
            )
        } else {
            format!("set {} or add it to a settings file", names.join(" or "))
        };

        names.extend([spelled("_"), spelled("__")]);
        for alias in aliases.iter().filter(|alias| alias.new.starts_with(path)) {
            match &alias.old {
                Old::Variable(old) => names.push(old.clone()),
                Old::Key(old) => names.extend(["_", "__"].map(|separator| {
                    format!("{}{separator}{}", self.prefix, joined(old, separator))
                })),
            }
        }
        let mut blank: Vec<&str> = variables
            .blank()
            .iter()
            .filter(|name| names.iter().any(|pattern| matches(pattern, name)))
            .map(String::as_str)
            .collect();
        blank.sort_unstable();
        blank.dedup();
        if !blank.is_empty() {
            hint.push_str("; blank, so counted as unset: ");
            hint.push_str(&blank.join(", "));
        }
        hint
    }
}
