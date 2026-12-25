//! All or nothing, for several queries of Toasty.

use ::toasty::{Db, Executor, Transaction};

use crate::clients::database::meaning::ALREADY_FAILED;
use crate::clients::database::toasty::error::from_postgres;
use crate::clients::database::{DatabaseError, Transactional};
use crate::{Error, Result};

impl<Work, T> Transactional<Work, T> for &Db
where
    Work: AsyncFnOnce(&mut Transaction<'_>) -> Result<T>,
{
    async fn run(self, work: Work) -> Result<T> {
        all_or_nothing(&mut self.clone(), work).await
    }
}

impl<Work, T> Transactional<Work, T> for &mut Db
where
    Work: AsyncFnOnce(&mut Transaction<'_>) -> Result<T>,
{
    async fn run(self, work: Work) -> Result<T> {
        all_or_nothing(self, work).await
    }
}

impl<Work, T> Transactional<Work, T> for &mut Transaction<'_>
where
    Work: AsyncFnOnce(&mut Transaction<'_>) -> Result<T>,
{
    async fn run(self, work: Work) -> Result<T> {
        all_or_nothing(self, work).await
    }
}

/// When `work` panics or is cancelled, Toasty undoes the transaction as it is dropped.
async fn all_or_nothing<T>(
    db: &mut impl Executor,
    work: impl AsyncFnOnce(&mut Transaction<'_>) -> Result<T>,
) -> Result<T> {
    let mut tx = db.transaction().await.map_err(explain)?;
    match work(&mut tx).await {
        Ok(value) => {
            find_ignored_error(&mut tx).await?;
            tx.commit().await?;
            Ok(value)
        }
        Err(error) => {
            // If this fails, the connection is gone, and Postgres undoes the transaction itself.
            tx.rollback().await.ok();
            Err(error)
        }
    }
}

/// After an error, Postgres refuses everything in the transaction, but it answers the commit as if
/// all was saved. So an empty step is tried before.
async fn find_ignored_error(tx: &mut Transaction<'_>) -> Result<()> {
    let step = async { tx.transaction().await?.commit().await };
    step.await.map_err(explain)
}

/// What it means that a transaction cannot start or end.
fn explain(error: ::toasty::Error) -> Error {
    match from_postgres(&error) {
        Some(said) if said.code().code() == ALREADY_FAILED => DatabaseError::IgnoredError.into(),
        _ => error.into(),
    }
}
