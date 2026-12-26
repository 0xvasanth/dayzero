//! Toasty's driver for Postgres, with what it does not do itself.
//!
//! - It opens each connection only when it is needed, because Toasty's pool cannot be built
//!   while the database is away.
//! - It gives up a connection that went silent, so that the pool replaces it. Toasty waits for an
//!   answer without a limit, even after the caller gave up, and would hand out that connection
//!   again and again. So every query has a limit, and a connection that was quiet is asked first.
//! - It undoes a savepoint only once, see `LazyConnection::savepoints`.
//! - Its `Debug` and `url` leave out the password.

use std::borrow::Cow;
use std::collections::HashSet;
use std::fmt;
use std::io;
use std::sync::Arc;
use std::time::Duration;

use ::toasty::db::{Capability, Connect, ConnectContext, Driver, ExecResponse};
use async_trait::async_trait;
use toasty_core::driver::Connection;
use toasty_core::driver::operation::{Operation, Transaction};
use toasty_core::schema::db::{AppliedMigration, Migration};
use toasty_core::{Error, Result, Schema};
use tokio::time::{Instant, timeout};

use crate::clients::database::DatabaseError;
use crate::clients::database::address::Address;
use crate::clients::database::meaning::Meaning;
use crate::clients::database::ready::{first_connection, limit};
use crate::config::DatabaseConfig;

/// How long the database may take for something that is no work, such as opening a transaction.
const ANSWER_LIMIT: Duration = Duration::from_secs(5);

/// A connection that was quiet for longer than this has to answer before it is used.
const QUIET: Duration = Duration::from_secs(1);

/// Opens connections to the database in the settings.
#[derive(Clone)]
pub(super) struct LazyDriver {
    inner: Arc<Connect>,
    /// Host and port, for messages.
    server: String,
    connect_limit: Duration,
    /// `Duration::MAX` for none.
    query_limit: Duration,
}

impl LazyDriver {
    pub(super) async fn new(config: &DatabaseConfig) -> Result<Self, DatabaseError> {
        let address = Address::check(config)?;
        let inner = Connect::new(&address.url).await.map_err(|error| {
            if error.is_unsupported_feature() {
                return DatabaseError::MissingFeature("postgres");
            }
            // Toasty ends some of its messages with the whole address.
            let text = error.to_string();
            let reason = text.split("; url=").next().unwrap_or_default();
            DatabaseError::Address(reason.to_owned())
        })?;
        Ok(Self {
            inner: Arc::new(inner),
            server: address.server,
            connect_limit: config.connect_timeout(),
            query_limit: limit(config.query_timeout_secs).unwrap_or(Duration::MAX),
        })
    }

    /// Open a connection now, and wait for a database that is still starting.
    pub(super) async fn open(
        &self,
        config: &DatabaseConfig,
    ) -> Result<Box<dyn Connection>, DatabaseError> {
        first_connection(&self.server, config, || async {
            let opened = self.inner.connect(&ConnectContext::default()).await;
            opened.map_err(|error| DatabaseError::Connect {
                server: self.server.clone(),
                temporary: Meaning::from(&error) == Meaning::Unavailable,
                cause: error.into(),
            })
        })
        .await
    }

    fn no_answer(&self) -> Error {
        lost(format!("no answer from {}", self.server))
    }

    /// The network may be silent, or the query slow. Nobody can tell from here.
    fn no_answer_within(&self, limit: Duration) -> Error {
        lost(format!(
            "no answer from {} within {limit:?}: if a query needs that long, raise \
             `query_timeout_secs`",
            self.server
        ))
    }
}

impl fmt::Debug for LazyDriver {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Postgres at {}", self.server)
    }
}

#[async_trait]
impl Driver for LazyDriver {
    fn url(&self) -> Cow<'_, str> {
        format!("postgres://{}", self.server).into()
    }

    fn capability(&self) -> &'static Capability {
        self.inner.capability()
    }

    async fn connect(&self, context: &ConnectContext) -> Result<Box<dyn Connection>> {
        Ok(Box::new(LazyConnection {
            driver: self.clone(),
            context: context.clone(),
            opened: None,
            last_answer: Instant::now(),
            is_silent: false,
            savepoints: HashSet::new(),
        }))
    }

    async fn reset_db(&self) -> Result<()> {
        self.inner.reset_db().await
    }
}

/// A connection that is opened when it is used for the first time. If that fails, the next use
/// tries again.
#[derive(Debug)]
struct LazyConnection {
    driver: LazyDriver,
    context: ConnectContext,
    opened: Option<Box<dyn Connection>>,
    last_answer: Instant,
    /// It did not answer in time. It is never used or opened again, because it may have been in a
    /// transaction. The pool replaces it.
    is_silent: bool,
    /// The savepoints that can still be undone. Toasty also undoes one that Postgres refused or
    /// has released already. As it uses their names again, that would go back to an earlier one,
    /// and what the transaction wrote since would be gone without an error.
    savepoints: HashSet<String>,
}

impl LazyConnection {
    async fn open(&mut self) -> Result<&mut Box<dyn Connection>> {
        if self.is_silent {
            return Err(self.driver.no_answer());
        }
        match &mut self.opened {
            Some(connection) => Ok(connection),
            none => {
                let connect = self.driver.inner.connect(&self.context);
                let connection = timeout(self.driver.connect_limit, connect)
                    .await
                    .map_err(|_| self.driver.no_answer())??;
                Ok(none.insert(connection))
            }
        }
    }

    async fn send(&mut self, schema: &Arc<Schema>, operation: Operation) -> Result<ExecResponse> {
        if self.opened.is_some() && self.last_answer.elapsed() > QUIET {
            self.ping().await?;
        }
        let is_start = matches!(
            &operation,
            Operation::Transaction(Transaction::Start { .. })
        );
        let limit = if is_start {
            ANSWER_LIMIT
        } else {
            self.driver.query_limit
        };
        let work = self.open().await?.exec(schema, operation);
        let Ok(result) = timeout(limit, work).await else {
            self.is_silent = true;
            return Err(if is_start {
                self.driver.no_answer()
            } else {
                self.driver.no_answer_within(limit)
            });
        };
        self.last_answer = Instant::now();
        result
    }
}

#[async_trait]
impl Connection for LazyConnection {
    async fn exec(&mut self, schema: &Arc<Schema>, operation: Operation) -> Result<ExecResponse> {
        use Transaction::{ReleaseSavepoint, RollbackToSavepoint, Savepoint};
        match operation {
            Operation::Transaction(Savepoint(name)) => {
                let made = self.send(schema, Savepoint(name.clone()).into()).await?;
                self.savepoints.insert(name);
                Ok(made)
            }
            Operation::Transaction(ReleaseSavepoint(name)) => {
                let release = ReleaseSavepoint(name.clone()).into();
                let released = self.send(schema, release).await?;
                self.savepoints.remove(&name);
                Ok(released)
            }
            Operation::Transaction(RollbackToSavepoint(name)) if !self.savepoints.remove(&name) => {
                Ok(ExecResponse::count(0))
            }
            operation => self.send(schema, operation).await,
        }
    }

    fn is_valid(&self) -> bool {
        !self.is_silent && self.opened.as_ref().is_none_or(|opened| opened.is_valid())
    }

    async fn ping(&mut self) -> Result<()> {
        let Ok(result) = timeout(ANSWER_LIMIT, self.open().await?.ping()).await else {
            self.is_silent = true;
            return Err(self.driver.no_answer());
        };
        self.last_answer = Instant::now();
        result
    }

    async fn push_schema(&mut self, schema: &Schema) -> Result<()> {
        self.open().await?.push_schema(schema).await
    }

    async fn applied_migrations(&mut self) -> Result<Vec<AppliedMigration>> {
        self.open().await?.applied_migrations().await
    }

    async fn apply_migration(&mut self, id: u64, name: &str, migration: &Migration) -> Result<()> {
        self.open()
            .await?
            .apply_migration(id, name, migration)
            .await
    }
}

fn lost(text: String) -> Error {
    Error::connection_lost(io::Error::new(io::ErrorKind::TimedOut, text))
}

#[cfg(feature = "postgres")]
#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

    use toasty_core::schema::{Builder, app};
    use tokio::time::sleep;

    use super::*;

    const DAY: Duration = Duration::from_secs(24 * 60 * 60);

    /// Takes this long for everything, and counts what it was asked.
    #[derive(Debug)]
    struct Slow(Duration, Arc<AtomicUsize>);

    #[async_trait]
    impl Connection for Slow {
        async fn exec(&mut self, _: &Arc<Schema>, _: Operation) -> Result<ExecResponse> {
            self.1.fetch_add(1, Relaxed);
            sleep(self.0).await;
            Ok(ExecResponse::count(0))
        }

        async fn push_schema(&mut self, _: &Schema) -> Result<()> {
            unimplemented!()
        }

        async fn applied_migrations(&mut self) -> Result<Vec<AppliedMigration>> {
            unimplemented!()
        }

        async fn apply_migration(&mut self, _: u64, _: &str, _: &Migration) -> Result<()> {
            unimplemented!()
        }
    }

    /// An open connection with this `query_timeout_secs`, and how often the database was asked.
    async fn slow(limit: u64, takes: Duration) -> (LazyConnection, Arc<AtomicUsize>) {
        let config = DatabaseConfig {
            query_timeout_secs: limit,
            ..DatabaseConfig::new("postgres://app:hunter2@db/notes")
        };
        let asked = Arc::default();
        let connection = LazyConnection {
            driver: LazyDriver::new(&config).await.unwrap(),
            context: ConnectContext::default(),
            opened: Some(Box::new(Slow(takes, Arc::clone(&asked)))),
            last_answer: Instant::now(),
            is_silent: false,
            savepoints: HashSet::new(),
        };
        (connection, asked)
    }

    /// The text of the error, if there is one, and how long it took.
    async fn exec(
        connection: &mut LazyConnection,
        operation: Transaction,
    ) -> (Option<String>, Duration) {
        let schema = Builder::new().build(app::Schema::default(), &Capability::POSTGRESQL);
        let schema = Arc::new(schema.unwrap());
        let started = Instant::now();
        let done = connection.exec(&schema, operation.into()).await;
        (done.err().map(|error| error.to_string()), started.elapsed())
    }

    #[tokio::test(start_paused = true)]
    async fn a_query_may_take_as_long_as_its_limit() {
        let secs = Duration::from_secs;
        for (limit, takes) in [(60, secs(59)), (0, DAY), (u64::MAX, DAY)] {
            let (mut connection, _) = slow(limit, takes).await;
            let done = exec(&mut connection, Transaction::Commit).await;
            assert_eq!(done, (None, takes), "limit {limit}");
            assert!(connection.is_valid());
        }

        let (mut connection, _) = slow(60, secs(61)).await;
        let text = "connection lost: no answer from db:5432 within 60s: if a query needs that \
                    long, raise `query_timeout_secs`";
        let ended = exec(&mut connection, Transaction::Commit).await;
        assert_eq!(ended, (Some(text.to_owned()), secs(60)));
        assert!(!connection.is_valid(), "the pool keeps it");
    }

    /// Toasty undoes a call of several steps itself when one of them fails, so before the pool can
    /// replace the connection.
    #[tokio::test(start_paused = true)]
    async fn a_connection_that_went_silent_is_never_asked_again() {
        let (mut connection, asked) = slow(60, DAY).await;
        assert!(exec(&mut connection, Transaction::Commit).await.0.is_some());

        let started = Instant::now();
        let (error, _) = exec(&mut connection, Transaction::Rollback).await;
        assert!(error.is_some() && connection.ping().await.is_err());
        assert_eq!(
            (started.elapsed(), asked.load(Relaxed)),
            (Duration::ZERO, 1)
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_transaction_starts_within_a_few_seconds_whatever_the_limit_of_a_query() {
        for limit in [0, 1, 60] {
            let (mut connection, _) = slow(limit, DAY).await;
            let (error, took) = exec(&mut connection, Transaction::start()).await;
            let text = "connection lost: no answer from db:5432";
            assert_eq!((error.as_deref(), took), (Some(text), ANSWER_LIMIT));
            assert!(!connection.is_valid());
        }
    }
}
