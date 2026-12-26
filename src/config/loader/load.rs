//! Reading every source in order and building the app's settings.

use serde::de::DeserializeOwned;

use crate::config::loader::error::{Error, Mistake};
use crate::config::loader::file_check::FileCheck;
use crate::config::loader::merge::Above;
use crate::config::loader::options::Loader;
use crate::config::loader::probe::probe;
use crate::config::loader::read::Reader;
use crate::config::loader::report::Report;
use crate::config::loader::schema::{Schema, dayzero_setting};
use crate::config::loader::tree::{Leaves, empty};
use crate::config::loader::variables::Variables;
use crate::config::{Config, Environment, LogConfig, OwnSections};

impl Loader {
    /// Reads every source into a type of your own, which then needs no [`Config`].
    pub fn load<T: DeserializeOwned>(&self) -> Result<T, Error> {
        if !self.sections.is_empty() {
            let problem = "only `load_config` reads the sections added with `section`";
            return Err(Error::new(vec![Mistake::Setup(problem.into())]));
        }
        let schema = Schema::new(probe::<T>, Vec::new());
        self.read(&schema, |reader, _| reader.read(&[]))
    }

    /// Reads every source into [`Config`], with the sections added by
    /// [`section`](Self::section).
    pub fn load_config(&self) -> Result<Config, Error> {
        let own = self.sections.iter().map(|own| (own.name, own.probe));
        let schema = Schema::new(dayzero_setting, own.collect());
        self.read(&schema, |reader, environment| {
            let config: Option<Config> = reader.read(&[]);
            let mut own = OwnSections::default();
            for section in &self.sections {
                (section.read)(section.name, reader, &mut own);
            }
            let mut config = config?;
            config.log.fill_in_format(&environment);
            Some(Config {
                environment,
                own,
                ..config
            })
        })
    }

    /// Only the `log` section, also when there are mistakes elsewhere, so that they can be logged
    /// in the right format. What cannot be used in it is left out.
    pub(crate) fn log_settings(&self) -> LogConfig {
        // A mistake in the app's own sections would end the reading before it comes to the log.
        let loader = Self {
            sections: Vec::new(),
            ..self.clone()
        };
        let schema = Schema::new(dayzero_setting, Vec::new());
        let mut log = LogConfig::default();
        let mut environment = Environment::default();
        // Reading ends with an error in any case, because it builds nothing else.
        let _ = loader.read(&schema, |reader, named| {
            log = reader.read(&["log".to_owned()]).unwrap_or_default();
            environment = named;
            None::<()>
        });
        log.fill_in_format(&environment);
        log
    }

    /// The name that the environment was given, if any. An error if a `.env` file that cannot be
    /// read to its end may hold it.
    pub(crate) fn named_environment(&self) -> Result<Option<String>, Mistake> {
        let (variables, mistake) = self.variables();
        match (self.environment_name(&variables)?, mistake) {
            (None, Some(mistake)) => Err(mistake),
            (name, _) => Ok(name),
        }
    }

    /// The variables in effect, and what is wrong with a `.env` file.
    fn variables(&self) -> (Variables, Option<Mistake>) {
        let mut variables = Variables::new(self.vars.as_deref());
        let dotenv = self.dotenv.as_ref();
        let mistake = dotenv.and_then(|dotenv| variables.add_dotenv(dotenv).err());
        for (name, value) in &self.set {
            variables.set(name, value);
        }
        (variables, mistake)
    }

    /// Reads and checks every source, and lets `build` make the settings of them.
    fn read<T>(
        &self,
        schema: &Schema,
        build: impl FnOnce(&mut Reader<'_>, Environment) -> Option<T>,
    ) -> Result<T, Error> {
        let mut setup = self.setup_mistakes();
        let mut aliases = Vec::new();
        for alias in self.resolve_aliases(schema) {
            match alias {
                Ok(alias) => aliases.push(alias),
                Err(mistake) => setup.push(mistake),
            }
        }
        if !setup.is_empty() {
            return Err(Error::new(setup));
        }

        let mut report = Report::default();
        let mut leaves = Leaves::default();
        let (variables, mistake) = self.variables();
        if let Some(mistake) = mistake {
            report.incomplete = true;
            report.mistakes.push(mistake);
        }
        let name = self.environment_name(&variables).unwrap_or_else(|mistake| {
            report.incomplete = true;
            report.mistakes.push(mistake);
            None
        });
        let environment = name.as_deref().map(Environment::new).unwrap_or_default();

        let found = self.read_files(name.as_deref(), &aliases, schema, &mut leaves, &mut report);
        for (file, tree) in found.files.iter().zip(&found.trees) {
            let check = FileCheck {
                prefix: &self.prefix,
                is_production: environment.is_production(),
                schema,
                leaves: &leaves,
                file,
                tree,
            };
            check.run(&mut report);
        }
        let from_variables =
            self.variable_trees(&variables, schema, &aliases, &mut leaves, &mut report);
        let from_files = found.trees.into_iter().map(|tree| (tree, Above::File));
        let from_variables = from_variables.map(|tree| (tree, Above::Variables));
        let trees = from_files.chain(from_variables);

        let mut reader = Reader {
            tree: trees.fold(empty(), |below, (above, kind)| {
                schema.merge(&[], below, above, kind)
            }),
            leaves,
            files: &found.files,
            schema,
            report,
            hint: &|path| {
                self.missing_hint(
                    path,
                    schema,
                    &variables,
                    &aliases,
                    environment.is_production(),
                )
            },
        };
        let built = build(&mut reader, environment.clone());
        match built {
            Some(settings) if reader.report.mistakes.is_empty() => Ok(settings),
            _ => Err(Error::new(reader.report.mistakes)),
        }
    }
}
