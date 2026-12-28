//! The web frameworks that the routes run on. Nothing outside this folder names one.
//!
//! A framework is one file, which puts the routes into it. Dayzero opens the port, reads the
//! requests, and stops, in the same way for each.

#[cfg(feature = "axum")]
mod axum;
mod connections;
#[cfg(feature = "axum")]
mod native;
mod plain;
mod request_body;
#[cfg(test)]
mod tests;

use std::convert::Infallible;

use tokio::net::TcpListener;
use tower::util::BoxCloneSyncService;

use crate::clients::Clients;
use crate::config::ServerConfig;
use crate::runtime::Shutdown;
use crate::server::routes::{Needs, Request, Response, Service};
use crate::{Error, Result};

// The docs show it at the root of the crate, where an app takes them from.
#[doc(hidden)]
#[cfg(feature = "axum")]
pub use self::axum::Axum;
pub use self::plain::Plain;

/// A web framework that can run the routes of an app.
///
/// `App::server` takes one. It only puts the routes into the framework. The port, the time limits,
/// the stop and WebSockets are the same for all, so another framework is a type like this one:
///
/// ```
/// use dayzero::server::adapters::{Mounted, Server};
/// use dayzero::server::routes::Service;
/// use dayzero::{App, Clients, Result};
/// use tower::ServiceBuilder;
///
/// struct Tower;
///
/// impl Server for Tower {
///     const NAME: &'static str = "Tower";
///
///     async fn mount(self, routes: Service, _: &Clients) -> Result<Mounted> {
///         Ok(Mounted::new(ServiceBuilder::new().service(routes)))
///     }
/// }
///
/// let app = App::new("notes").server(Tower);
/// ```
pub trait Server: Sized + Send + Sync + 'static {
    /// Its name, for the log.
    const NAME: &'static str;

    /// What the routes written directly in this framework need, for the start check.
    fn needs(&self) -> Needs {
        Needs::default()
    }

    /// Put the routes of the app into this framework, together with those written directly in it.
    ///
    /// `App` calls this before it runs the first job, and for the command `check`, so this is the
    /// place to refuse what is wrong. The connection of a WebSocket is among the extensions of its
    /// request, which have to reach `routes`.
    fn mount(
        self,
        routes: Service,
        clients: &Clients,
    ) -> impl Future<Output = Result<Mounted>> + Send;
}

/// The whole app as one Tower service. Dayzero opens the port and hands it every request.
pub type Mounted = BoxCloneSyncService<Request, Response, Infallible>;

/// An open port, and what answers there.
///
/// `App` makes it. An app that keeps its own `main` can also run a server by itself:
///
#[cfg_attr(feature = "axum", doc = "```no_run")]
#[cfg_attr(not(feature = "axum"), doc = "```ignore")]
/// use dayzero::runtime::{Shutdown, ShutdownTimings};
/// use dayzero::server::adapters::Serving;
/// use dayzero::{Axum, prelude::*};
///
/// async fn hello() -> &'static str { "hello" }
///
/// # #[tokio::main]
/// # async fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let routes = Routes::new("/hello").get("/", hello, Access::Public);
/// let shutdown = Shutdown::on_signal(ShutdownTimings::default())?;
/// // Live events and WebSockets look for it there.
/// let mut clients = Clients::default();
/// clients.insert(shutdown.clone());
/// let service = routes.connect(&clients)?;
/// let listener = tokio::net::TcpListener::bind("127.0.0.1:8080").await?;
/// Serving::new(listener, service, shutdown.clone()).run(Axum).await?;
/// // Waits for WebSockets and other work in the background.
/// shutdown.run_cleanup().await;
/// # Ok(())
/// # }
/// ```
#[non_exhaustive]
pub struct Serving {
    /// The open port.
    pub listener: TcpListener,
    /// The app's routes, with everything that runs around them.
    pub service: Service,
    /// Says when to stop, and how long the open requests may take then.
    pub shutdown: Shutdown,
    /// The `server` section of the settings.
    pub config: ServerConfig,
    /// The app's clients, for routes written directly in the framework.
    pub clients: Clients,
}

impl Serving {
    /// Serve `service` on the open port `listener`, until `shutdown`. The settings are the usual
    /// ones and there are no clients: put yours into `config` and `clients`.
    pub fn new(listener: TcpListener, service: Service, shutdown: Shutdown) -> Self {
        Self {
            listener,
            service,
            shutdown,
            config: ServerConfig::default(),
            clients: Clients::default(),
        }
    }

    /// Answer requests on `server` until the app stops, and then finish the ones that are open.
    /// Background tasks and cleanup are left to the caller, see [`Shutdown::run_cleanup`].
    pub async fn run(self, server: impl Server) -> Result<()> {
        let mounted = tokio::select! {
            biased;
            mounted = server.mount(self.service.clone(), &self.clients) => mounted?,
            // The app's own functions build these routes, and may wait for something.
            () = self.shutdown.triggered() => return Ok(()),
        };
        self.answer(mounted).await
    }

    /// The same with routes that are already in their framework.
    pub(crate) async fn answer(self, mounted: Mounted) -> Result<()> {
        let timeout = self.config.header_timeout();
        connections::serve(self.listener, mounted, &self.shutdown, timeout)
            .await
            .map_err(|error| Error::from_service("server", &error, false))
    }
}
