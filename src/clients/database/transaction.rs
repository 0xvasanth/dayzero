//! Several changes that are saved together or not at all.

use std::future::Future;

use crate::{Named, Result};

/// Run `work` in a transaction: either everything it changes is saved, or nothing.
///
/// `db` is the connection of either ORM. The transaction is saved when `work` returns `Ok`. It is
/// undone when `work` returns an error or panics, and when the caller gives up.
///
/// Nobody can tell while it is being saved. If the caller gives up at that moment, the connection
/// is lost, or `query_timeout_secs` is over, everything may be saved although there is no `Ok`.
///
#[cfg_attr(feature = "seaorm", doc = "```no_run")]
#[cfg_attr(not(feature = "seaorm"), doc = "```ignore")]
/// use dayzero::{Result, database::transaction, sea_orm::{ActiveModelTrait, DbConn}};
/// # mod account {
/// #     use dayzero::sea_orm::{self, entity::prelude::*};
/// #     #[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
/// #     #[sea_orm(table_name = "accounts")]
/// #     pub struct Model { #[sea_orm(primary_key)] pub id: i64, pub balance: i64 }
/// #     #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
/// #     pub enum Relation {}
/// #     impl ActiveModelBehavior for ActiveModel {}
/// # }
///
/// async fn pay(db: DbConn, from: account::ActiveModel, to: account::ActiveModel) -> Result<()> {
///     transaction(&db, async |tx| {
///         from.update(tx).await?;
///         to.update(tx).await?;
///         Ok(())
///     })
///     .await
/// }
/// ```
///
/// # A query that may fail
///
/// After a failed query, Postgres saves nothing more in that transaction. The commit of both ORMs
/// reports success all the same. This function returns an error instead, so an error in `work`
/// cannot be ignored by accident.
///
/// To go on after a failure on purpose, put that query into a transaction inside this one. Only
/// the inner one is undone:
///
#[cfg_attr(feature = "seaorm", doc = "```no_run")]
#[cfg_attr(not(feature = "seaorm"), doc = "```ignore")]
/// # use dayzero::{Result, database::transaction, sea_orm::{ActiveModelTrait, DbConn}};
/// # mod tag {
/// #     use dayzero::sea_orm::{self, entity::prelude::*};
/// #     #[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
/// #     #[sea_orm(table_name = "tags")]
/// #     pub struct Model { #[sea_orm(primary_key)] pub id: i64 }
/// #     #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
/// #     pub enum Relation {}
/// #     impl ActiveModelBehavior for ActiveModel {}
/// # }
/// # async fn example(db: DbConn, tag: tag::ActiveModel) -> Result<()> {
/// transaction(&db, async |tx| {
///     let added = transaction(tx, async |tx| Ok(tag.insert(tx).await?)).await;
///     if let Err(error) = added && error.status != 409 {
///         return Err(error); // Anything but "it already exists".
///     }
///     Ok(())
/// })
/// .await
/// # }
/// ```
///
/// With Toasty, the inner call is `transaction(&mut *tx, …)`.
///
/// Inner transactions run one after the other. One that its caller gives up, for example because
/// of a time limit, is undone like one that failed, unless it was being saved at that moment. With
/// SeaORM there is an exception: given up while it starts or ends, it takes the outer one with it,
/// which then saves nothing and returns an error. So put a time limit around the whole transaction
/// where you can.
///
/// With SeaORM, two mistakes compile that lose changes although the result is `Ok`:
///
/// - Using the outer `tx` while an inner transaction runs, for example by joining the two. What it
///   writes then belongs to the inner one, and is undone with it.
/// - Calling `tx.begin()` in `work` instead of `transaction(tx, …)`. If what it returns is still
///   there when `work` ends, nothing at all is saved.
///
/// # Another isolation level
///
/// With SeaORM, `work` cannot change it with `SET TRANSACTION`, because it runs in an inner
/// transaction already. Start the transaction with SeaORM's `begin_with_config`, call
/// `transaction(&tx, …)` on it once, with everything inside, and commit it when that has returned
/// `Ok`. Two such calls at the same time do not wait for each other, and one can undo the other.
pub async fn transaction<Db, Work, T>(db: Db, work: Work) -> Result<T>
where
    Db: Transactional<Work, T>,
{
    db.run(work).await
}

/// What [`transaction`] can run on: a reference to a database or to a transaction, of either ORM.
///
/// `Work` is the closure. It gets the transaction and returns a [`Result`](crate::Result).
#[diagnostic::on_unimplemented(
    message = "`transaction` cannot run this on `{Self}`",
    label = "expected a reference to a database, such as `&db`",
    note = "the closure takes the transaction and returns `dayzero::Result`, as in `async |tx| Ok(())`"
)]
pub trait Transactional<Work, T> {
    /// Run `work` in a transaction, see [`transaction`].
    fn run(self, work: Work) -> impl Future<Output = Result<T>>;
}

impl<'a, N, Db, Work, T> Transactional<Work, T> for &'a Named<N, Db>
where
    &'a Db: Transactional<Work, T>,
{
    async fn run(self, work: Work) -> Result<T> {
        let db: &'a Db = self;
        db.run(work).await
    }
}
