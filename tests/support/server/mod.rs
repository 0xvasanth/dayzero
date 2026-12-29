//! Runs routes on a real port.
//!
//! ```ignore
//! let server = serve(service).await;
//! // ... talk to `server.addr`
//! server.stop().await;
//! ```
#![allow(dead_code, unreachable_pub)]

pub mod wire;

use std::net::SocketAddr;
use std::time::Duration;

use dayzero::runtime::{Shutdown, ShutdownTimings};
use dayzero::server::routes::Service;
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use tokio::time::timeout;

/// Longer than anything here should take; only reached when a test fails.
pub const LIMIT: Duration = Duration::from_secs(10);

/// Start a server that stops without a delay.
pub async fn serve(service: Service) -> Running {
    serve_until(service, Shutdown::new(no_delay())).await
}

/// Start a server that runs until this shutdown.
pub async fn serve_until(service: Service, shutdown: Shutdown) -> Running {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let stop = shutdown.clone();
    let task = tokio::spawn(async move { service.serve(listener, &stop).await });
    Running {
        addr,
        shutdown,
        task,
    }
}

/// No drain delay, and more time to finish than any test needs.
pub fn no_delay() -> ShutdownTimings {
    ShutdownTimings {
        drain_delay: Duration::ZERO,
        ..ShutdownTimings::default()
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
