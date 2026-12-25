//! The commands that do one thing and exit. They print for the person who typed them.

use std::mem;

use crate::app::App;
use crate::app::command::Command;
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
        let mut failed = print(&first);
        // What the app adds itself may ask for these services.
        let own = match connected.first.is_healthy() {
            true => {
                self.add_own(config, &mut connected, shutdown, command)
                    .await
            }
            false => Ok(HealthReport { checks: vec![] }),
        };
        let added = own.map(|own| last.extend(own.checks));
        failed.extend(print(&last));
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

/// One line for each service. Returns the names of those that failed.
fn print(checks: &[CheckResult]) -> Vec<String> {
    let mut failed = Vec::new();
    let fails = |name: &str| {
        let mut same = checks.iter().filter(|check| check.name == name);
        same.any(|check| check.error.is_some())
    };
    for check in checks {
        // A queue answers, and the queues of the jobs in it are missing.
        if check.error.is_none() && fails(&check.name) {
            continue;
        }
        println!("{}: {}", check.name, check.error.as_deref().unwrap_or("ok"));
        if check.error.is_some() {
            failed.push(check.name.clone());
        }
    }
    failed
}

fn plural(count: u64, one: &str) -> String {
    match count {
        1 => one.to_owned(),
        _ => format!("{one}s"),
    }
}
