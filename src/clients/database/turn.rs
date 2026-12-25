//! Taking turns, so that copies of the app that start together do not migrate at the same time.
//!
//! The turn is an advisory lock of Postgres. It belongs to the connection that also runs the
//! migrations, so Postgres frees it when that connection ends, even if the program is killed.

use std::time::Duration;

use futures::future::BoxFuture;
use sea_query::extension::postgres::PgFunc;
use sea_query::{Expr, FunctionCall, Query, SelectStatement};
use tokio::time::{Instant, sleep, timeout_at};

use crate::clients::database::DatabaseError;
use crate::runtime::add;

/// The number of the lock: the word `dayzero`. It is the same for both ORMs, and counts for one
/// database.
const LOCK: i64 = i64::from_be_bytes(*b"\0dayzero");

/// How long a waiting copy pauses before it asks again.
const PAUSE: Duration = Duration::from_millis(200);

/// Take the turn, if it is free. A row in the answer means that it was.
///
/// There is no opposite: the turn ends with the connection.
pub(super) fn take() -> SelectStatement {
    let free: FunctionCall = PgFunc::try_advisory_lock(LOCK);
    Query::select()
        .expr(Expr::val(1))
        .and_where(Expr::from(free))
        .take()
}

/// Wait for the turn for up to `limit`. `try_take` runs [`take`] and says whether it worked.
///
/// This asks again and again instead of letting Postgres wait. A waiting connection would stay
/// in line after its caller gave up, and get the turn for nobody.
pub(super) async fn wait<C>(
    limit: Duration,
    connection: &mut C,
    try_take: impl for<'a> Fn(&'a mut C) -> BoxFuture<'a, Result<bool, DatabaseError>>,
) -> Result<(), DatabaseError> {
    let end = add(Instant::now(), limit);
    let mut told = false;
    while let Ok(taken) = timeout_at(end, try_take(connection)).await {
        if taken? {
            return Ok(());
        }
        if !told {
            tracing::info!(
                ?limit,
                "waiting for another copy of the app to finish its migrations"
            );
            told = true;
        }
        if Instant::now() + PAUSE >= end {
            break;
        }
        sleep(PAUSE).await;
    }
    Err(DatabaseError::MigrationTurn(limit))
}

#[cfg(test)]
mod tests {
    use futures::FutureExt;

    use super::*;

    #[tokio::test(start_paused = true)]
    async fn waiting_ends_with_the_turn_or_with_the_limit() {
        /// Free after so many seconds.
        fn is_free(turn: &mut (Instant, u64)) -> BoxFuture<'_, Result<bool, DatabaseError>> {
            let free = turn.0.elapsed() >= Duration::from_secs(turn.1);
            async move { Ok(free) }.boxed()
        }
        fn is_silent(_: &mut ()) -> BoxFuture<'_, Result<bool, DatabaseError>> {
            std::future::pending().boxed()
        }
        let limit = Duration::from_secs(5);
        let started = Instant::now();
        wait(limit, &mut (started, 3), is_free).await.unwrap();
        assert!(started.elapsed() < Duration::from_secs(4));
        // Too long for the clock, so it means none.
        wait(Duration::MAX, &mut (started, 0), is_free)
            .await
            .unwrap();

        let error = wait(limit, &mut (started, 60), is_free).await.unwrap_err();
        assert!(matches!(error, DatabaseError::MigrationTurn(waited) if waited == limit));
        assert!(error.is_temporary());

        // A server that stays silent does not hold the start of the app either.
        let started = Instant::now();
        assert!(wait(limit, &mut (), is_silent).await.is_err());
        assert_eq!(started.elapsed(), limit);
    }
}
