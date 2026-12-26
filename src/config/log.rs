//! The `log` section.

use serde::Deserialize;

use crate::config::Environment;

/// How log lines are written.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LogFormat {
    /// Human-readable output for a terminal.
    #[default]
    Pretty,
    /// One JSON object per line, for log collectors.
    Json,
}

impl LogFormat {
    /// The format of an app whose settings name none: `json` for the log collector in production,
    /// and `pretty` in `development` and `test`.
    ///
    /// [`Config`](crate::config::Config) comes with it filled in. An app with a settings type of its
    /// own does that itself:
    ///
    /// ```
    /// use dayzero::config::{Environment, Loader, LogConfig, LogFormat};
    ///
    /// #[derive(serde::Deserialize)]
    /// struct Settings {
    ///     /// What `NOTES_ENV` says.
    ///     env: Option<String>,
    ///     #[serde(default)]
    ///     log: LogConfig,
    /// }
    ///
    /// let loader = Loader::new("NOTES").without_files().vars([("NOTES_ENV", "staging")]);
    /// let mut settings: Settings = loader.load()?;
    /// let environment = settings.env.map(Environment::new).unwrap_or_default();
    /// let format = settings.log.format.get_or_insert(LogFormat::usual_in(&environment));
    ///
    /// assert_eq!(*format, LogFormat::Json);
    /// // Now `dayzero::log::init(&settings.log)` writes JSON.
    /// # Ok::<(), dayzero::config::Error>(())
    /// ```
    pub fn usual_in(environment: &Environment) -> Self {
        match environment.is_production() {
            true => Self::Json,
            false => Self::Pretty,
        }
    }
}

/// Logging settings.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct LogConfig {
    /// A level or filter, such as `info` or `info,my_app=debug`.
    pub level: String,
    /// Output format. Empty means `json`, and `pretty` in `development` and `test`. An app with a
    /// settings type of its own fills that in with [`LogFormat::usual_in`].
    pub format: Option<LogFormat>,
    /// Google Cloud project, which links JSON logs to traces.
    pub gcp_project: Option<String>,
}

impl Default for LogConfig {
    fn default() -> Self {
        Self {
            level: "info".into(),
            format: None,
            gcp_project: None,
        }
    }
}

impl LogConfig {
    /// Without a format, it is the usual one of the environment.
    pub(crate) fn fill_in_format(&mut self, environment: &Environment) {
        self.format
            .get_or_insert_with(|| LogFormat::usual_in(environment));
    }
}
