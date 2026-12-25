//! What a failed query and a transaction of Toasty mean for the caller.
#![cfg(all(feature = "toasty", feature = "postgres"))]
// `toasty::Model` expands to a `target_os` check that this compiler does not know.
#![allow(unexpected_cfgs)]

#[path = "support/clients/mod.rs"]
mod common;
#[path = "support/database/mod.rs"]
mod database;

use std::panic::AssertUnwindSafe;

use common::Logs;
use database::{TestDb, count};
use dayzero::database::{toasty::connect, transaction};
use dayzero::toasty::{self, Db, Executor};
use dayzero::{Error, Name, Named, Result};
use futures::FutureExt;

#[derive(Debug, toasty::Model)]
#[table = "secret_items"]
struct Item {
    #[key]
    id: i64,
    /// The table does not allow a missing one, and none below 1.
    amount: Option<i32>,
    parent: Option<i64>,
    #[version]
    version: u64,
}

#[derive(Debug, toasty::Model)]
#[table = "secret_nowhere"]
struct Nowhere {
    #[key]
    id: i64,
}

const TABLE: &str = "CREATE TABLE secret_items (id BIGINT PRIMARY KEY,
     amount INT NOT NULL CHECK (amount > 0), parent BIGINT REFERENCES secret_items,
     version BIGINT NOT NULL)";
const RULE: &str = "BUSINESS_RULE_VIOLATION";
const ALL: &str = "SELECT count(*) FROM secret_items";

type Outcome = Result<Item, toasty::Error>;

async fn add(db: &mut dyn Executor, id: i64, amount: Option<i32>, parent: Option<i64>) -> Outcome {
    toasty::create!(Item { id, amount, parent }).exec(db).await
}

async fn good(db: &mut dyn Executor, id: i64) -> Outcome {
    add(db, id, Some(1), None).await
}

async fn open() -> Option<(TestDb, Db)> {
    let db = TestDb::create().await?;
    db.client().await.batch_execute(TABLE).await.unwrap();
    let pool = connect(&db.config, toasty::models!(Item, Nowhere))
        .await
        .unwrap();
    Some((db, pool))
}

#[tokio::test]
async fn each_kind_of_error_has_its_status_and_names_nothing() {
    let Some((_db, mut db)) = open().await else {
        return;
    };
    let mut first = good(&mut db, 1).await.unwrap();
    let mut outdated = Item::get_by_id(&mut db, 1).await.unwrap();
    toasty::update!(first { amount: Some(2) })
        .exec(&mut db)
        .await
        .unwrap();

    let (logs, _guard) = Logs::capture();
    let errors = [
        (good(&mut db, 1).await.unwrap_err(), 409, "ALREADY_EXISTS"),
        (add(&mut db, 2, None, None).await.unwrap_err(), 422, RULE),
        (
            add(&mut db, 3, Some(-7), None).await.unwrap_err(),
            422,
            RULE,
        ),
        (
            add(&mut db, 4, Some(1), Some(99)).await.unwrap_err(),
            422,
            RULE,
        ),
        (
            Item::get_by_id(&mut db, 42).await.unwrap_err(),
            404,
            "NOT_FOUND",
        ),
        (
            toasty::update!(outdated { amount: Some(3) })
                .exec(&mut db)
                .await
                .unwrap_err(),
            409,
            "RESOURCE_CONFLICT",
        ),
        (
            Nowhere::get_by_id(&mut db, 1).await.unwrap_err(),
            500,
            "INTERNAL_SERVER_ERROR",
        ),
    ];
    for (error, status, code) in errors {
        let text = error.to_string();
        let error = Error::from(error);
        let body = serde_json::to_string(&error).unwrap();
        let told = (error.status, error.code.as_ref());
        assert_eq!(told, (status, code), "{text}");
        for name in ["secret", "amount", "parent", "version"] {
            assert!(!body.contains(name), "{text}: {body}");
        }
    }
    let logs = logs.text();
    assert!(
        logs.contains("secret_nowhere"),
        "the log has the cause of a 500: {logs}"
    );
    for rule in ["secret_items_pkey", "amount", "secret_items_amount_check"] {
        let rule = format!("rule=\"{rule}\"");
        assert!(
            logs.contains(&rule),
            "and what refused a 4xx, {rule}: {logs}"
        );
    }
}

#[tokio::test]
async fn a_transaction_saves_everything_or_nothing() {
    let Some((test, db)) = open().await else {
        return;
    };
    let client = test.client().await;
    let sum = transaction(&db, async |tx| {
        Ok(good(tx, 1).await?.id + good(tx, 2).await?.id)
    });
    assert_eq!(sum.await.unwrap(), 3);

    let refused: Result<()> = transaction(&db, async |tx| {
        good(tx, 3).await?;
        Err(Error::not_found("note"))
    })
    .await;
    assert_eq!(
        refused.unwrap_err().status,
        404,
        "the app's own error arrives as it is"
    );

    let panicked = transaction(&db, async |tx| {
        good(tx, 4).await?;
        if count(&client, ALL).await == 2 {
            panic!("a mistake in the app");
        }
        Ok(())
    });
    assert!(AssertUnwindSafe(panicked).catch_unwind().await.is_err());

    let given_up = transaction(&db, async |tx| {
        good(tx, 5).await?;
        std::future::pending::<Result<()>>().await
    });
    let limit = std::time::Duration::from_millis(300);
    assert!(tokio::time::timeout(limit, given_up).await.is_err());

    assert_eq!(Item::all().exec(&mut db.clone()).await.unwrap().len(), 2);
}

#[tokio::test]
async fn an_ignored_error_is_not_reported_as_success() {
    let Some((test, mut db)) = open().await else {
        return;
    };
    good(&mut db, 1).await.unwrap();
    let (logs, _guard) = Logs::capture();
    let careless = transaction(&mut db, async |tx| {
        good(tx, 2).await?;
        let _ = good(tx, 1).await;
        Ok(())
    });
    assert_eq!(careless.await.unwrap_err().status, 500);
    assert!(
        logs.text().contains("an error in it was ignored"),
        "{}",
        logs.text()
    );
    assert_eq!(count(&test.client().await, ALL).await, 1);
}

#[tokio::test]
async fn an_inner_transaction_may_fail_alone() {
    let Some((test, db)) = open().await else {
        return;
    };
    transaction(&db, async |tx| {
        good(tx, 1).await?;
        let twice = transaction(&mut *tx, async |tx| Ok(good(tx, 1).await?)).await;
        assert_eq!(twice.unwrap_err().status, 409);
        transaction(tx, async |tx| Ok(good(tx, 2).await?)).await?;
        Ok(())
    })
    .await
    .unwrap();
    assert_eq!(count(&test.client().await, ALL).await, 2);
}

#[tokio::test]
async fn it_works_in_a_handler_and_on_a_named_database() {
    struct Reports;
    impl Name for Reports {
        const NAME: &'static str = "reports";
    }
    /// A web handler has to be `Send`, and keeps what it was given.
    async fn handler(db: Named<Reports, Db>, amounts: Vec<i32>) -> Result<i64> {
        let amounts = &amounts;
        transaction(&db, async |tx| {
            let mut sum = 0;
            for (id, amount) in (1..).zip(amounts) {
                sum += add(tx, id, Some(*amount), None).await?.id;
            }
            Ok(sum)
        })
        .await
    }
    let Some((_db, db)) = open().await else {
        return;
    };
    let handled = tokio::spawn(handler(Named::new(db), vec![5, 6])).await;
    assert_eq!(handled.unwrap().unwrap(), 3);
}

#[tokio::test]
async fn a_database_that_is_gone_is_temporarily_unavailable() {
    let Some((test, db)) = open().await else {
        return;
    };
    let lost = transaction(&db, async |tx| {
        test.drop_now().await;
        Ok(good(tx, 1).await?)
    });
    assert_eq!(lost.await.unwrap_err().status, 503);
}
