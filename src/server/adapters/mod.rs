//! From the routes to an open port. Only `axum.rs` names the web framework.
//!
//! The framework gets the routes and gives back one Tower service. Dayzero opens the port, reads the
//! requests, and stops, so that is the same whatever the framework is.

#[cfg(feature = "axum")]
mod axum;
mod connections;
#[cfg(feature = "axum")]
mod native;
#[cfg(not(feature = "axum"))]
mod plain;
mod request_body;
#[cfg(test)]
mod tests;

use std::convert::Infallible;
use std::time::Duration;

use tokio::net::TcpListener;
use tower::util::BoxCloneSyncService;

use crate::runtime::Shutdown;
use crate::server::routes::{Request, Response, Service};
use crate::{Error, Result};

#[cfg(feature = "axum")]
pub(crate) use self::axum::{NAME, NativeRoutes, mount};
#[cfg(not(feature = "axum"))]
pub(crate) use self::plain::{NAME, NativeRoutes, mount};

/// The whole app as one Tower service, which gets every request.
pub(crate) type Mounted = BoxCloneSyncService<Request, Response, Infallible>;

impl Service {
    /// Answer requests on the open port `listener` until `shutdown`, and then finish the ones that
    /// are open. Background tasks and cleanup are left to the caller, see
    /// [`Shutdown::run_cleanup`].
    ///
    /// `App` does this by itself. It is for an app that keeps its own `main`:
    ///
    /// ```no_run
    /// use dayzero::prelude::*;
    /// use dayzero::runtime::{Shutdown, ShutdownTimings};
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
    /// service.serve(listener, &shutdown).await?;
    /// // Waits for WebSockets and other work in the background.
    /// shutdown.run_cleanup().await;
    /// # Ok(())
    /// # }
    /// ```
    pub async fn serve(self, listener: TcpListener, shutdown: &Shutdown) -> Result<()> {
        let timeout = self.header_timeout;
        let mounted = tokio::select! {
            biased;
            mounted = mount(self) => mounted?,
            // The app's own functions build the native routes, and may wait for something.
            () = shutdown.triggered() => return Ok(()),
        };
        serve(listener, mounted, shutdown, timeout).await
    }
}

/// The same with routes that are already in the framework.
pub(crate) async fn serve(
    listener: TcpListener,
    app: Mounted,
    shutdown: &Shutdown,
    header_timeout: Duration,
) -> Result<()> {
    let served = connections::serve(listener, app, shutdown, header_timeout).await;
    served.map_err(|error| Error::from_service("server", &error, false))
}
