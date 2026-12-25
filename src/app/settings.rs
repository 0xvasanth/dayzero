//! Reads the settings of the app, and says what is wrong with them.

use std::path::absolute;

use crate::app::App;
use crate::config::loader::file_names;
use crate::config::{Config, LogConfig, LogFormat};
use crate::observability::log;
use crate::{Error, Result};

impl App {
    /// Read every source. The error names all mistakes.
    pub(crate) fn read_settings(&self) -> Result<Config> {
        let config = self.loader.load_config();
        let mut config = config.map_err(|error| self.refuse(&error.to_string()))?;
        config.fill_in_name(&self.name);
        Ok(config)
    }

    /// Why the app does not start, one mistake in each line. Where it looked for its settings, and
    /// which rules apply, can explain all of them at once.
    pub(super) fn refuse(&self, mistakes: &str) -> Error {
        let mut lines = vec![mistakes.to_owned()];
        // What keeps the name from being known is among the mistakes.
        if let Ok(environment) = self.loader.named_environment() {
            lines.extend(self.missing_files(environment.as_deref()));
            if environment.is_none() {
                lines.push(self.no_environment());
            }
        }
        Error::start(lines.join("\n"))
    }

    /// Without a file only variables count, and everything in the files seems to be missing.
    /// Mostly the app was then started somewhere else.
    fn missing_files(&self, environment: Option<&str>) -> Option<String> {
        let folder = &self.loader.config_dir;
        let names = file_names(environment);
        if names.iter().any(|name| folder.join(name).exists()) {
            return None;
        }
        let place = absolute(folder).unwrap_or_else(|_| folder.clone());
        let (place, names) = (place.display(), names.join("` and no `"));
        let missing = match folder.is_dir() {
            true => format!("The folder {place} has no `{names}`"),
            false => format!("There is no folder {place}"),
        };
        Some(format!(
            "{missing}, so only environment variables were read. The app looks for its settings \
             in `config`, in the folder it is started from"
        ))
    }

    fn no_environment(&self) -> String {
        let dotenv = match cfg!(debug_assertions) {
            true => "The file `.env` can hold it",
            false => "The file `.env` does not count, because this build is not a debug build",
        };
        format!(
            "No environment was named, so the rules of production apply, and no file such as \
             `development.yaml` is read. On your own machine, set {}=development. {dotenv}",
            self.loader.environment_variable()
        )
    }

    /// [`log_refusal`] for settings that could not be read, except for those of the log.
    pub(super) fn log_unreadable(&self, error: &Error) {
        if let Some(settings) = self.loader.log_settings() {
            log_refusal(&settings, error);
        }
    }
}

/// Write the error as one JSON line, if the settings ask for JSON. A collector of logs has to
/// understand why the app does not start, also when the log itself is the reason.
pub(super) fn log_refusal(settings: &LogConfig, error: &Error) {
    if settings.format == LogFormat::Json {
        // If the log runs already, the line goes there.
        log::init_for_errors(settings).ok();
        log_error(error);
    }
}

/// `main` prints the error as well, but as plain text.
pub(super) fn log_error(error: &Error) {
    tracing::error!(%error, "the app stops");
}
