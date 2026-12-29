//! Runs an app as a program: the command, the signals, and the port.

use std::net::SocketAddr;

use tokio::net::TcpListener;
use tokio::runtime::{Handle, Runtime};

use crate::app::App;
use crate::app::command::{self, Command};
use crate::app::parts::ChosenServer;
use crate::app::settings::{log_error, log_refusal};
use crate::app::start::Ready;
use crate::config::{Config, LogFormat};
use crate::observability;
use crate::runtime::{Shutdown, ShutdownTimings};
use crate::server::adapters::{Plain, Serving};
use crate::{Error, Result};

impl App {
    /// Start the app, and return when it has stopped.
    ///
    /// It starts its own runtime, so `main` is a plain function. The first word after the
    /// program's name picks what this copy does:
    ///
    /// | Command | What it does |
    /// | --- | --- |
    /// | none | Everything in one process, for small apps |
    /// | `serve` | Takes requests |
    /// | `work` | Runs the jobs, and still answers the health addresses and that of the metrics |
    /// | `migrate` | Runs the migrations, and exits |
    /// | `check` | Tests the settings, the connections and the routes, and exits |
    /// | `retry <job>` | Sends the failed jobs of this name back to run again, and exits |
    ///
    /// The first three also answer at two health addresses. `/health` lists every service in use,
    /// and is a 200 as long as the program runs. `/health/ready` is the one for a load balancer: it
    /// is a 503 while a service that the app needs is away, and from the moment the app is told to
    /// stop.
    pub fn run(self) -> Result<()> {
        let command = Command::read(std::env::args().skip(1))?;
        if command == Command::Help {
            println!("{}", command::list());
            return Ok(());
        }
        if Handle::try_current().is_ok() {
            return Err(Error::start(
                "`App::run` starts its own runtime: remove `#[tokio::main]`, and make `main` a plain function",
            ));
        }
        let runtime = Runtime::new().map_err(|error| Error::start(error.to_string()))?;
        let result = runtime.block_on(self.execute(command));
        // Everything had its time. Dropping the runtime would wait for blocking work without a
        // limit.
        runtime.shutdown_background();
        result
    }

    async fn execute(self, command: Command) -> Result<()> {
        let config = self.read_settings();
        let config = config.inspect_err(|error| self.log_unreadable(error))?;
        let shutdown = Shutdown::on_signal(ShutdownTimings::from(&config));
        let shutdown = shutdown.map_err(|error| Error::start(error.to_string()))?;
        let observed = observability::start(&config, &shutdown);
        let observed = observed.map_err(|error| self.refuse(&error.message));
        observed.inspect_err(|error| log_refusal(&config.log, error))?;
        let writes_json = config.log.format == Some(LogFormat::Json);
        let mut result = self.carry_out(command, config, &shutdown).await;
        if let Err(error) = &mut result {
            error.log_context();
            if writes_json {
                log_error(error);
            }
        }
        shutdown.run_cleanup().await;
        result
    }

    async fn carry_out(
        mut self,
        command: Command,
        config: Config,
        shutdown: &Shutdown,
    ) -> Result<()> {
        if command.stays() {
            let planned = self.plan(&config);
            let ready = self.prepare(&config, planned, shutdown, &command);
            // Asked to stop before it was ready, it just stops.
            let ready = tokio::select! {
                ready = ready => ready?,
                () = shutdown.triggered() => return Ok(()),
            };
            return self.stay(ready, config, shutdown.clone(), &command).await;
        }
        tokio::select! {
            done = self.do_one_thing(&command, &config, shutdown) => done,
            () = shutdown.triggered() => Err(Error::start("stopped before it was done")),
        }
    }

    /// Take requests and jobs until the app stops.
    async fn stay(
        self,
        ready: Ready,
        config: Config,
        shutdown: Shutdown,
        command: &Command,
    ) -> Result<()> {
        // Without a port no job starts either, so a second copy on one machine does nothing.
        let (listener, address) = open_port(&config.server.addr()).await?;
        let server = self.server.filter(|_| command.takes_requests());
        let server = server.unwrap_or_else(|| ChosenServer::new(Plain));
        let (app, framework) = (self.name, server.name);
        // Nor for routes that the framework refuses.
        let mounted = tokio::select! {
            mounted = server.mount(&ready.service, &ready.clients) => mounted?,
            // The app's own functions build these routes, and may wait for something.
            () = shutdown.triggered() => return Ok(()),
        };
        if command.runs_jobs() {
            self.jobs.start(&ready.clients, &config.jobs, &shutdown)?;
        }
        tracing::info!(app, %address, framework, ?command, "ready");
        let mut serving = Serving::new(listener, ready.service, shutdown);
        (serving.config, serving.clients) = (config.server, ready.clients);
        let served = serving.answer(mounted).await;
        served.map_err(|error| error.into_start(framework))
    }
}

/// Also returns the address it got: with the port 0, the system picks a free one.
async fn open_port(address: &str) -> Result<(TcpListener, SocketAddr)> {
    let open = async {
        let listener = TcpListener::bind(address).await?;
        let address = listener.local_addr()?;
        Ok::<_, std::io::Error>((listener, address))
    };
    open.await.map_err(|error| {
        Error::start(format!(
            "cannot open {address}: {error}. See `server.host` and `server.port` in the settings"
        ))
    })
}
