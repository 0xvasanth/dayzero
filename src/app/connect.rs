//! Connects to every service that the app uses, and asks each one once whether it answers.

use crate::Result;
use std::any::TypeId;

use crate::app::App;
use crate::app::command::Command;
use crate::app::own::QUEUE;
use crate::clients::queue::Queue;
use crate::clients::{Clients, Planned, ask, close_on, database, plan, stop_or_warn};
use crate::config::Config;
use crate::runtime::{Health, HealthReport, Shutdown};

/// The services of an app, once they were asked.
pub(super) struct Connected {
    pub clients: Clients,
    /// Asks them again, for the health addresses.
    pub health: Health,
    /// What each one said the first time.
    pub first: HealthReport,
}

impl App {
    /// What the settings describe for this app.
    pub(crate) fn plan(&self, config: &Config) -> Vec<Planned> {
        let migrations = self.migrations.as_ref().map(|migrations| migrations.orm());
        let mut planned = plan(config);
        planned.extend(database::plan(config, &self.models, migrations));
        planned
    }

    /// Check that nothing is missing, connect, and ask. A service that the app needs and that
    /// does not answer stops the start.
    pub(super) async fn connect(
        &mut self,
        config: &Config,
        planned: Vec<Planned>,
        shutdown: &Shutdown,
        command: &Command,
    ) -> Result<Connected> {
        let connected = self.connect_settings(config, planned, shutdown, command);
        let mut connected = connected.await?;
        stop_or_warn(&connected.first)?;
        if self.needs_only_the_queue(command) {
            return Ok(connected);
        }
        let own = self.add_own(config, &mut connected, shutdown, command);
        let own = own.await?;
        stop_or_warn(&own)?;
        Ok(connected)
    }

    /// Check that nothing is missing, and connect what the settings describe. `planned` is all
    /// of that. Services that do not answer are in the report.
    pub(super) async fn connect_settings(
        &self,
        config: &Config,
        planned: Vec<Planned>,
        shutdown: &Shutdown,
        command: &Command,
    ) -> Result<Connected> {
        let mut clients = built_in(config, shutdown);
        let mistakes = self.mistakes(config, &planned, &clients, command);
        if !mistakes.is_empty() {
            return Err(self.refuse(&mistakes.join("\n")));
        }
        let mut used = self.used(planned);
        if self.needs_only_the_queue(command) {
            used.retain(|client| client.section == QUEUE);
        }
        let (health, refused) = clients.add_all(used).await;
        close_on(shutdown, &clients);
        let first = ask(&health, refused).await;
        Ok(Connected {
            clients,
            health,
            first,
        })
    }

    /// `retry` works while another service is away, which may be why the jobs failed. The app's
    /// own queue can be built from anything, so it needs all of it.
    fn needs_only_the_queue(&self, command: &Command) -> bool {
        matches!(command, Command::Retry(_)) && !self.provides(TypeId::of::<Queue>())
    }

    /// Leave out what the app does not use, and say so.
    fn used(&self, planned: Vec<Planned>) -> Vec<Planned> {
        let uses: Vec<_> = planned.iter().map(|one| self.uses(one, &planned)).collect();
        let mut used = Vec::new();
        for (client, is_used) in planned.into_iter().zip(uses) {
            if is_used {
                used.push(client);
                continue;
            }
            client.warn_if_left_out();
            let section = client.label();
            tracing::debug!(section, "not connected, because nothing asks for it");
        }
        used
    }
}

/// What every app has, whatever its settings say.
fn built_in(config: &Config, shutdown: &Shutdown) -> Clients {
    let mut clients = Clients::default();
    clients.insert(config.clone());
    clients.insert(shutdown.clone());
    #[cfg(feature = "metrics")]
    if let Some(metrics) = crate::metrics::Metrics::installed() {
        clients.insert(metrics);
    }
    clients
}
