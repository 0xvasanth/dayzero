//! Runs routes on a real port, with every web framework and without one.
//!
//! ```ignore
//! for framework in Framework::ALL {
//!     let server = framework.serve(service.clone()).await;
//!     // ... talk to `server.addr`
//!     server.stop().await;
//! }
//! ```
#![allow(dead_code, unreachable_pub)]

pub mod wire;

use std::net::SocketAddr;
use std::time::Duration;

use dayzero::runtime::{Shutdown, ShutdownTimings};
use dayzero::server::adapters::{Plain, Server, Serving};
use dayzero::server::routes::Service;
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use tokio::time::timeout;

/// Longer than anything here should take; only reached when a test fails.
pub const LIMIT: Duration = Duration::from_secs(10);

/// What runs the routes. The same tests run on each of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Framework {
    Plain,
    #[cfg(feature = "axum")]
    Axum,
    #[cfg(feature = "actix")]
    Actix,
}

impl Framework {
    /// A new web framework joins this list.
    pub const ALL: &[Self] = &[
        Self::Plain,
        #[cfg(feature = "axum")]
        Self::Axum,
        #[cfg(feature = "actix")]
        Self::Actix,
    ];

    /// Start a server that stops without a delay.
    pub async fn serve(self, service: Service) -> Running {
        self.serve_with(service, no_delay(), |_| {}).await
    }

    /// Start a server with these timings, after `change` has seen what it gets.
    pub async fn serve_with(
        self,
        service: Service,
        timings: ShutdownTimings,
        change: impl FnOnce(&mut Serving),
    ) -> Running {
        match self {
            Self::Plain => start(Plain, service, timings, change).await,
            #[cfg(feature = "axum")]
            Self::Axum => start(dayzero::Axum, service, timings, change).await,
            #[cfg(feature = "actix")]
            Self::Actix => start(dayzero::Actix, service, timings, change).await,
        }
    }
}

/// No drain delay, and more time to finish than any test needs.
pub fn no_delay() -> ShutdownTimings {
    ShutdownTimings {
        drain_delay: Duration::ZERO,
        ..ShutdownTimings::default()
    }
}

/// Start any server, for example one with native routes.
pub async fn start(
    server: impl Server,
    service: Service,
    timings: ShutdownTimings,
    change: impl FnOnce(&mut Serving),
) -> Running {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let shutdown = Shutdown::new(timings);
    let mut serving = Serving::new(listener, service, shutdown.clone());
    change(&mut serving);
    let task = tokio::spawn(server.serve(serving));
    Running {
        addr,
        shutdown,
        task,
    }
}

/// A server that answers on `addr`.
pub struct Running {
    pub addr: SocketAddr,
    pub shutdown: Shutdown,
    pub task: JoinHandle<dayzero::Result<()>>,
}

impl Running {
    /// The address of a page: `http://127.0.0.1:1234/notes`.
    pub fn url(&self, path: &str) -> String {
        format!("http://{}{path}", self.addr)
    }

    /// Stop the server, and wait until it has.
    pub async fn stop(self) {
        self.shutdown.trigger();
        self.stopped().await;
    }

    /// Wait until the server has stopped by itself.
    pub async fn stopped(self) {
        let ended = timeout(LIMIT, self.task).await;
        ended.expect("the server did not stop").unwrap().unwrap();
        let again = tokio::net::TcpStream::connect(self.addr).await;
        assert!(again.is_err(), "still accepting connections");
    }
}
