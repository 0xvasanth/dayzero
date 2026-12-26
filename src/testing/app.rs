//! Starting an app inside a test.

use std::path::PathBuf;

use http::Method;

use crate::app::{App, Command, Ready};
use crate::clients::Clients;
use crate::config::{Config, QueueConfig, QueueKind};
use crate::jobs::Jobs;
use crate::observability::{self, log};
use crate::runtime::{Shutdown, ShutdownTimings};
use crate::testing::TestRequest;
use crate::testing::databases::Databases;
use crate::types::time_ordered_id;
use crate::{Error, Result};

/// An app that starts inside a test, without a port.
///
/// It is the app itself, with its routes, layers and clients. These things differ:
///
/// - The environment is `test`, so the settings come from `config/base.yaml`,
///   `config/test.yaml` if there is one, and the variables, in a debug build also those in `.env`.
///   After [`App::without_settings_files`] only the variables count.
/// - Each test gets a new, empty database on the same server, with the migrations run, and one
///   more for each other database in the settings. They are deleted at the end, also when the
///   test fails. The user in the settings needs the right to create one:
///   `ALTER USER notes CREATEDB`.
/// - Jobs wait in memory until [`finish_jobs`](RunningApp::finish_jobs) runs them.
/// - What the app keeps in Redis starts with a name of its own for each test.
/// - `cargo test` shows the logs of a test only if it fails.
///
/// Everything else is as the settings say. [`replace`](Self::replace) puts something else in
/// its place, such as files in a temporary folder.
///
/// ```
/// use dayzero::{prelude::*, server::adapters::Plain, testing::TestApp};
///
/// async fn save(files: Storage, Path(name): Path<String>, text: String) -> Result<()> {
///     files.put(&name, text).await?;
///     Ok(())
/// }
///
/// fn app() -> App {
///     let routes = Routes::new("/files").put("/{name}", save, Access::Public);
///     App::new("notes").server(Plain).routes(routes)
/// }
///
/// # #[tokio::main(flavor = "current_thread")]
/// # async fn main() -> Result<()> {
/// // In a function with `#[tokio::test]`:
/// let app = TestApp::new(app()).replace(Storage::temporary()).start().await?;
/// app.put("/files/list").body("milk").await.expect_status(200);
///
/// let files: Storage = app.clients().get()?;
/// assert_eq!(files.get("list", 100).await?, "milk");
/// # Ok(())
/// # }
/// ```
///
/// Routes written directly in a web framework are not part of it, because only the framework
/// can run them.
#[must_use = "it does nothing until `start`"]
pub struct TestApp {
    app: App,
}

/// An app that a [`TestApp`] started. It ends when this is dropped.
pub struct RunningApp {
    ready: Ready,
    jobs: Jobs,
    shutdown: Shutdown,
    // Last, because it is deleted when it is dropped, and the clients are still connected.
    _databases: Databases,
}

impl TestApp {
    /// The app of the program, as its `main` would run it.
    pub fn new(app: App) -> Self {
        Self {
            app: app.in_environment("test"),
        }
    }

    /// Use `client` instead of what the settings or the app itself would build. Nobody connects
    /// to a service that is replaced.
    ///
    /// The start asks `client` whether it answers, as it asks the one of the settings. For a
    /// `DbConn` that is not connected, set `database.required` to `false`. The app never closes
    /// it, so the test can go on using it.
    ///
    /// The type is the one that a handler asks for: `Storage`, `Storage<Avatars>`, or the `T`
    /// in `State<T>`.
    pub fn replace<T: Clone + Send + Sync + 'static>(mut self, client: T) -> Self {
        self.app = self.app.replace(client);
        self
    }

    /// Change one setting by its place in the settings, such as `server.body_limit_bytes`. An empty
    /// text is a value too, like `''` in a file.
    pub fn set(mut self, key: &str, value: impl ToString) -> Self {
        self.app = self.app.set(key, value.to_string());
        self
    }

    /// Look for the settings in this folder, and for `.env` beside it.
    ///
    /// Without this it is `config` in the folder of the package, because that is where
    /// `cargo test` runs the tests. A workspace whose packages share one folder says
    /// `config_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../config"))`.
    pub fn config_dir(mut self, folder: impl Into<PathBuf>) -> Self {
        self.app = self.app.config_dir(folder.into());
        self
    }

    /// Start the app. Everything that would stop its start stops this too.
    pub async fn start(mut self) -> Result<RunningApp> {
        let mut config = self.app.read_settings()?;
        let mistake = |error: log::InitError| Error::start(error.to_string());
        log::init_in_test(&config.log).map_err(mistake)?;
        apart_from_other_tests(&mut config);
        let databases = Databases::create(&self.app, &mut config).await?;

        let shutdown = Shutdown::new(ShutdownTimings::from(&config));
        let ready = match self.prepare(&config, &shutdown).await {
            Ok(ready) => ready,
            Err(error) => {
                // What has started already must not go on in the test.
                shutdown.run_cleanup().await;
                return Err(error);
            }
        };
        Ok(RunningApp {
            ready,
            jobs: self.app.jobs,
            shutdown,
            _databases: databases,
        })
    }

    async fn prepare(&mut self, config: &Config, shutdown: &Shutdown) -> Result<Ready> {
        observability::start(config, shutdown)?;
        let planned = self.app.plan(config);
        let command = Command::Everything;
        self.app.prepare(config, planned, shutdown, &command).await
    }
}

impl RunningApp {
    /// A `GET` request for this address. Add what it needs, and `await` it.
    pub fn get(&self, path: &str) -> TestRequest {
        self.request(Method::GET, path)
    }

    /// A `POST` request.
    pub fn post(&self, path: &str) -> TestRequest {
        self.request(Method::POST, path)
    }

    /// A `PUT` request.
    pub fn put(&self, path: &str) -> TestRequest {
        self.request(Method::PUT, path)
    }

    /// A `PATCH` request.
    pub fn patch(&self, path: &str) -> TestRequest {
        self.request(Method::PATCH, path)
    }

    /// A `DELETE` request.
    pub fn delete(&self, path: &str) -> TestRequest {
        self.request(Method::DELETE, path)
    }

    /// A request with any method.
    pub fn request(&self, method: Method, path: &str) -> TestRequest {
        TestRequest::new(self.ready.service.clone(), method, path)
    }

    /// The clients of the app, to look at what a request left behind.
    pub fn clients(&self) -> &Clients {
        &self.ready.clients
    }

    /// Run every job that waits, and those that they send, until none is left. Returns how many
    /// ran.
    ///
    /// A job that fails is not tried again: its error comes back here, and the job is among the
    /// failed ones. The next call goes on with the others.
    pub async fn finish_jobs(&self) -> Result<usize> {
        self.jobs.run_waiting(&self.ready.clients).await
    }

    /// Stop the app as a program would, for a test of `App::on_stop`. Other tests need not
    /// call it.
    pub async fn stop(self) {
        self.shutdown.trigger();
        self.shutdown.run_cleanup().await;
    }
}

impl Drop for RunningApp {
    /// Ends the tasks in the background, such as the health checks.
    fn drop(&mut self) {
        self.shutdown.trigger();
    }
}

/// Tests run at the same time, and share one Redis.
fn apart_from_other_tests(config: &mut Config) {
    let name = format!("test-{}", time_ordered_id());
    config.server.key_prefix.clone_from(&name);
    if let Some(cache) = &mut config.cache {
        cache.key_prefix = name;
    }
    if config.queue.is_some() {
        config.queue = Some(QueueConfig::new(QueueKind::Memory));
    }
}
