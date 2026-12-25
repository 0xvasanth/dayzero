//! Running the routes without a web framework.

use tower::ServiceExt;

use crate::server::adapters::connections::offer_connection;
use crate::server::adapters::{Server, Serving, connections};
use crate::{Error, Result};

/// A server without a web framework, for a process that only runs jobs and still answers the
/// addresses of its health and its metrics.
///
/// It runs every route of dayzero, but none that is written for a web framework.
#[derive(Debug, Clone, Copy, Default)]
pub struct Plain;

impl Server for Plain {
    const NAME: &'static str = "no web framework";

    async fn serve(self, app: Serving) -> Result<()> {
        let service = app.service.map_request(offer_connection);
        let timeout = app.config.header_timeout();
        connections::serve(app.listener, service, &app.shutdown, timeout)
            .await
            .map_err(|error| Error::from_service("server", &error, false))
    }
}
