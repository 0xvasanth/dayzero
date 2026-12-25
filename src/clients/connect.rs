//! Builds every client that the settings describe.

use std::any::TypeId;
use std::fmt::Display;

use futures::future::{BoxFuture, FutureExt, join_all};

use crate::Result;
use crate::clients::ask::{ask, stop_or_warn};
use crate::clients::{Clients, plan::plan};
use crate::config::Config;
use crate::runtime::{Health, HealthCheck};

/// A client that the settings describe, before it is connected.
pub(crate) struct Planned {
    /// The section it stands in, such as `storage`.
    pub(crate) section: &'static str,
    /// Its key under `named`, empty for the main one.
    pub(crate) name: String,
    /// What a handler can ask for. First what the section is for, such as `Storage`, and then
    /// the provider's own client, such as `S3`.
    pub(crate) kinds: Vec<TypeId>,
    /// When to connect it, if nothing in the app asks for it.
    pub(crate) unasked: Unasked,
    /// Why this build cannot connect it: a feature is missing.
    pub(crate) left_out: Option<String>,
    connect: Connect,
}

/// What happens to a client of the settings that nothing in the app asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Unasked {
    /// It is connected all the same, because its section turns it on.
    Connect,
    /// It is connected, unless the app asks for another client of the same section. This is for
    /// a database, of which two ORMs would each open a pool.
    ConnectIfAlone,
    /// It is left out, because its section is also there for other reasons.
    LeaveOut,
}

/// Gets the client's name under `named`.
type Connect = Box<dyn FnOnce(String) -> BoxFuture<'static, Result<Connected, String>> + Send>;

/// Puts a client among the others.
type Add = Box<dyn FnOnce(&mut Clients) + Send>;

/// A client that is ready to use.
pub(crate) struct Connected {
    add: Vec<Add>,
    health: Option<HealthCheck>,
}

impl Planned {
    /// `connect` runs once, and fails only when the settings are wrong or when a service that
    /// the app cannot do without does not answer.
    pub(crate) fn new<Fut, E>(
        section: &'static str,
        name: &str,
        kinds: impl Into<Vec<TypeId>>,
        connect: impl FnOnce(String) -> Fut + Send + 'static,
    ) -> Self
    where
        Fut: Future<Output = Result<Connected, E>> + Send + 'static,
        E: Display,
    {
        let connect = move |name| async move { connect(name).await.map_err(|e| e.to_string()) };
        Self {
            section,
            name: name.to_owned(),
            kinds: kinds.into(),
            unasked: Unasked::Connect,
            left_out: None,
            connect: Box::new(move |name| connect(name).boxed()),
        }
    }

    /// The same for a section that sets up one client. `required` says whether the app needs an
    /// answer from the service.
    #[allow(dead_code, reason = "only features have such a service")]
    pub(crate) fn client<C, Fut, E>(
        section: &'static str,
        required: bool,
        health: fn(&C) -> HealthCheck,
        connect: impl FnOnce() -> Fut + Send + 'static,
    ) -> Self
    where
        C: Clone + Send + Sync + 'static,
        Fut: Future<Output = Result<C, E>> + Send + 'static,
        E: Display,
    {
        Self::new(section, "", [TypeId::of::<C>()], move |name| async move {
            let client = connect().await?;
            let check = health(&client).required(required);
            Ok::<_, E>(Connected::client(&name, client).health(check))
        })
    }

    pub(crate) fn unasked(mut self, unasked: Unasked) -> Self {
        self.unasked = unasked;
        self
    }

    /// Mark one that this build cannot connect. That only matters to an app that asks for it.
    pub(crate) fn left_out(mut self, reason: String) -> Self {
        self.left_out = Some(reason);
        self
    }

    /// A section whose client is not even part of this build, so nothing can ask for it.
    #[allow(dead_code, reason = "with every feature there is no such section")]
    pub(crate) fn unknown(section: &'static str, name: &str, reason: String) -> Self {
        let refuse = |_| async { Err::<Connected, _>("not built in") };
        Self::new(section, name, [], refuse).left_out(reason)
    }

    /// Say that a section does nothing in this build.
    pub(crate) fn warn_if_left_out(&self) {
        if let Some(reason) = &self.left_out {
            tracing::warn!(
                section = self.label(),
                "{reason}. Nothing asks for it so far"
            );
        }
    }

    /// As it is written in the settings: `storage`, or `storage.named.avatars`.
    pub(crate) fn label(&self) -> String {
        match self.name.as_str() {
            "" => self.section.to_owned(),
            name => format!("{}.named.{name}", self.section),
        }
    }
}

impl Connected {
    /// Puts `client` among the others, under `name` if it has one.
    pub(crate) fn client<C: Clone + Send + Sync + 'static>(name: &str, client: C) -> Self {
        let connected = Self {
            add: Vec::new(),
            health: None,
        };
        connected.also(name, Some(&client))
    }

    /// Another client of the same service, such as the one of its provider.
    pub(crate) fn also<C>(mut self, name: &str, client: Option<&C>) -> Self
    where
        C: Clone + Send + Sync + 'static,
    {
        if let Some(client) = client.cloned() {
            let name = name.to_owned();
            let add = move |clients: &mut Clients| clients.insert_named(&name, client);
            self.add.push(Box::new(add));
        }
        self
    }

    pub(crate) fn health(mut self, check: HealthCheck) -> Self {
        self.health = Some(check);
        self
    }
}

impl Clients {
    /// Connect to every service that the settings describe. `App` does this by itself, so it is
    /// for an app that keeps its own `main`.
    ///
    /// It asks each service whether it answers, and reports everything that is wrong at once. One
    /// that is `required` and does not answer is an error, and any other a warning in the log.
    /// The checks are in the list too, as [`Health`], and so is `config`: the
    /// routes take the limits of the section `server` from there.
    ///
    /// Some things are not in the list. Add them with [`insert`](Self::insert) before
    /// `Routes::connect`:
    ///
    /// - The [`Shutdown`](crate::runtime::Shutdown) of the app. Without it, live events and
    ///   WebSockets do not end when the app stops. At the end, `main` calls
    ///   [`run_cleanup`](crate::runtime::Shutdown::run_cleanup), which waits for them and for work
    ///   behind `idempotency`.
    /// - `Redis` and `Gcp` themselves, and the database with one of the two ORMs, because only the
    ///   app knows whether it uses them. Open them with their own `connect`. One with a name goes
    ///   in with [`insert_named`](Self::insert_named). Without `Redis`, each copy of the app
    ///   counts a rate limit alone.
    pub async fn connect(config: &Config) -> Result<Self> {
        let mut clients = Self::default();
        let mut planned = plan(config);
        planned.iter().for_each(Planned::warn_if_left_out);
        planned.retain(|one| one.left_out.is_none() && one.unasked != Unasked::LeaveOut);
        let (health, refused) = clients.add_all(planned).await;
        stop_or_warn(&ask(&health, refused).await)?;
        clients.insert(health);
        // The routes and layers take their limits from the section `server`.
        clients.insert(config.clone());
        Ok(clients)
    }

    /// Connect all of these at the same time. Also returns those that could not be connected, by
    /// their place in the settings, and why.
    pub(crate) async fn add_all(
        &mut self,
        planned: Vec<Planned>,
    ) -> (Health, Vec<(String, String)>) {
        let connecting = planned.into_iter().map(|client| async move {
            let label = client.label();
            (label, (client.connect)(client.name).await)
        });
        let (mut health, mut refused) = (Health::new(), Vec::new());
        for (label, connected) in join_all(connecting).await {
            match connected {
                Ok(connected) => {
                    connected.add.into_iter().for_each(|add| add(self));
                    let check = connected.health.map(|check| check.named(label));
                    health = check.into_iter().fold(health, Health::check);
                }
                Err(error) => refused.push((label, error)),
            }
        }
        (health, refused)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn number(
        section: &'static str,
        name: &'static str,
        value: Result<u8, &'static str>,
    ) -> Planned {
        Planned::new(
            section,
            name,
            [TypeId::of::<u8>()],
            move |name| async move {
                let check = HealthCheck::new(section, || async { Ok::<_, String>(()) });
                Ok::<_, &str>(Connected::client(&name, value?).health(check))
            },
        )
    }

    #[tokio::test]
    async fn every_client_is_added_under_its_name_with_its_health_check() {
        let mut clients = Clients::default();
        let planned = vec![
            number("storage", "", Ok(1)),
            number("storage", "avatars", Ok(2)),
        ];
        let (health, _) = clients.add_all(planned).await;
        assert_eq!(clients.get::<u8>().unwrap(), 1);
        assert_eq!(clients.named::<u8>("avatars").unwrap(), 2);
        let names: Vec<_> = health
            .run()
            .await
            .checks
            .into_iter()
            .map(|c| c.name)
            .collect();
        assert_eq!(names, ["storage", "storage.named.avatars"]);
    }

    #[tokio::test]
    async fn everything_that_fails_is_reported_at_once_and_by_its_place_in_the_settings() {
        let planned = vec![
            number("queue", "", Err("refused")),
            number("cache", "", Ok(1)),
            number("storage", "avatars", Err("no such bucket")),
        ];
        let mut clients = Clients::default();
        let (_, refused) = clients.add_all(planned).await;
        let expected = [
            ("queue", "refused"),
            ("storage.named.avatars", "no such bucket"),
        ];
        assert_eq!(refused, expected.map(|(who, why)| (who.into(), why.into())));
        assert_eq!(clients.get::<u8>().unwrap(), 1);
    }
}
