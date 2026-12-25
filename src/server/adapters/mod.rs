//! The web frameworks that open the port. Nothing outside this folder names one.

#[cfg(feature = "actix")]
pub(crate) mod actix;
#[cfg(feature = "axum")]
mod axum;
mod connections;
#[cfg(any(feature = "actix", feature = "axum"))]
mod native;
mod plain;
mod request_body;
#[cfg(test)]
mod tests;

use tokio::net::TcpListener;

use crate::clients::Clients;
use crate::config::ServerConfig;
use crate::runtime::Shutdown;
use crate::server::routes::{Needs, Service};

// The docs show these two at the root of the crate, where an app takes them from.
#[doc(hidden)]
#[cfg(feature = "actix")]
pub use self::actix::Actix;
#[doc(hidden)]
#[cfg(feature = "axum")]
pub use self::axum::Axum;
pub use self::plain::Plain;

/// A web framework that can run the routes of an app.
///
/// `App::server` takes one. The same tests run against each of them, so a route behaves the
/// same on all.
pub trait Server: Sized + Send + Sync + 'static {
    /// Its name, for the log.
    const NAME: &'static str;

    /// What the routes written directly in this framework need, for the start check.
    fn needs(&self) -> Needs {
        Needs::default()
    }

    /// Build what can still turn out wrong, such as the routes written directly in this framework.
    /// `App` calls this before it runs the first job, and for the command `check`. Without it,
    /// [`serve`](Self::serve) does that work.
    fn prepare(
        self,
        service: &Service,
        clients: &Clients,
    ) -> impl Future<Output = crate::Result<Self>> + Send {
        let _ = (service, clients);
        async { Ok(self) }
    }

    /// Answer requests until the app stops, and then finish the ones that are open. Background
    /// tasks and cleanup are left to the caller, see [`Shutdown::run_cleanup`].
    fn serve(self, app: Serving) -> impl Future<Output = crate::Result<()>> + Send;
}

/// What a [`Server`] gets to work with.
///
/// `App` makes it. An app that keeps its own `main` can also run a server by itself:
///
#[cfg_attr(feature = "axum", doc = "```no_run")]
#[cfg_attr(not(feature = "axum"), doc = "```ignore")]
/// use dayzero::runtime::{Shutdown, ShutdownTimings};
/// use dayzero::server::adapters::{Server, Serving};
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
/// Axum.serve(Serving::new(listener, service, shutdown.clone())).await?;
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
}
