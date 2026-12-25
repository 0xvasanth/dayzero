//! All or nothing, for several queries of SeaORM.

use std::mem;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use sea_orm::{ConnectionTrait, DatabaseTransaction, DbConn, DbErr, TransactionTrait};
use sea_query::Query;
use tokio::sync::Mutex;

use crate::clients::database::meaning::ALREADY_FAILED;
use crate::clients::database::seaorm::error::code;
use crate::clients::database::{DatabaseError, Transactional};
use crate::{Error, Result};

tokio::task_local! {
    /// The transaction that this code runs in.
    static AROUND: Around;
}

/// What an inner transaction has to know about those around it.
#[derive(Clone, Default)]
struct Around {
    /// Held by the inner transaction. Savepoints have to end in the reverse order, so a second one
    /// waits for its turn.
    turn: Arc<Mutex<()>>,
    /// Whether SeaORM has undone more than it should. All transactions inside each other share it,
    /// as an inner one can belong to any of them.
    is_lost: Arc<AtomicBool>,
}

impl Around {
    fn here() -> Self {
        AROUND.try_with(Self::clone).unwrap_or_default()
    }
}

/// The start or the end of an inner transaction. It notes a loss if it is dropped before it is
/// over, because then SeaORM undoes the wrong thing, and what the transactions around it wrote
/// could be gone without an error:
///
/// - At the start, SeaORM 2.0.4 undoes two transactions instead of one. It does so as well when
///   Postgres refuses to start.
/// - At the end, Postgres may have saved it already. SeaORM then goes back to an earlier inner
///   transaction of the same name, if there is one.
struct Step<'a>(&'a AtomicBool);

impl Step<'_> {
    fn done(self) {
        mem::forget(self);
    }
}

impl Drop for Step<'_> {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

impl<Work, T> Transactional<Work, T> for &DbConn
where
    Work: AsyncFnOnce(&DatabaseTransaction) -> Result<T>,
{
    async fn run(self, work: Work) -> Result<T> {
        all_or_nothing(self, work).await
    }
}

impl<Work, T> Transactional<Work, T> for &DatabaseTransaction
where
    Work: AsyncFnOnce(&DatabaseTransaction) -> Result<T>,
{
    /// Postgres calls it a savepoint.
    async fn run(self, work: Work) -> Result<T> {
        let Around { turn, is_lost } = Around::here();
        let _turn = turn.lock().await;
        check(&is_lost)?;
        // Postgres answers it only if nothing in this transaction has failed.
        let nothing = Query::select().expr(1).take();
        self.execute(&nothing).await.map_err(explain::<Error>)?;

        let start = Step(&is_lost);
        let tx = self.begin().await.map_err(explain::<Error>)?;
        start.done();
        let result = inside(&tx, &is_lost, work).await;
        let end = Step(&is_lost);
        let result = finish(tx, result).await;
        end.done();
        result
    }
}

/// The transaction for apps and for migrations, whose errors differ.
///
/// `work` runs in an inner transaction of its own, for two reasons:
///
/// - After an error, Postgres refuses everything, but it answers the last commit as if all was
///   saved. It does refuse to end an inner transaction then.
/// - SeaORM can undo one too many, see [`Step`]. That one is then never the outermost, after which
///   each query would be saved on its own.
///
/// When `work` panics or is cancelled, SeaORM undoes the transaction as it is dropped.
pub(super) async fn all_or_nothing<T, E>(
    db: &DbConn,
    work: impl AsyncFnOnce(&DatabaseTransaction) -> Result<T, E>,
) -> Result<T, E>
where
    E: From<DbErr> + From<DatabaseError>,
{
    let is_lost = Around::here().is_lost;
    check(&is_lost)?;
    let outer = db.begin().await?;
    let tx = outer.begin().await?;
    let result = inside(&tx, &is_lost, work).await;
    let result = finish(tx, result).await;
    finish(outer, result).await
}

/// Run `work` in `tx`. It cannot end well if anything around it was lost meanwhile.
async fn inside<T, E>(
    tx: &DatabaseTransaction,
    is_lost: &Arc<AtomicBool>,
    work: impl AsyncFnOnce(&DatabaseTransaction) -> Result<T, E>,
) -> Result<T, E>
where
    E: From<DatabaseError>,
{
    let around = Around {
        turn: Arc::default(),
        is_lost: Arc::clone(is_lost),
    };
    let value = AROUND.scope(around, work(tx)).await?;
    check(is_lost)?;
    Ok(value)
}

fn check(is_lost: &AtomicBool) -> Result<(), DatabaseError> {
    match is_lost.load(Ordering::Relaxed) {
        true => Err(DatabaseError::InnerGivenUp),
        false => Ok(()),
    }
}

/// Save the transaction if all went well, and undo it otherwise.
async fn finish<T, E>(tx: DatabaseTransaction, result: Result<T, E>) -> Result<T, E>
where
    E: From<DbErr> + From<DatabaseError>,
{
    match result {
        Ok(value) => {
            tx.commit().await.map_err(explain::<E>)?;
            Ok(value)
        }
        Err(error) => {
            // If this fails, the connection is gone, and Postgres undoes the transaction itself.
            tx.rollback().await.ok();
            Err(error)
        }
    }
}

/// What it means that Postgres refuses to go on.
fn explain<E>(error: DbErr) -> E
where
    E: From<DbErr> + From<DatabaseError>,
{
    if code(&error).as_deref() == Some(ALREADY_FAILED) {
        return DatabaseError::IgnoredError.into();
    }
    error.into()
}
