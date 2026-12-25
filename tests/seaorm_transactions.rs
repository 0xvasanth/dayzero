//! What is saved by transactions of SeaORM inside each other: what `transaction` returned, and
//! nothing else.
#![cfg(all(feature = "seaorm", feature = "postgres"))]

#[path = "support/clients/mod.rs"]
mod common;
#[path = "support/database/mod.rs"]
mod database;

use std::cell::Cell;
use std::time::Duration;

use common::Logs;
use database::TestDb;
use database::nested::{
    self, IDS, Step, TAKEN, expected, finish, give_up_when, gives_up_early, ids_of, wait_for,
};
use dayzero::database::{seaorm::connect, transaction};
use dayzero::sea_orm::{
    ActiveModelTrait, ActiveValue::Set, ColumnTrait, ConnectionTrait, DatabaseTransaction,
    DbBackend, DbConn, EntityTrait, IsolationLevel, QueryFilter, QueryOrder, Statement,
    TransactionTrait,
};
use dayzero::{Error, Result};
use futures::future::{BoxFuture, FutureExt, LocalBoxFuture};
use futures::{StreamExt, stream};
use tokio::sync::{Barrier, Notify};

mod item {
    use dayzero::sea_orm::{self, entity::prelude::*};

    #[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
    #[sea_orm(table_name = "items")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

async fn add(tx: &DatabaseTransaction, id: i64) -> Result<()> {
    item::ActiveModel { id: Set(id) }.insert(tx).await?;
    Ok(())
}

/// A database with the row `TAKEN`.
async fn open() -> Option<(TestDb, DbConn)> {
    let db = TestDb::create().await?;
    let sql =
        format!("CREATE TABLE items (id BIGINT PRIMARY KEY); INSERT INTO items VALUES ({TAKEN})");
    db.client().await.batch_execute(&sql).await.unwrap();
    let pool = connect(&db.config).await.unwrap();
    Some((db, pool))
}

async fn saved(db: &DbConn, ids: std::ops::Range<i64>) -> Vec<i64> {
    let rows = item::Entity::find()
        .filter(item::Column::Id.between(ids.start, ids.end - 1))
        .order_by_asc(item::Column::Id);
    let rows = rows.all(db).await.unwrap();
    rows.into_iter().map(|row| row.id).collect()
}

async fn delete_all(db: &DbConn) {
    let rows = item::Entity::delete_many().filter(item::Column::Id.ne(TAKEN));
    rows.exec(db).await.unwrap();
}

/// Take the steps and go on after every error. Returns the rows that were added.
fn take<'a>(
    tx: &'a DatabaseTransaction,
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
                    let inner = transaction(tx, async |tx| {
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
            // SeaORM undoes the outer one with an inner one that is given up as it starts.
            let is_undone = result.is_none() && gives_up_early(&steps);
            let is_right =
                (result == expected || is_undone) && saved == result.clone().unwrap_or_default();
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

/// An inner transaction that failed comes first, because sqlx gives the next one its name. The rows
/// of the outer transaction are 1 and 3, and 2 is the one of the inner.
#[tokio::test]
async fn giving_up_an_inner_transaction_at_any_moment_loses_nothing_in_silence() {
    let Some((_test, db)) = open().await else {
        return;
    };
    let (logs, _guard) = Logs::capture();
    let (mut went_on, mut undone) = (0, 0);
    let mut most = 1;
    // On a busy machine, one poll can find several answers, so that a round never stops in between.
    // Then another one follows.
    for _ in 0..500 {
        let mut inner = None;
        let result = transaction(&db, async |tx| {
            let failed: Result<()> = transaction(tx, async |_| Err(Error::not_found("note"))).await;
            assert!(failed.is_err());
            add(tx, 1).await?;
            let work = transaction(tx, async |tx| add(tx, 2).await);
            inner = give_up_when(|polls| polls == most, work).await;
            add(tx, 3).await
        });
        let result = result.await;
        let saved = saved(&db, 1..4).await;
        delete_all(&db).await;
        let is_right = match (&result, &inner) {
            (Err(error), _) => saved.is_empty() && error.status == 500,
            // Given up while it was being saved: it may be there.
            (Ok(()), None) => saved == [1, 3] || saved == [1, 2, 3],
            (Ok(()), Some(_)) => saved == [1, 2, 3],
        };
        assert!(is_right, "{most} polls: {result:?}, saved {saved:?}");
        if inner.is_some() {
            assert!(result.is_ok(), "{result:?}");
            if went_on > 0 && undone > 0 {
                break;
            }
            most = 1;
            continue;
        }
        *(if result.is_ok() {
            &mut went_on
        } else {
            &mut undone
        }) += 1;
        most += 1;
    }
    assert!(went_on > 0, "most of the time only the inner one is undone");
    assert!(undone > 0, "no try gave up while the savepoint was made");
    let logs = logs.text();
    assert!(logs.contains("around the whole transaction"), "{logs}");
}

/// Savepoints end in the reverse order, so one that fails would take the other with it. And after an
/// error in one, Postgres would refuse to start the other.
#[tokio::test]
async fn inner_transactions_side_by_side_do_not_mix() {
    let Some((_test, db)) = open().await else {
        return;
    };
    let result = transaction(&db, async |tx| {
        let has_failed = Notify::new();
        let fails = transaction(tx, async |tx| {
            add(tx, 1).await?;
            let error = add(tx, TAKEN).await;
            has_failed.notify_one();
            // Anything else that takes time, so that the other one gets the connection.
            tokio::time::sleep(Duration::from_millis(50)).await;
            error
        });
        let works = async {
            has_failed.notified().await;
            let work = async |tx: &DatabaseTransaction| {
                add(tx, 2).await?;
                add(tx, 3).await
            };
            transaction(tx, work).await
        };
        let (failed, worked) = futures::join!(fails, works);
        Ok((failed.is_err(), worked.is_ok()))
    });
    assert_eq!(result.await.unwrap(), (true, true));
    assert_eq!(saved(&db, 1..20).await, [2, 3]);
}

/// Only transactions on the same connection have to wait for each other.
#[tokio::test]
async fn transactions_on_other_connections_run_at_the_same_time() {
    let Some((_test, db)) = open().await else {
        return;
    };
    let both = Barrier::new(2);
    let one = async |id| {
        let work = async |tx: &DatabaseTransaction| {
            both.wait().await;
            add(tx, id).await
        };
        transaction(&db, work).await
    };
    let result = transaction(&db, async |tx| {
        let (first, second) = futures::join!(one(1), one(2));
        first?;
        second?;
        add(tx, 3).await
    });
    let result = tokio::time::timeout(Duration::from_secs(20), result).await;
    result.expect("they wait for each other").unwrap();
    assert_eq!(saved(&db, 1..4).await, [1, 2, 3]);
}

/// The inner transaction belongs to the first one, although the code runs in the second.
#[tokio::test]
async fn a_transaction_on_another_connection_hides_nothing() {
    let Some((_test, db)) = open().await else {
        return;
    };
    let mut undone = 0;
    // More than one round for a busy machine, as above.
    for most in (1..=6).cycle().take(300) {
        let result = transaction(&db, async |first| {
            add(first, 1).await?;
            let second = transaction(&db, async |second| {
                add(second, 11).await?;
                let work = transaction(first, async |tx| add(tx, 2).await);
                give_up_when(|polls| polls == most, work).await;
                Ok(())
            });
            let _ = second.await;
            add(first, 3).await
        });
        let result = result.await;
        let saved = saved(&db, 1..4).await;
        delete_all(&db).await;
        let is_right = match result {
            Ok(()) => saved == [1, 3] || saved == [1, 2, 3],
            Err(_) => saved.is_empty(),
        };
        assert!(is_right, "{most} polls: {result:?}, saved {saved:?}");
        undone += i32::from(result.is_err());
        if most == 6 && undone > 0 {
            break;
        }
    }
    assert!(undone > 0, "no try gave up while the savepoint was made");
}

/// The way that the docs of `transaction` describe.
#[tokio::test]
async fn a_transaction_with_another_isolation_level_works_the_same_way() {
    let Some((_test, db)) = open().await else {
        return;
    };
    for ends_well in [false, true] {
        let level = Some(IsolationLevel::Serializable);
        let tx = db.begin_with_config(level, None).await.unwrap();
        let result = transaction(&tx, async |tx| {
            add(tx, 1).await?;
            let shown = tx.query_one_raw(Statement::from_string(
                DbBackend::Postgres,
                "SHOW transaction_isolation",
            ));
            let level: String = shown.await?.unwrap().try_get_by_index(0)?;
            assert_eq!(level, "serializable");
            if !ends_well {
                _ = add(tx, TAKEN).await;
            }
            Ok(())
        });
        assert_eq!(result.await.is_ok(), ends_well);
        tx.commit().await.unwrap();
        let expected: &[i64] = if ends_well { &[1] } else { &[] };
        assert_eq!(saved(&db, 1..4).await, expected);
    }
}

/// Also in a transaction that the app began itself, as long as all of it is in one `transaction`.
#[tokio::test]
async fn inner_transactions_of_an_own_transaction_do_not_mix() {
    let Some((_test, db)) = open().await else {
        return;
    };
    let level = Some(IsolationLevel::Serializable);
    let tx = db.begin_with_config(level, None).await.unwrap();
    let result = transaction(&tx, async |tx| {
        let fails = transaction(tx, async |tx| {
            add(tx, 1).await?;
            tokio::time::sleep(Duration::from_millis(100)).await;
            add(tx, TAKEN).await
        });
        let works = transaction(tx, async |tx| add(tx, 2).await);
        let (failed, worked) = futures::join!(fails, works);
        assert!(failed.is_err());
        worked
    });
    result.await.unwrap();
    tx.commit().await.unwrap();
    assert_eq!(saved(&db, 1..4).await, [2]);
}

/// A web handler has to be `Send`, also with a transaction inside another.
#[test]
fn inner_transactions_work_in_a_handler() {
    fn handler(db: DbConn) -> BoxFuture<'static, Result<()>> {
        let work = async move {
            transaction(&db, async |tx| {
                transaction(tx, async |tx| add(tx, 1).await).await
            })
            .await
        };
        work.boxed()
    }
    let _ = handler;
}
