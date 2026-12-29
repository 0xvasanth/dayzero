//! An app: what it consists of, and how it starts, runs and stops.

mod check;
mod command;
mod connect;
mod health;
mod in_test;
mod one_off;
mod own;
mod parts;
mod run;
mod settings;
mod stand_ins;
mod start;
mod uses;

use std::future::ready;

use serde::de::DeserializeOwned;

use crate::app::parts::{ChosenServer, Provided, Step};
use crate::clients::database::{Migrations, Models, Plan};
use crate::config::{Config, Loader};
use crate::context::Caller;
use crate::jobs::Jobs;
use crate::server::adapters::Server;
use crate::server::middleware::{IntoLayer, Layer};
use crate::server::routes::{Handler, Request, Routes, WhoIsCalling};
use crate::{Error, Result};

pub(crate) use command::Command;
pub(crate) use start::Ready;
pub use start::Start;

/// An app: its name, its routes, and everything dayzero brings around them.
///
#[cfg_attr(feature = "axum", doc = "```no_run")]
#[cfg_attr(not(feature = "axum"), doc = "```ignore")]
/// use dayzero::{Axum, prelude::*};
///
/// async fn hello() -> &'static str { "hello" }
///
/// fn app() -> App {
///     App::new("notes")
///         .server(Axum)
///         .routes(Routes::new("/hello").get("/", hello, Access::Public))
/// }
///
/// fn main() -> dayzero::Result<()> {
///     app().run()
/// }
/// ```
#[must_use = "an app does nothing until `run`"]
pub struct App {
    name: String,
    server: Option<ChosenServer>,
    caller: Option<WhoIsCalling>,
    layers: Vec<Layer>,
    provided: Vec<Provided>,
    routes: Routes,
    health: Vec<(String, Step)>,
    on_start: Vec<Step>,
    on_stop: Vec<Step>,
    loader: Loader,
    pub(crate) jobs: Jobs,
    migrations: Option<Plan>,
    models: Models,
}

impl App {
    /// An app with this name. The name is also the start of its environment variables, so
    /// `notes` reads `NOTES_ENV`.
    ///
    /// The settings are in the folder `config` and in variables, or only in variables: see
    /// [`without_settings_files`](Self::without_settings_files). For a developer's own machine, a
    /// debug build also takes variables from the file `.env` beside that folder. A real variable
    /// of the same name wins, and a build with `--release` never reads the file. Its values are
    /// for the settings only: code that reads the environment itself, such as the AWS SDK, does
    /// not see them.
    pub fn new(name: impl Into<String>) -> Self {
        let name = name.into();
        Self {
            loader: Loader::for_app(&name),
            name,
            server: None,
            caller: None,
            layers: Vec::new(),
            provided: Vec::new(),
            routes: Routes::default(),
            health: Vec::new(),
            on_start: Vec::new(),
            on_stop: Vec::new(),
            jobs: Jobs::new(),
            migrations: None,
            models: Models::default(),
        }
    }

    /// Read the section `name` of the settings into a type of the app's own. Handlers get it
    /// with [`State<T>`](crate::State).
    pub fn settings<T>(mut self, name: &'static str) -> Self
    where
        T: DeserializeOwned + Clone + Send + Sync + 'static,
    {
        self.loader = self.loader.section::<T>(name);
        let read = move |config: Config| {
            let missing = || Error::start(format!("the settings have no section `{name}`"));
            ready(config.section::<T>().cloned().ok_or_else(missing))
        };
        // Before the app's own clients, which may be built from it.
        self.provided.insert(0, Provided::new(read));
        self
    }

    /// Accept a variable that starts with the app's name and is not a setting. Otherwise it stops
    /// the start, because most such variables are misspelt settings. A `*` at the end stands for
    /// anything.
    ///
    /// ```
    /// use dayzero::App;
    ///
    /// // The build server sets NOTES_BUILD_SHA and NOTES_BUILD_NUMBER.
    /// let app = App::new("notes").ignore_variable("NOTES_BUILD_*");
    /// ```
    pub fn ignore_variable(mut self, name: impl Into<String>) -> Self {
        self.loader = self.loader.ignore(name);
        self
    }

    /// The changes to the app's tables: SeaORM's `Migrator`, or `toasty::embed_migrations!()`.
    /// They run at start, once every service has answered and before [`on_start`](Self::on_start).
    /// Copies of the app that start together take turns.
    pub fn migrations<Db>(mut self, migrations: impl Migrations<Db>) -> Self {
        self.migrations = Some(migrations.plan());
        self
    }

    /// The app's models, which Toasty has to know: `toasty::models!(crate::*)`.
    #[cfg(feature = "toasty")]
    pub fn models(mut self, models: impl Into<Models>) -> Self {
        self.models = models.into();
        self
    }

    /// Add jobs and their handlers. Call it once for each part of the app.
    pub fn jobs(mut self, jobs: Jobs) -> Self {
        self.jobs = self.jobs.and(jobs);
        self
    }

    /// The web framework that the routes run on: `Axum`, or one of your own that is a
    /// [`Server`].
    pub fn server<S: Server>(mut self, server: S) -> Self {
        self.server = Some(ChosenServer::new(server));
        self
    }

    /// Add routes. Call it once for each part of the app.
    pub fn routes(mut self, routes: Routes) -> Self {
        self.routes = self.routes.nest(routes);
        self
    }

    /// The function that turns a request into a [`Caller`], or into nobody. Every access rule
    /// uses it.
    pub fn caller<Args: 'static>(
        mut self,
        function: impl Handler<Request, Args, Output = Result<Option<Caller>>>,
    ) -> Self {
        self.caller = Some(WhoIsCalling::new(function));
        self
    }

    /// Put a layer around the whole app: one of this library, one of Tower, or a function.
    /// The one added last runs first.
    ///
    /// The answer of `server.time_limit_secs` is made outside of these layers. If a page of
    /// another origin has to read it, give its routes a shorter
    /// [`time_limit`](crate::server::middleware::time_limit) of their own.
    pub fn layer<Kind>(mut self, layer: impl IntoLayer<Kind>) -> Self {
        self.layers.push(layer.into_layer());
        self
    }

    /// Add a client or a value of your own. `build` runs at start and can ask for settings
    /// and clients like a handler does. Routes and jobs get the result with
    /// [`State<T>`](crate::State).
    ///
    /// When `T` is one of this library's clients, such as `Storage`, it takes the place of the
    /// one from the settings, and is watched and closed like it. One with a name, such as
    /// `Storage<Avatars>`, does so for whoever asks for it, but nobody watches or closes it: add
    /// a check with [`health`](Self::health), and close a database in [`on_stop`](Self::on_stop).
    ///
    /// The migrations have not run by then. What reads a table at start belongs into
    /// [`on_start`](Self::on_start).
    pub fn provide<T, Args, H>(mut self, build: H) -> Self
    where
        T: Clone + Send + Sync + 'static,
        Args: 'static,
        H: Handler<Start, Args, Output = Result<T>>,
    {
        self.provided.push(Provided::new(build));
        self
    }

    /// Watch a service of your own. Its state shows at the address `/health`, and is `failing`
    /// while `check` returns an error or takes longer than two seconds. The app starts and goes on
    /// taking requests without it, so `/health/ready`, which a load balancer asks, does not
    /// change. To insist on a service, ask it in [`on_start`](Self::on_start). Several checks of
    /// one name show as one, which is `failing` while any of them is.
    pub fn health<Args: 'static>(
        mut self,
        name: impl Into<String>,
        check: impl Handler<Start, Args, Output = Result<()>>,
    ) -> Self {
        let name = name.into();
        let step = Step::new("health", format!("the check of `{name}`"), check);
        self.health.push((name, step));
        self
    }

    /// Do something once every client is connected, and before the first request or job. An
    /// error stops the start. These functions run one after the other, in the order given.
    ///
    /// Work that goes on while the app runs belongs into
    /// [`Shutdown::spawn`](crate::runtime::Shutdown::spawn).
    pub fn on_start<Args: 'static>(
        mut self,
        function: impl Handler<Start, Args, Output = Result<()>>,
    ) -> Self {
        let place = format!("function {}", self.on_start.len() + 1);
        self.on_start.push(Step::new("on_start", place, function));
        self
    }

    /// Do something when the last request and job have ended and the connections are still
    /// open. An error or a panic is logged, and the next function runs. All of them together have
    /// the time that cleaning up may take, five seconds unless changed. If a function of
    /// [`on_start`](Self::on_start) stops the start, none of these runs.
    pub fn on_stop<Args: 'static>(
        mut self,
        function: impl Handler<Start, Args, Output = Result<()>>,
    ) -> Self {
        let place = format!("function {}", self.on_stop.len() + 1);
        self.on_stop.push(Step::new("on_stop", place, function));
        self
    }
}
