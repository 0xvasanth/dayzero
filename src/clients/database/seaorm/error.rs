//! What an error of SeaORM means for the caller.

use std::borrow::Cow;

use sea_orm::DbErr;

use crate::Error;
use crate::clients::database::meaning::Meaning;

impl From<DbErr> for Error {
    /// The status of each kind of error is listed in [`database`](crate::database).
    fn from(error: DbErr) -> Self {
        let meaning = match &error {
            DbErr::RecordNotFound(_) | DbErr::RecordNotUpdated => Meaning::Missing,
            DbErr::RecordNotInserted => Meaning::Duplicate,
            // No connection became free in time, or the pool is closed.
            DbErr::ConnectionAcquire(_) => Meaning::Unavailable,
            _ => driver::meaning(&error),
        };
        meaning.into_error(&error, driver::rule(&error))
    }
}

/// The error code of Postgres, if the error came from there.
pub(super) fn code(error: &DbErr) -> Option<Cow<'_, str>> {
    driver::code(error)
}

#[cfg(feature = "postgres")]
pub(super) use driver::meaning_of_sqlx;

/// What the driver said, inside an error of SeaORM.
#[cfg(feature = "postgres")]
mod driver {
    use sea_orm::sqlx::{error::DatabaseError, postgres::PgDatabaseError};
    use sea_orm::{RuntimeErr, SqlxError};

    use super::{Cow, DbErr, Meaning};

    pub(super) fn meaning(error: &DbErr) -> Meaning {
        sqlx_error(error).map_or(Meaning::Mistake, meaning_of_sqlx)
    }

    pub(in super::super) fn meaning_of_sqlx(error: &SqlxError) -> Meaning {
        match error {
            SqlxError::Database(error) => Meaning::of_code(&error.code().unwrap_or_default()),
            SqlxError::Io(_) | SqlxError::PoolTimedOut | SqlxError::PoolClosed => {
                Meaning::Unavailable
            }
            _ => Meaning::Mistake,
        }
    }

    pub(super) fn code(error: &DbErr) -> Option<Cow<'_, str>> {
        from_postgres(error)?.code()
    }

    /// The constraint that refused the change, or the column if that needs a value.
    pub(super) fn rule(error: &DbErr) -> Option<&str> {
        let error: &PgDatabaseError = from_postgres(error)?.try_downcast_ref()?;
        error.constraint().or(error.column())
    }

    fn from_postgres(error: &DbErr) -> Option<&dyn DatabaseError> {
        sqlx_error(error)?.as_database_error()
    }

    fn sqlx_error(error: &DbErr) -> Option<&SqlxError> {
        match error {
            DbErr::Conn(RuntimeErr::SqlxError(error))
            | DbErr::Exec(RuntimeErr::SqlxError(error))
            | DbErr::Query(RuntimeErr::SqlxError(error)) => Some(error),
            _ => None,
        }
    }
}

/// Without a database there is no driver, so none of its errors.
#[cfg(not(feature = "postgres"))]
mod driver {
    use super::{Cow, DbErr, Meaning};

    pub(super) fn meaning(_: &DbErr) -> Meaning {
        Meaning::Mistake
    }

    pub(super) fn code(_: &DbErr) -> Option<Cow<'_, str>> {
        None
    }

    pub(super) fn rule(_: &DbErr) -> Option<&str> {
        None
    }
}
