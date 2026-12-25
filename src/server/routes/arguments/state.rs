//! What the app added itself, and all clients at once.

use crate::Result;
use crate::clients::Clients;
use crate::server::routes::{Argument, Needs};

/// Something the app added itself, with `App::provide` or `App::settings`.
#[derive(Debug, Clone, Copy, Default)]
pub struct State<T>(pub T);

impl<S: Send, T: Clone + Send + Sync + 'static> Argument<S> for State<T> {
    fn needs(needs: &mut Needs) {
        needs.state::<T>();
    }

    async fn take(_: &mut S, clients: &Clients) -> Result<Self> {
        clients.get().map(Self)
    }
}

/// All of them. The start check cannot see what a handler takes from here.
impl<S: Send> Argument<S> for Clients {
    async fn take(_: &mut S, clients: &Clients) -> Result<Self> {
        Ok(clients.clone())
    }
}
