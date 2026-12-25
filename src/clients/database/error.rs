//! Why the database could not be opened or migrated.

use std::error::Error as StdError;
use std::time::Duration;

use crate::Error;

/// What an ORM or its driver said.
pub(super) type Cause = Box<dyn StdError + Send + Sync>;

/// Why the database could not be opened or migrated.
///
/// No variant holds the address, because it can hold a password. The text of a cause is part
/// of each message, so it is not repeated through [`source`](StdError::source).
///
/// A failed query is an error of the ORM instead. How both become a [`crate::Error`] is
/// described in [`database`](crate::database).
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum DatabaseError {
    /// The address has a mistake.
    #[error("the database address in `url` cannot be used: {0}")]
    Address(String),
    /// A setting has a value that can never work.
    #[error("the database setting `{0}` must be at least 1")]
    Setting(&'static str),
    /// The kind of database in the address is not part of this build.
    #[error("the database address in `url` needs the feature `{0}`: add it to `dayzero`")]
    MissingFeature(&'static str),
    /// No connection could be opened.
    #[error("no connection to the database at {server}: {cause}")]
    Connect {
        /// Host and port.
        server: String,
        /// What went wrong.
        cause: Cause,
        /// Whether trying again can help.
        temporary: bool,
    },
    /// The models that the app gave to Toasty do not fit together.
    #[error("the database models cannot be used: {0}")]
    Models(Cause),
    /// The list of migrations has a mistake. Nothing ran.
    #[error("the list of migrations has a mistake: {0}")]
    MigrationList(String),
    /// Another copy of the app was still running its migrations.
    #[error(
        "another copy of the app has been running migrations for more than {0:?}: \
         if they need that long, raise `migration_wait_secs`"
    )]
    MigrationTurn(Duration),
    /// The database could not say which migrations it has, or give out the turn.
    #[error("the migrations could not start: {0}")]
    MigrationStart(Cause),
    /// A migration failed. It was undone, unless it asked SeaORM to run without a transaction.
    /// Those before it stay.
    #[error("the migration `{name}` failed: {cause}")]
    Migration {
        /// The migration, as the app named it.
        name: String,
        /// What went wrong.
        cause: Cause,
    },
    /// The database for a test could not be created or deleted.
    #[error("the database for the test: {0}")]
    Statement(Cause),
    /// A query in a transaction failed, and the code went on as if it had not.
    #[error(
        "nothing in the transaction was saved, because an error in it was ignored: return the \
         error with `?`, or put a query that may fail into a `transaction` of its own"
    )]
    IgnoredError,
    /// With SeaORM, an inner transaction was given up while it started or ended, for example by a
    /// time limit, and the one around it was undone with it.
    #[error(
        "nothing in the transaction was saved, because an inner one was given up while it \
         started or ended: put a time limit around the whole transaction, not around an inner one"
    )]
    InnerGivenUp,
}

impl DatabaseError {
    /// Whether trying again later can help.
    pub fn is_temporary(&self) -> bool {
        match self {
            Self::Connect { temporary, .. } => *temporary,
            Self::MigrationTurn(_) => true,
            _ => false,
        }
    }
}

impl From<DatabaseError> for Error {
    fn from(error: DatabaseError) -> Self {
        Self::from_service("database", &error, error.is_temporary())
    }
}
