//! The commands that do one thing and exit. They print for the person who typed them.

use std::mem;

use crate::app::App;
use crate::app::command::Command;
use crate::app::health::fails;
use crate::app::own::QUEUE;
use crate::clients::Clients;
use crate::clients::queue::Queue;
use crate::config::Config;
use crate::runtime::{CheckResult, HealthReport, Shutdown};
use crate::{Error, Result};

impl App {
    pub(super) async fn do_one_thing(
        &mut self,
        command: &Command,
        config: &Config,
        shutdown: &Shutdown,
    ) -> Result<()> {
        match command {
            Command::Migrate => self.migrate_only(config).await,
            Command::Retry(job) => {
                let planned = self.plan(config);
                let connected = self.connect(config, planned, shutdown, command).await?;
                let sent = connected.clients.get::<Queue>()?.retry_failed(job).await;
                let sent = sent.map_err(|error| {
                    Error::start(format!(
                        "the failed jobs of `{job}` cannot run again: {error}"
                    ))
                })?;
                println!(
                    "{sent} {} of `{job}` will run again",
                    plural(sent, "failed job")
                );
                Ok(())
            }
            _ => self.check(command, config, shutdown).await,
        }
    }

    async fn migrate_only(&self, config: &Config) -> Result<()> {
        let (Some(_), Some(_)) = (&self.migrations, &config.database) else {
            return Err(self.refuse(
                "nothing to migrate: it takes `App::migrations` and the section `database`",
            ));
        };
        let applied = self.migrate(config).await?;
        for name in &applied {
            println!("ran the migration {name}");
        }
        if applied.is_empty() {
            println!("no migration was waiting");
        }
        Ok(())
    }

    /// Say of each service whether it answers. It fails also for one that the app would start
    /// without, because somebody who asks wants to know.
    async fn check(
        &mut self,
        command: &Command,
        config: &Config,
        shutdown: &Shutdown,
    ) -> Result<()> {
        let planned = self.plan(config);
        let connected = self.connect_settings(config, planned, shutdown, command);
        let mut connected = connected.await?;
        let checks = connected.first.checks.clone().into_iter();
        // The queues of the jobs are looked for last, so the line of the queue waits for that.
        let (mut last, first) = checks.partition::<Vec<_>, _>(|check| check.name == QUEUE);
        let mut failed = Vec::new();
        print(&first, &mut failed);
        // What the app adds itself may ask for these services.
        let own = match connected.first.is_healthy() {
            true => {
                self.add_own(config, &mut connected, shutdown, command)
                    .await
            }
            false => Ok(HealthReport { checks: vec![] }),
        };
        let added = own.map(|own| last.extend(own.checks));
        print(&last, &mut failed);
        added?;
        if !failed.is_empty() {
            return Err(Error::start(format!(
                "not ready: {}. The reasons are above",
                failed.join(", ")
            )));
        }
        self.build_the_routes(&connected.clients).await
    }

    /// Some mistakes only show when the routes are built, as at a start.
    async fn build_the_routes(&mut self, clients: &Clients) -> Result<()> {
        let layers = mem::take(&mut self.layers);
        let service = mem::take(&mut self.routes).build(clients, &layers)?;
        match self.server.take() {
            Some(server) => server.prepare(&service, clients).await.map(drop),
            None => Ok(()),
        }
    }
}

/// One line for each service. Adds the names of those that failed.
fn print(checks: &[CheckResult], failed: &mut Vec<String>) {
    for (at, check) in checks.iter().enumerate() {
        let is_same =
            |other: &CheckResult| (&other.name, &other.error) == (&check.name, &check.error);
        // Both ORMs open the same database, for example.
        let is_said = checks[..at].iter().any(is_same);
        // A queue answers, and the queues of the jobs in it are missing.
        let is_half = check.error.is_none() && fails(checks, &check.name);
        if is_said || is_half {
            continue;
        }
        println!("{}: {}", check.name, check.error.as_deref().unwrap_or("ok"));
        if check.error.is_some() && !failed.contains(&check.name) {
            failed.push(check.name.clone());
        }
    }
}

fn plural(count: u64, one: &str) -> String {
    match count {
        1 => one.to_owned(),
        _ => format!("{one}s"),
    }
}
