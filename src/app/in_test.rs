//! What a test may change about an app before it starts.

use std::any::TypeId;
use std::future::ready;
use std::path::PathBuf;

use crate::app::App;
use crate::app::parts::Provided;
#[cfg(any(feature = "seaorm", feature = "toasty"))]
use crate::clients::Planned;

impl App {
    pub(crate) fn in_environment(mut self, name: &str) -> Self {
        self.loader = self.loader.environment(name);
        self
    }

    /// Counts more than a variable of the process.
    pub(crate) fn set(mut self, key: &str, value: String) -> Self {
        self.loader = self.loader.set(key, value);
        self
    }

    pub(crate) fn replace<T: Clone + Send + Sync + 'static>(mut self, client: T) -> Self {
        self.provided.retain(|own| own.kind != TypeId::of::<T>());
        let mut given = Provided::new(move || ready(Ok(client.clone())));
        given.handed_over = true;
        // First, because the app's own clients may be built from it.
        self.provided.insert(0, given);
        self
    }

    /// Look for the settings in this folder, and for `.env` beside it.
    pub(crate) fn config_dir(mut self, folder: PathBuf) -> Self {
        // A release build reads no such file.
        if self.loader.dotenv.is_some() {
            self.loader = self.loader.dotenv_path(folder.with_file_name(".env"));
        }
        self.loader = self.loader.config_dir(folder);
        self
    }

    /// Whether the app opens a database of the settings, or changes its tables.
    #[cfg(any(feature = "seaorm", feature = "toasty"))]
    pub(crate) fn opens_a_database(&self, planned: &[Planned]) -> bool {
        let mut databases = planned.iter().filter(|one| one.section == "database");
        self.migrations.is_some() || databases.any(|one| self.uses(one, planned))
    }

    /// Whether the test brings the database of this name, so that nobody opens that of the
    /// settings. One that the app opens itself, from the address in the settings, does not count.
    #[cfg(any(feature = "seaorm", feature = "toasty"))]
    pub(crate) fn is_handed_over(&self, planned: &[Planned], name: &str) -> bool {
        let changes_it = name.is_empty() && self.migrations.is_some();
        let same = |one: &&Planned| one.section == "database" && one.name == name;
        let mut instead = planned
            .iter()
            .filter(same)
            .filter_map(|one| self.replaced_by(one));
        !changes_it && !self.opens(planned, "database", name) && instead.any(|own| own.handed_over)
    }
}
