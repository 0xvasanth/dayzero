//! Running the routes without a web framework.

use crate::Result;
use crate::server::adapters::Mounted;
use crate::server::routes::{Needs, Service};

/// Its name, for the log.
pub(crate) const NAME: &str = "no web framework";

/// Without a framework there is nothing that a route could be written in.
#[derive(Clone, Default)]
pub(crate) struct NativeRoutes {}

impl NativeRoutes {
    pub fn needs(&self) -> Needs {
        Needs::default()
    }
}

pub(crate) async fn mount(own: Service) -> Result<Mounted> {
    Ok(Mounted::new(own))
}
