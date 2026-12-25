//! What is saved by transactions of Toasty inside each other: what `transaction` returned, and
//! nothing else.
#![cfg(all(feature = "toasty", feature = "postgres"))]
// `toasty::Model` expands to a `target_os` check that this compiler does not know.
#![allow(unexpected_cfgs)]

#[path = "support/clients/mod.rs"]
mod common;
#[path = "support/database/mod.rs"]
mod database;

use std::cell::Cell;

use database::TestDb;
use database::nested::{self, IDS, Step, TAKEN, expected, finish, give_up_when, ids_of, wait_for};
use dayzero::database::{toasty::connect, transaction};
use dayzero::toasty::{self, Db, Transaction};
use dayzero::{Error, Result};
use futures::future::{FutureExt, LocalBoxFuture};
use futures::{StreamExt, stream};

#[derive(Debug, toasty::Model)]
#[table = "items"]
struct Item {
    #[key]
    id: i64,
}

async fn add(tx: &mut Transaction<'_>, id: i64) -> Result<()> {
    toasty::create!(Item { id }).exec(tx).await?;
    Ok(())
}

/// A database with the row `TAKEN`.
async fn open() -> Option<(TestDb, Db)> {
    let db = TestDb::create().await?;
    let sql =
        format!("CREATE TABLE items (id BIGINT PRIMARY KEY); INSERT INTO items VALUES ({TAKEN})");
    db.client().await.batch_execute(&sql).await.unwrap();
    let pool = connect(&db.config, toasty::models!(Item)).await.unwrap();
    Some((db, pool))
}

async fn saved(db: &Db, ids: std::ops::Range<i64>) -> Vec<i64> {
    let rows = Item::filter(
        Item::fields()
            .id()
            .ge(ids.start)
            .and(Item::fields().id().lt(ids.end)),
    );
    let rows = rows.exec(&mut db.clone()).await.unwrap();
    let mut ids: Vec<_> = rows.into_iter().map(|row| row.id).collect();
    ids.sort_unstable();
    ids
}

/// Take the steps and go on after every error. Returns the rows that were added.
fn take<'a>(
    tx: &'a mut Transaction<'_>,
    steps: &'a [Step],
    mut id: i64,
) -> LocalBoxFuture<'a, Vec<i64>> {
    async move {
        let mut rows = Vec::new();
        for step in steps {
            match *step {
                Step::Add => rows.extend(add(tx, id).await.map(|()| id)),
                Step::Fail => _ = add(tx, TAKEN).await,
                Step::Inner(steps, end) => {
                    let at_the_end = Cell::new(false);
                    let inner = transaction(&mut *tx, async |tx| {
                        finish(end, take(tx, steps, id).await, &at_the_end).await
                    });
                    rows.extend(wait_for(end, &at_the_end, inner).await);
                }
            }
            id += ids_of(&[*step]);
        }
        rows
    }
    .boxed_local()
}

#[tokio::test]
async fn every_combination_saves_what_it_returned() {
    let Some((_test, db)) = open().await else {
        return;
    };
    let wrong = stream::iter(nested::combinations())
        .map(async |(id, steps)| {
            let result = transaction(&db, async |tx| Ok(take(tx, &steps, id).await)).await;
            let result = result.ok();
            let saved = saved(&db, id..id + IDS).await;
            let expected = expected(&steps, id);
            let is_right = result == expected && saved == result.clone().unwrap_or_default();
            (!is_right).then(|| {
                format!("{steps:?}\n  returned {result:?}\n  saved {saved:?}, not {expected:?}")
            })
        })
        .buffer_unordered(8)
        .filter_map(async |wrong| wrong);
    let wrong: Vec<_> = wrong.collect().await;
    let some: Vec<_> = wrong.iter().take(5).map(String::as_str).collect();
    assert!(wrong.is_empty(), "{}:\n{}", wrong.len(), some.join("\n"));
}

/// An inner transaction that failed comes first, because Toasty gives the next one its name. The
/// rows of the outer transaction are 1 and 3, and 2 is the one of the inner.
#[tokio::test]
async fn giving_up_an_inner_transaction_at_any_moment_loses_nothing() {
    let Some((_test, db)) = open().await else {
        return;
    };
    for most in 1.. {
        let mut inner = None;
        let result = transaction(&db, async |tx| {
            let failed: Result<()> =
                transaction(&mut *tx, async |_| Err(Error::not_found("note"))).await;
            assert!(failed.is_err());
            add(tx, 1).await?;
            let work = transaction(&mut *tx, async |tx| add(tx, 2).await);
            inner = give_up_when(|polls| polls == most, work).await;
            add(tx, 3).await
        });
        let result = result.await;
        let saved = saved(&db, 1..4).await;
        let all = Item::filter(Item::fields().id().ne(TAKEN));
        all.delete().exec(&mut db.clone()).await.unwrap();
        // One that was given up while it was being saved may be there.
        let is_right = saved == [1, 2, 3] || (inner.is_none() && saved == [1, 3]);
        assert!(
            result.is_ok() && is_right,
            "{most} polls: {result:?}, saved {saved:?}"
        );
        if inner.is_some() {
            break;
        }
    }
}
