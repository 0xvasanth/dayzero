//! What the app adds itself: its own clients, and the services it watches.

use std::any::TypeId;
use std::mem;

use crate::Result;
use crate::app::command::Command;
use crate::app::connect::Connected;
use crate::app::{App, Start};
#[cfg(feature = "clickhouse")]
use crate::clients::analytics::clickhouse::ClickHouse;
#[cfg(feature = "redis")]
use crate::clients::cache::Cache;
use crate::clients::cdn::Cdn;
#[cfg(feature = "seaorm")]
use crate::clients::database::seaorm;
#[cfg(feature = "toasty")]
use crate::clients::database::toasty;
use crate::clients::email::Email;
use crate::clients::encryption::Encryption;
#[cfg(feature = "gcp")]
use crate::clients::providers::gcp::Gcp;
#[cfg(feature = "redis")]
use crate::clients::providers::redis::Redis;
use crate::clients::queue::Queue;
use crate::clients::storage::Storage;
use crate::clients::{Clients, close_own_on};
use crate::config::Config;
#[cfg(feature = "kafka")]
use crate::kafka::KafkaProducer;
use crate::runtime::{CheckResult, Health, HealthCheck, HealthReport, Shutdown};

/// The name of the queue among the checks.
pub(super) const QUEUE: &str = "queue";

impl App {
    /// Build what the app adds itself, which can ask for the clients of the settings, and ask
    /// these services too. Returns only what they said that nobody has said before.
    pub(super) async fn add_own(
        &mut self,
        config: &Config,
        connected: &mut Connected,
        shutdown: &Shutdown,
        command: &Command,
    ) -> Result<HealthReport> {
        let clients = &mut connected.clients;
        if let Some(who_is_calling) = self.caller.take() {
            clients.insert(who_is_calling);
        }
        for own in &self.provided {
            let built = own.build.call(&mut Start::default(), clients).await;
            let add = built.map_err(|error| error.into_start(&own.function()))?;
            add(clients);
            if !own.handed_over {
                close_own_on(shutdown, clients, own.kind);
            }
        }
        // Settings that the app hands to its handlers may lack the name that its keys in Redis
        // start with.
        let own = clients.try_get::<Config>();
        if let Some(mut own) = own.filter(|own| own.server.key_prefix.is_empty()) {
            own.server.key_prefix.clone_from(&config.server.key_prefix);
            clients.insert(own);
        }
        // Also next to a client of the settings with the same name. It can be another service, and
        // one that is built around that client can need more than it.
        let mut checks = self.own_providers(config, clients);
        let services = connected.first.checks.len() + checks.len();
        let own = self.health.drain(..);
        checks.extend(own.map(|(name, step)| step.into_check(&name, clients).required(false)));

        let mut own = Health::new();
        for check in checks {
            own = own.check(check.clone());
            connected.health = mem::take(&mut connected.health).check(check);
        }
        let mut report = own.run().await;
        let asked = report.checks.clone();
        // The same reason twice would look like two services.
        let before = &connected.first.checks;
        report.checks.retain(|own| {
            let is_same = |known: &CheckResult| {
                (&known.name, known.required, &known.error) == (&own.name, own.required, &own.error)
            };
            !before.iter().any(is_same)
        });
        connected.first.checks.extend(asked);
        let missing = self.missing_queues(config, connected, services, command);
        report.checks.extend(missing.await);
        Ok(report)
    }

    /// The checks of clients of this library that the app built itself. The settings can still say
    /// whether the app needs them.
    fn own_providers(&self, config: &Config, clients: &Clients) -> Vec<HealthCheck> {
        /// What the section says, or `$usual` without one.
        macro_rules! required {
            ($section:ident, $usual:literal) => {
                config.$section.as_ref().map_or($usual, |own| own.required)
            };
        }
        let checks = [
            #[cfg(feature = "seaorm")]
            self.own_provider(clients, seaorm::health, required!(database, false)),
            #[cfg(feature = "toasty")]
            self.own_provider(clients, toasty::health, required!(database, false)),
            #[cfg(feature = "redis")]
            self.own_provider(clients, Redis::health, required!(redis, false)),
            #[cfg(feature = "redis")]
            self.own_provider(clients, Cache::health, required!(cache, true)),
            #[cfg(feature = "kafka")]
            self.own_provider(clients, KafkaProducer::health, required!(kafka, false)),
            #[cfg(feature = "clickhouse")]
            self.own_provider(clients, ClickHouse::health, required!(clickhouse, false)),
            #[cfg(feature = "gcp")]
            self.own_provider(clients, Gcp::health, false),
            self.own_provider(clients, Queue::health, required!(queue, true)),
            self.own_provider(
                clients,
                |own: &Storage| own.health(),
                required!(storage, false),
            ),
            self.own_provider(clients, Email::health, required!(email, false)),
            self.own_provider(clients, Encryption::health, required!(encryption, false)),
            self.own_provider(clients, Cdn::health, required!(cdn, false)),
        ];
        checks.into_iter().flatten().collect()
    }

    fn own_provider<C: Clone + Send + Sync + 'static>(
        &self,
        clients: &Clients,
        health: impl Fn(&C) -> HealthCheck,
        required: bool,
    ) -> Option<HealthCheck> {
        let own = clients.try_get::<C>();
        let own = own.filter(|_| self.provides(TypeId::of::<C>()));
        own.map(|client| health(&client).required(required))
    }

    /// Some providers need a queue for each job, which has to be created beforehand. After the
    /// first `services` checks come those that the app has named itself.
    async fn missing_queues(
        &self,
        config: &Config,
        connected: &Connected,
        services: usize,
        command: &Command,
    ) -> Option<CheckResult> {
        // The app's own queue comes last, and takes the place of the one before.
        let mut known = connected.first.checks.iter().take(services).rev();
        let queue = known.find(|check| check.name == QUEUE);
        let is_away = queue.is_some_and(|check| check.error.is_some());
        // A queue that does not answer is named already. And those of a new job must not keep
        // anybody from sending the jobs of another one back.
        if is_away || matches!(command, Command::Retry(_)) {
            return None;
        }
        let names = self.jobs.names();
        let queue = connected.clients.try_get::<Queue>();
        let queue = queue.filter(|_| !names.is_empty())?;
        let error = queue.check(&names).await.err()?;
        Some(CheckResult {
            name: QUEUE.to_owned(),
            required: config.queue.as_ref().is_none_or(|queue| queue.required),
            error: Some(error.to_string()),
        })
    }
}

#[cfg(test)]
mod tests {
    use async_trait::async_trait;

    use super::*;
    use crate::State;
    use crate::cdn::{CdnError, CdnProvider};
    use crate::clients::Planned;
    use crate::runtime::ShutdownTimings;

    /// A site that answers, or does not.
    struct Site(bool);

    #[async_trait]
    impl CdnProvider for Site {
        async fn forget(&self, _: &[&str]) -> Result<(), CdnError> {
            Ok(())
        }

        async fn ping(&self) -> Result<(), CdnError> {
            let away = || CdnError::InvalidConfig("no such site".into());
            self.0.then_some(()).ok_or_else(away)
        }
    }

    async fn connect(mut app: App, planned: Vec<Planned>) -> Result<Connected> {
        let shutdown = Shutdown::new(ShutdownTimings::default());
        let config = Config::default();
        let connected = app.connect(&config, planned, &shutdown, &Command::Everything);
        connected.await
    }

    /// What the checks of this name say, at the start and then at the health address.
    async fn said(connected: &Connected, name: &str) -> [Vec<bool>; 2] {
        let again = connected.health.run().await;
        [&connected.first, &again].map(|report| {
            let checks = report.checks.iter().filter(|check| check.name == name);
            checks.map(|check| check.error.is_none()).collect()
        })
    }

    /// Both are called `cdn`, and each can be another service.
    #[tokio::test]
    async fn a_client_of_the_app_is_asked_also_next_to_the_one_of_the_settings() {
        #[derive(Clone)]
        struct Pages(#[allow(dead_code, reason = "only built from it")] Cdn);

        let from_settings = || {
            let answers = || async { Ok::<_, String>(Cdn::new(Site(true))) };
            vec![Planned::client("cdn", false, Cdn::health, answers)]
        };
        let other = async || Ok(Cdn::new(Site(false)));
        for app in [
            // The one of the settings is there for something else.
            App::new("notes")
                .provide(async |State(cdn): State<Cdn>| Ok(Pages(cdn)))
                .provide(other),
            // Built around it, and it needs more than the one inside.
            App::new("notes").provide(async |_: State<Cdn>| Ok(Cdn::new(Site(false)))),
        ] {
            let connected = connect(app, from_settings()).await.unwrap();
            assert_eq!(
                said(&connected, "cdn").await,
                [[true, false], [true, false]]
            );
        }
        // Without one of its own, there is one to ask.
        let connected = connect(App::new("notes"), from_settings()).await.unwrap();
        assert_eq!(said(&connected, "cdn").await, [[true], [true]]);
    }
}
