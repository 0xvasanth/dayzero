//! What stands in for a real service inside this process. It is fine on a developer's machine,
//! and loses data in production.

use crate::app::App;
use crate::app::command::Command;
use crate::clients::{Planned, with_named};
use crate::config::{Config, Environment, QueueConfig, QueueKind};
use crate::server::routes::{Need, has_the_rules_of_production, refused_in_production, stand_ins};

impl App {
    /// Why the app cannot start with its stand-ins. Where they are fine, the log names them.
    pub(super) fn stand_ins(
        &self,
        config: &Config,
        planned: &[Planned],
        has: impl Fn(&Need) -> bool,
        command: &Command,
    ) -> Vec<String> {
        // One that the app replaces does no harm. One that it builds its own from is in use.
        let queue = config.queue.as_ref();
        let queue = queue.filter(|_| self.opens(planned, "queue", ""));
        let found = self.found_stand_ins(config, planned, queue, has);
        let apart = queue.and_then(|queue| self.queue_apart(queue, command));
        if config.environment.is_production() {
            // Whoever wrote `production` knows, and without a name the start says so anyway.
            let is_named = config.environment != Environment::default();
            let rules = (is_named && !found.is_empty())
                .then(|| has_the_rules_of_production(&config.environment));
            let refused = found.into_iter().map(refused_in_production);
            return refused.chain(apart).chain(rules).collect();
        }
        for what in found {
            tracing::info!("{what}. Production would not accept that");
        }
        apart.into_iter().collect()
    }

    fn found_stand_ins(
        &self,
        config: &Config,
        planned: &[Planned],
        queue: Option<&QueueConfig>,
        has: impl Fn(&Need) -> bool,
    ) -> Vec<String> {
        let queue = queue.and_then(|queue| queue.stand_in());
        let queue = queue.map(|what| format!("the section `queue` chooses {what}"));
        let mut found = Vec::from_iter(queue);
        let storages = config.storage.iter();
        for (name, section) in storages.flat_map(|main| with_named(main, &main.named)) {
            let what = section.own_stand_in();
            if let Some(what) = what.filter(|_| self.opens(planned, "storage", name)) {
                let section = match name {
                    "" => "storage".to_owned(),
                    name => format!("storage.named.{name}"),
                };
                found.push(format!("the section `{section}` chooses {what}"));
            }
        }
        for (who, needs) in self.askers() {
            found.extend(stand_ins(&who, &needs, &has));
        }
        found
    }

    /// Several programs cannot share a queue that is in the memory of one.
    fn queue_apart(&self, queue: &QueueConfig, command: &Command) -> Option<String> {
        let who = match command {
            Command::Serve | Command::Work if !self.jobs.names().is_empty() => {
                "`serve` and `work` cannot share it"
            }
            Command::Retry(_) => "`retry` cannot reach that of another program",
            _ => return None,
        };
        (queue.provider == QueueKind::Memory).then(|| {
            format!(
                "the section `queue` chooses a queue in memory, and {who}: use a provider such as \
                 `redis`"
            )
        })
    }
}
