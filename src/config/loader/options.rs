//! What to read, and from where.

use std::ffi::OsString;
use std::fmt;
use std::path::PathBuf;

use serde::de::DeserializeOwned;

use crate::config::loader::names::{env_form, joined};
use crate::config::loader::own::OwnSection;
use crate::config::loader::variables::Dotenv;

/// Reads the settings from files and environment variables.
///
/// [`Config::load`](crate::config::Config::load) is all that most apps need. It also reads `.env`
/// in a debug build, while a loader reads such a file only if you ask for it. Use a loader for
/// tests, for sections of your own, or to fill a type of your own with [`load`](Self::load).
///
/// ```
/// use dayzero::config::Loader;
/// use serde::Deserialize;
///
/// #[derive(Clone, Deserialize)]
/// struct NotesSettings {
///     max_notes: u32,
/// }
///
/// let config = Loader::new("NOTES")
///     .environment("test")
///     // Without this call, the environment of the process is read.
///     .vars([("PORT", "9000"), ("NOTES_NOTES_MAX_NOTES", "50")])
///     .section::<NotesSettings>("notes")
///     .load_config()?;
///
/// assert_eq!(config.server.port, 9000);
/// assert_eq!(config.section::<NotesSettings>().map(|notes| notes.max_notes), Some(50));
/// # Ok::<(), dayzero::config::Error>(())
/// ```
///
/// # Order
///
/// Later sources win, one setting at a time:
///
/// 1. serde defaults
/// 2. `base.yaml`
/// 3. `{environment}.yaml`
/// 4. names without a prefix: `DATABASE_URL`, `REDIS_URL`, `PORT` (for `server.port`)
///    and `GOOGLE_CLOUD_PROJECT` (for `log.gcp_project`)
/// 5. `MYAPP_SECTION_FIELD`
/// 6. `MYAPP__SECTION__FIELD`
///
/// A header of the server or an option of Kafka is one setting in every spelling, such as
/// `X-Frame-Options` and `x_frame_options`. In a map of your own, files have to agree on the key,
/// and `MYAPP_NOTES_LIMITS_FREE_PLAN` changes the `free-plan` that a file has in `notes.limits`.
///
/// `base.yaml` is optional. The file of the environment is optional only in `development` and
/// `test`: every other name without a file is taken for a misspelt one. An app that has no files
/// at all says so with [`without_files`](Self::without_files). In production, a password or key in
/// a file is an error. A setting counts as one if its name ends in a word such as `password`,
/// `secret`, `token` or `key`, or if its value is a URL with a password.
///
/// Every mistake in the files and variables is reported at once, see [`Error`].
///
/// [`Error`]: crate::config::Error
///
/// # Variable names
///
/// The loader reads field names from the type being loaded, including the app's own
/// sections. `MYAPP_DATABASE_POOL_SIZE` therefore reaches `database.pool_size`, and
/// `MYAPP_JWT_SIGNING_KEY` reaches `jwt.signing_key`.
///
/// Fields behind `#[serde(flatten)]`, and those of untagged or internally tagged
/// enums, are invisible to it. Shared sections under their usual names still work
/// there. For anything else hidden, use the `MYAPP__SECTION__FIELD` form or an
/// [`alias`](Self::alias).
///
/// A prefixed variable that matches no setting is an error, as is one that fits two; see
/// [`ignore`](Self::ignore). So is an unknown key in a file. The exceptions are hidden or
/// untyped fields, whose names cannot be known: below them, a key in a file and the
/// double-underscore form are passed on unchecked.
///
/// # Values
///
/// - The target field decides the type. A `String` gets the exact text, so `007`,
///   `1e5` and `true` survive, from files as well as variables.
/// - A blank variable, empty or only spaces, counts as unset: the next source down
///   applies. To set an empty string, write `''` in a file.
/// - A null in a file clears what earlier files set, so the default applies. That
///   includes a section heading with nothing under it. In a struct with a flattened
///   field, only an `Option` accepts a null; leave the setting out instead.
/// - A list in a variable is comma-separated. Booleans are `true`, `false`, `1` or `0`.
/// - In flattened structs and untagged enums, a variable that looks like a number or
///   boolean is passed on as one. An app's own `String` field there refuses `123`
///   with an error; `007` and `1e5` are still text.
#[derive(Clone)]
pub struct Loader {
    pub(crate) prefix: String,
    pub(crate) dotenv: Option<Dotenv>,
    pub(crate) config_dir: PathBuf,
    /// Whether the app has settings files at all.
    pub(crate) has_files: bool,
    pub(crate) environment: Option<String>,
    pub(crate) aliases: Vec<(String, String)>,
    pub(crate) ignored: Vec<String>,
    pub(crate) vars: Option<Vec<(OsString, OsString)>>,
    /// Variables that count more than all others, also when they are blank.
    pub(crate) set: Vec<(String, String)>,
    pub(crate) sections: Vec<OwnSection>,
}

impl fmt::Debug for Loader {
    /// Leaves out injected variables, which may be secret.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Loader")
            .field("prefix", &self.prefix)
            .field("config_dir", &self.config_dir)
            .field("has_files", &self.has_files)
            .field("environment", &self.environment)
            .field("aliases", &self.aliases)
            .field("ignored", &self.ignored)
            .finish_non_exhaustive()
    }
}

impl Loader {
    /// A loader for variables that start with `prefix`, such as `MYAPP`.
    pub fn new(prefix: impl Into<String>) -> Self {
        Self {
            prefix: prefix.into().trim_end_matches('_').to_string(),
            dotenv: None,
            config_dir: PathBuf::from("config"),
            has_files: true,
            environment: None,
            aliases: Vec::new(),
            ignored: Vec::new(),
            vars: None,
            set: Vec::new(),
            sections: Vec::new(),
        }
    }

    /// A loader for the app with this name, such as `my-notes`.
    ///
    /// A debug build, which is what a developer runs, also reads the file `.env` beside `config`.
    /// A build with `--release` never does, so a file left behind changes nothing on a server.
    pub(crate) fn for_app(name: &str) -> Self {
        let loader = Self::new(env_form(name));
        match cfg!(debug_assertions) {
            true => loader.dotenv_path(".env"),
            false => loader,
        }
    }

    /// Also reads `.env` from the current directory or the nearest parent that has
    /// one. A real variable of the same name wins, and a missing file is fine.
    ///
    /// The values are used for loading only. They are not added to the process
    /// environment, so code that reads variables itself does not see them.
    ///
    /// As usual in `.env` files, `$NAME` is replaced unless the value is in single
    /// quotes.
    pub fn dotenv(mut self) -> Self {
        self.dotenv = Some(Dotenv::Search);
        self
    }

    /// Like [`dotenv`](Self::dotenv), but reads this file instead of searching.
    pub fn dotenv_path(mut self, path: impl Into<PathBuf>) -> Self {
        self.dotenv = Some(Dotenv::File(path.into()));
        self
    }

    /// The directory holding the YAML files. Defaults to `config`.
    pub fn config_dir(mut self, path: impl Into<PathBuf>) -> Self {
        self.config_dir = path.into();
        self
    }

    /// Names the environment, which selects `{name}.yaml`. Defaults to the value of
    /// `{PREFIX}_ENV`; if that is not set either, only `base.yaml` is read, and the rules of
    /// production apply.
    pub fn environment(mut self, name: impl Into<String>) -> Self {
        self.environment = Some(name.into());
        self
    }

    /// Keeps an old name working.
    ///
    /// `old` is a key path (`observability.log_level`) or a variable name in capitals
    /// (`MYAPP_LOGLEVEL`, `POSTGRES_DSN`). A key path also covers the variables spelled
    /// from it, and may name a whole section. `new` is a key path or a variable name.
    ///
    /// If both names are set in one file, or both in the environment, the new one wins.
    /// Between sources the usual order holds, so an old variable still overrides a new
    /// key in a file. Of several old names, the first declared wins.
    pub fn alias(mut self, old: impl Into<String>, new: impl Into<String>) -> Self {
        self.aliases.push((old.into(), new.into()));
        self
    }

    /// Accepts a prefixed variable that is not a setting, instead of reporting it as
    /// unknown. A trailing `*` matches any ending, such as `MYAPP_SERVICE_*` for the
    /// variables Kubernetes adds.
    pub fn ignore(mut self, name: impl Into<String>) -> Self {
        self.ignored.push(name.into());
        self
    }

    /// Uses these variables instead of the process environment, for tests.
    pub fn vars<K, V>(mut self, vars: impl IntoIterator<Item = (K, V)>) -> Self
    where
        K: Into<OsString>,
        V: Into<OsString>,
    {
        self.vars = Some(
            vars.into_iter()
                .map(|(k, v)| (k.into(), v.into()))
                .collect(),
        );
        self
    }

    /// Set one setting by its place, such as `server.port`. It counts more than every variable, and
    /// unlike there, an empty text is a value.
    pub(crate) fn set(mut self, key: &str, value: String) -> Self {
        let path: Vec<_> = key.split('.').map(str::to_owned).collect();
        let name = format!("{}__{}", self.prefix, joined(&path, "__"));
        self.set.push((name, value));
        self
    }

    /// Adds a section of the app's own, which [`load_config`](Self::load_config) reads from
    /// the same files and variables. [`Config::section`](crate::config::Config::section) gives
    /// it back.
    ///
    /// Each section needs its own type, and a name that dayzero does not use.
    pub fn section<T>(mut self, name: &'static str) -> Self
    where
        T: DeserializeOwned + Clone + Send + Sync + 'static,
    {
        self.sections.push(OwnSection::new::<T>(name));
        self
    }
}
