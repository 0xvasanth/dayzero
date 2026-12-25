//! One migration written in Rust.

use std::fmt;

use sea_query::extension::postgres::{TypeAlterStatement, TypeCreateStatement, TypeDropStatement};
use sea_query::{
    DeleteStatement, ForeignKeyCreateStatement, ForeignKeyDropStatement, IndexCreateStatement,
    IndexDropStatement, InsertStatement, PostgresQueryBuilder, TableAlterStatement,
    TableCreateStatement, TableDropStatement, TableRenameStatement, TableTruncateStatement,
    UpdateStatement,
};

/// One migration written in Rust: some changes that happen together or not at all.
///
/// The changes come from [`sea_query`](crate::sea_query), the builder that SeaORM uses as well.
///
/// ```
/// use dayzero::database::toasty::Step;
/// use dayzero::sea_query::{ConditionalStatement, Expr, ExprTrait, Index, Query};
///
/// /// Move what `value` holds to `target`, and index the rows that have one.
/// fn move_value() -> Step {
///     Step::new()
///         .run(Query::update().table("actions").value("target", Expr::col("value")))
///         .run(
///             Index::create()
///                 .name("actions_target")
///                 .table("actions")
///                 .col("target")
///                 .and_where(Expr::col("target").is_not_null()),
///         )
/// }
/// ```
///
/// # A check on a column that exists
///
/// The builder cannot write this one directly. Add a new column with the check, copy the values,
/// drop the old column, and give the new one its name.
#[derive(Clone, Default)]
#[must_use]
pub struct Step {
    changes: Vec<String>,
}

impl Step {
    /// A step without changes.
    pub fn new() -> Self {
        Self::default()
    }

    /// Add a change. They run in this order.
    pub fn run(mut self, change: &impl Change) -> Self {
        self.changes.push(change.text(sealed::Token));
        self
    }

    /// The text for the database, or nothing if there are no changes.
    pub(super) fn text(&self) -> Option<String> {
        (!self.changes.is_empty()).then(|| self.changes.join(";\n"))
    }
}

impl fmt::Debug for Step {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Step with {} changes", self.changes.len())
    }
}

/// What a [`Step`] can do: a statement of [`sea_query`](crate::sea_query) that changes tables,
/// indexes, types or rows. An app cannot add its own, because that would be SQL text.
pub trait Change {
    #[doc(hidden)]
    fn text(&self, _: sealed::Token) -> String;
}

mod sealed {
    /// Only this file can name it, so no other can implement or call [`Change`](super::Change).
    pub struct Token;
}

macro_rules! changes {
    ($($statement:ty),* $(,)?) => {$(
        impl Change for $statement {
            fn text(&self, _: sealed::Token) -> String {
                self.to_string(PostgresQueryBuilder)
            }
        }
    )*};
}

changes!(
    DeleteStatement,
    ForeignKeyCreateStatement,
    ForeignKeyDropStatement,
    IndexCreateStatement,
    IndexDropStatement,
    InsertStatement,
    TableAlterStatement,
    TableCreateStatement,
    TableDropStatement,
    TableRenameStatement,
    TableTruncateStatement,
    TypeAlterStatement,
    TypeCreateStatement,
    TypeDropStatement,
    UpdateStatement,
);
