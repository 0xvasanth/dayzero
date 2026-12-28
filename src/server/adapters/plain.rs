//! Running the routes without a web framework.

use crate::Result;
use crate::clients::Clients;
use crate::server::adapters::{Mounted, Server};
use crate::server::routes::Service;

/// A server without a web framework, for a process that only runs jobs and still answers the
/// addresses of its health and its metrics.
///
/// It runs every route of dayzero, but none that is written for a web framework.
#[derive(Debug, Clone, Copy, Default)]
pub struct Plain;

impl Server for Plain {
    const NAME: &'static str = "no web framework";

    async fn mount(self, routes: Service, _: &Clients) -> Result<Mounted> {
        Ok(Mounted::new(routes))
    }
}
