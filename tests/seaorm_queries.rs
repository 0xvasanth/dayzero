//! What a failed query and a transaction of SeaORM mean for the caller.
#![cfg(all(feature = "seaorm", feature = "postgres"))]

#[path = "support/clients/mod.rs"]
mod common;
#[path = "support/database/mod.rs"]
mod database;

use std::panic::AssertUnwindSafe;

use common::Logs;
use database::{TestDb, count};
use dayzero::database::{seaorm::connect, transaction};
use dayzero::sea_orm::{ActiveModelTrait, ActiveValue::Set, DbConn, EntityTrait, IntoActiveModel};
use dayzero::{Error, Name, Named, Result};
use futures::FutureExt;

mod item {
    use dayzero::sea_orm::{self, entity::prelude::*};

    #[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
    #[sea_orm(table_name = "secret_items")]
    pub struct Model {
        #[sea_orm(primary_key, auto_increment = false)]
        pub id: i64,
        /// The table does not allow a missing one, and none below 1.
        pub amount: Option<i32>,
        pub parent: Option<i64>,
        pub code: String,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

mod nowhere {
    use dayzero::sea_orm::{self, entity::prelude::*};

    #[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
    #[sea_orm(table_name = "secret_nowhere")]
    pub struct Model {
        #[sea_orm(primary_key)]
        pub id: i64,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}
    impl ActiveModelBehavior for ActiveModel {}
}

const TABLE: &str = "CREATE TABLE secret_items (id BIGINT PRIMARY KEY,
     amount INT NOT NULL CHECK (amount > 0), parent BIGINT REFERENCES secret_items,
     code VARCHAR(5) NOT NULL)";
const ALL: &str = "SELECT count(*) FROM secret_items";

fn item(id: i64, amount: Option<i32>, parent: Option<i64>, code: &str) -> item::ActiveModel {
    item::ActiveModel {
        id: Set(id),
        amount: Set(amount),
        parent: Set(parent),
        code: Set(code.to_owned()),
    }
}

fn good(id: i64) -> item::ActiveModel {
    item(id, Some(1), None, "ok")
}

async fn open() -> Option<(TestDb, DbConn)> {
    let db = TestDb::create().await?;
    db.client().await.batch_execute(TABLE).await.unwrap();
    let pool = connect(&db.config).await.unwrap();
    Some((db, pool))
}

#[tokio::test]
async fn each_kind_of_error_has_its_status_and_names_nothing() {
    let Some((_db, db)) = open().await else {
        return;
    };
    good(1).insert(&db).await.unwrap();
    let (logs, _guard) = Logs::capture();
    let refused = [
        (item(1, Some(1), None, "ok"), 409),
        (item(2, None, None, "ok"), 422),
        (item(3, Some(-7), None, "ok"), 422),
        (item(4, Some(1), Some(99), "ok"), 422),
        (item(5, Some(1), None, "far too long"), 422),
    ];
    let mut errors = Vec::new();
    for (row, status) in refused {
        errors.push((row.insert(&db).await.unwrap_err(), status));
    }
    errors.push((good(42).update(&db).await.unwrap_err(), 404));
    errors.push((nowhere::Entity::find().one(&db).await.unwrap_err(), 500));
    for (error, status) in errors {
        let text = error.to_string();
        let error = Error::from(error);
        let body = serde_json::to_string(&error).unwrap();
        assert_eq!(error.status, status, "{text}");
        assert_eq!(status == 409, error.code.as_ref() == "ALREADY_EXISTS");
        for name in ["secret", "amount", "parent", "far too long", "SQL"] {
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
        let (a, b) = (good(1).insert(tx).await?, good(2).insert(tx).await?);
        Ok(a.id + b.id)
    });
    assert_eq!(sum.await.unwrap(), 3);

    let refused: Result<()> = transaction(&db, async |tx| {
        good(3).insert(tx).await?;
        Err(Error::not_found("note"))
    })
    .await;
    assert_eq!(
        refused.unwrap_err().status,
        404,
        "the app's own error arrives as it is"
    );

    let panicked = transaction(&db, async |tx| {
        good(4).insert(tx).await?;
        if count(&client, ALL).await == 2 {
            panic!("a mistake in the app");
        }
        Ok(())
    });
    assert!(AssertUnwindSafe(panicked).catch_unwind().await.is_err());

    let given_up = transaction(&db, async |tx| {
        good(5).insert(tx).await?;
        std::future::pending::<Result<()>>().await
    });
    let limit = std::time::Duration::from_millis(300);
    assert!(tokio::time::timeout(limit, given_up).await.is_err());

    assert_eq!(item::Entity::find().all(&db).await.unwrap().len(), 2);
}

#[tokio::test]
async fn an_ignored_error_is_not_reported_as_success() {
    let Some((test, db)) = open().await else {
        return;
    };
    good(1).insert(&db).await.unwrap();
    let (logs, _guard) = Logs::capture();
    let careless = transaction(&db, async |tx| {
        good(2).insert(tx).await?;
        let _ = good(1).insert(tx).await;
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
        good(1).insert(tx).await?;
        let twice = transaction(tx, async |tx| Ok(good(1).insert(tx).await?)).await;
        assert_eq!(twice.unwrap_err().status, 409);
        transaction(tx, async |tx| Ok(good(2).insert(tx).await?)).await?;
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
    async fn handler(db: Named<Reports, DbConn>, code: String) -> Result<i64> {
        let code = &code;
        transaction(&db, async |tx| {
            let mut row = good(1).insert(tx).await?.into_active_model();
            row.code = Set(code.clone());
            Ok(row.update(tx).await?.id)
        })
        .await
    }
    let Some((_db, db)) = open().await else {
        return;
    };
    let handled = tokio::spawn(handler(Named::new(db), "new".into())).await;
    assert_eq!(handled.unwrap().unwrap(), 1);
}

#[tokio::test]
async fn a_database_that_is_gone_is_temporarily_unavailable() {
    let Some((test, db)) = open().await else {
        return;
    };
    let lost = transaction(&db, async |tx| {
        test.drop_now().await;
        Ok(good(1).insert(tx).await?)
    });
    assert_eq!(lost.await.unwrap_err().status, 503);
}
