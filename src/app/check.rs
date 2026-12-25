//! The part of the start check that needs no connection.

use crate::app::App;
use crate::app::command::Command;
use crate::clients::{Clients, Planned};
use crate::config::{Config, QueueKind, jobs::LONGEST_SQS_LEASE_SECS};
use crate::server::middleware::{HEALTH, READY};
use crate::server::routes::{Need, missing, takes_the_body};

impl App {
    /// Everything the app asks for and would not get, and everything that is wrong with its
    /// lists. `planned` is what the settings describe, and `built_in` what is always there.
    pub(super) fn mistakes(
        &self,
        config: &Config,
        planned: &[Planned],
        built_in: &Clients,
        command: &Command,
    ) -> Vec<String> {
        let connects = |need: &Need| {
            built_in.has(need.own, need.kind, need.name)
                || planned
                    .iter()
                    .any(|client| client.name == need.name && client.kinds.contains(&need.kind))
        };
        let has = |need: &Need| self.provides(need.own) || connects(need);

        let mut mistakes = self.routes.mistakes();
        mistakes.extend(self.jobs.mistakes());
        mistakes.extend(self.taken_addresses());
        for (who, needs) in self.askers() {
            mistakes.extend(missing(&who, &needs, self.caller.is_some(), has));
        }
        mistakes.extend(self.before_the_routes(has));
        mistakes.extend(self.own_clients(connects));
        mistakes.extend(self.missing_features(planned));
        if self.server.is_none() && !self.routes.table().is_empty() {
            let add = "the app has routes but names no web framework: add `App::server`";
            mistakes.push(add.to_owned());
        }
        if self.migrations.is_some() && config.database.is_none() {
            let add = "the app has migrations, but the settings have no section `database`";
            mistakes.push(add.to_owned());
        }
        mistakes.extend(self.lease_too_long(config, planned));
        mistakes.extend(self.unknown_job(command));
        mistakes.extend(self.stand_ins(config, planned, has, command));
        mistakes
    }

    /// What runs before every route: the layers of the app, and its question who is calling.
    /// What they ask for is checked, and they must leave the body to the route.
    fn before_the_routes(&self, has: impl Fn(&Need) -> bool) -> Vec<String> {
        let mut mistakes = Vec::new();
        for (at, layer) in self.layers.iter().enumerate() {
            mistakes.extend(takes_the_body(&layer.label(at), layer.needs()));
        }
        if let Some(function) = &self.caller {
            let who = "the function of `App::caller`";
            mistakes.extend(missing(who, &function.needs, false, has));
            mistakes.extend(takes_the_body(who, &function.needs));
        }
        mistakes
    }

    /// The app's own clients are built in the order given, so each one can use only those before
    /// it.
    fn own_clients(&self, connects: impl Fn(&Need) -> bool) -> Vec<String> {
        let mut mistakes = Vec::new();
        for (at, own) in self.provided.iter().enumerate() {
            let before = |need: &Need| self.provided[..at].iter().any(|own| own.kind == need.own);
            let who = format!("the app's own `{}`", own.what);
            let has = |need: &Need| before(need) || connects(need);
            mistakes.extend(missing(&who, &own.needs, self.caller.is_some(), has));
        }
        mistakes
    }

    /// Services that the app uses and this build cannot connect.
    fn missing_features(&self, planned: &[Planned]) -> Vec<String> {
        let used = planned.iter().filter(|one| self.uses(one, planned));
        used.filter_map(|one| one.left_out.clone()).collect()
    }

    /// No job would ever run, while the queue answers and the app says that all is well. The queue
    /// refuses it as well, but only when a worker asks for the first job.
    fn lease_too_long(&self, config: &Config, planned: &[Planned]) -> Option<String> {
        let queue = config.queue.as_ref()?;
        let (secs, most) = (config.jobs.lease_secs, LONGEST_SQS_LEASE_SECS);
        let is_wrong = queue.provider == QueueKind::Sqs && secs > most;
        // Jobs that wait in the app's own queue have nothing to do with SQS.
        let waits_in_sqs = !self.jobs.names().is_empty() && self.opens(planned, "queue", "");
        (is_wrong && waits_in_sqs)
            .then(|| format!("`jobs.lease_secs` is {secs}, and SQS takes at most {most}"))
    }

    /// A misspelt name would say that no job of this name has failed.
    fn unknown_job(&self, command: &Command) -> Option<String> {
        let Command::Retry(job) = command else {
            return None;
        };
        let names = self.jobs.names();
        if names.contains(&job.as_str()) {
            return None;
        }
        Some(match names.is_empty() {
            true => format!("there is no job `{job}`: the app has none, see `App::jobs`"),
            false => format!("there is no job `{job}`, only: {}", names.join(", ")),
        })
    }

    /// Routes of the app that nobody would ever reach.
    fn taken_addresses(&self) -> Vec<String> {
        let table = self.routes.table().into_iter();
        let taken = table.filter(|route| [HEALTH, READY].contains(&&*route.path));
        taken
            .map(|route| {
                let (method, path) = (route.method, route.path);
                format!(
                    "route {method} {path}: dayzero answers this address itself, see `App::health`"
                )
            })
            .collect()
    }
}
