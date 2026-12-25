//! Toasty's driver for Postgres, with what it does not do itself.
//!
//! - It opens each connection only when it is needed, because Toasty's pool cannot be built
//!   while the database is away.
//! - It finds a connection that went silent. Toasty waits for an answer without a limit, even
//!   after the caller gave up, and would hand out that connection again and again.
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
use crate::clients::database::ready::first_connection;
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
    limit: Duration,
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
            limit: config.connect_timeout(),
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
        let text = format!("no answer from {}", self.server);
        Error::connection_lost(io::Error::new(io::ErrorKind::TimedOut, text))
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
    /// It stopped answering. It is never opened again, because it may have been in a
    /// transaction. The pool replaces it.
    is_silent: bool,
    /// The savepoints that can still be undone. Toasty also undoes one that Postgres refused or
    /// has released already. As it uses their names again, that would go back to an earlier one,
    /// and what the transaction wrote since would be gone without an error.
    savepoints: HashSet<String>,
}

impl LazyConnection {
    async fn open(&mut self) -> Result<&mut Box<dyn Connection>> {
        match &mut self.opened {
            Some(connection) => Ok(connection),
            none => {
                let connect = self.driver.inner.connect(&self.context);
                let connection = timeout(self.driver.limit, connect)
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
        // A query can take as long as it needs, so only the start of a transaction has a limit.
        let is_quick = matches!(
            &operation,
            Operation::Transaction(Transaction::Start { .. })
        );
        let work = self.open().await?.exec(schema, operation);
        let result = if is_quick {
            match timeout(ANSWER_LIMIT, work).await {
                Ok(result) => result,
                Err(_) => {
                    self.is_silent = true;
                    return Err(self.driver.no_answer());
                }
            }
        } else {
            work.await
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
