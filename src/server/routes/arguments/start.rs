//! What only the functions at start can ask for.

use crate::Result;
use crate::app::Start;
use crate::clients::Clients;
use crate::config::Config;
use crate::runtime::Shutdown;
use crate::server::routes::Argument;

/// The settings of the app.
impl Argument<Start> for Config {
    async fn take(_: &mut Start, clients: &Clients) -> Result<Self> {
        clients.get()
    }
}

/// Says when the app stops, and runs what has to happen then.
impl Argument<Start> for Shutdown {
    async fn take(_: &mut Start, clients: &Clients) -> Result<Self> {
        clients.get()
    }
}
