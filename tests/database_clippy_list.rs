//! The ready list for Clippy, `examples/starter/clippy.toml`, against the ORMs in use.
//!
//! Each name of the list stands here beside a call of that function. So an ORM that renames one
//! breaks this build. This shows that Clippy finds and rejects every one:
//!
//! ```sh
//! CLIPPY_CONF_DIR=examples/starter cargo clippy --all-features --test database_clippy_list
//! ```
#![cfg(all(feature = "seaorm", feature = "toasty", feature = "postgres"))]
#![allow(
    unreachable_code,
    clippy::diverging_sub_expression,
    clippy::let_underscore_future
)]

use std::collections::BTreeSet;

use sea_orm::{
    ConnectionTrait, DatabaseTransaction, DbConn, DbErr, EntityTrait, FromQueryResult, SelectModel,
    SelectorRaw, Statement, StreamTrait, TransactionSession, TransactionTrait, TryGetableMany,
    sea_query::{ColumnDef, Expr, Table},
};
use sea_orm_migration::seaql_migrations::{Column, Entity, Model};
use toasty::Executor;

const LIST: &str = include_str!("../examples/starter/clippy.toml");

/// A value for a call that is compiled and never made.
fn any<T>() -> T {
    unreachable!("only the compiler looks at this")
}

/// The names, and a function that calls each.
macro_rules! calls {
    ($($name:literal => $call:expr;)*) => {
        const NAMES: &[&str] = &[$($name),*];

        #[allow(dead_code)]
        fn calls() {
            $(let _ = $call;)*
        }
    };
}

fn sea() -> &'static DbConn {
    any()
}

calls! {
    "sea_orm::raw_sql" => {
        let id = 1;
        sea_orm::raw_sql!(Postgres, "SELECT {id}")
    };
    "sea_orm::ConnectionTrait::execute_raw" => sea().execute_raw(any());
    "sea_orm::ConnectionTrait::execute_unprepared" => sea().execute_unprepared("");
    "sea_orm::ConnectionTrait::query_all_raw" => sea().query_all_raw(any());
    "sea_orm::ConnectionTrait::query_one_raw" => sea().query_one_raw(any());
    "sea_orm::DatabaseConnection::get_postgres_connection_pool" =>
        sea().get_postgres_connection_pool();
    "sea_orm::FromQueryResult::find_by_statement" => Model::find_by_statement(any());
    "sea_orm::Select::from_raw_sql" => Entity::find().from_raw_sql(any());
    "sea_orm::SelectorRaw::from_statement" => SelectorRaw::<SelectModel<Model>>::from_statement::<Model>(any());
    "sea_orm::Statement::from_sql_and_values" => Statement::from_sql_and_values(any(), "", []);
    "sea_orm::Statement::from_string" => Statement::from_string(any(), "");
    "sea_orm::StreamTrait::stream_raw" => sea().stream_raw(any());
    "sea_orm::TryGetableMany::find_by_statement" =>
        <(i32, i32)>::find_by_statement::<Column>(any());
    "sea_query::ColumnDef::extra" => ColumnDef::new("").extra("");
    "sea_query::Expr::cust" => Expr::cust("");
    "sea_query::Expr::cust_with_expr" => Expr::cust_with_expr("", 1);
    "sea_query::Expr::cust_with_exprs" => Expr::cust_with_exprs("", [any()]);
    "sea_query::Expr::cust_with_values" => Expr::cust_with_values("", [1]);
    "sea_query::TableCreateStatement::extra" => Table::create().extra("");
    "sea_orm::DatabaseConnection::transaction_async" =>
        sea().transaction_async(async |_| Ok::<_, DbErr>(()));
    "sea_orm::DatabaseConnection::transaction_with_config_async" =>
        sea().transaction_with_config_async(async |_| Ok::<_, DbErr>(()), None, None);
    "sea_orm::DatabaseTransaction::commit" => any::<DatabaseTransaction>().commit();
    "sea_orm::DatabaseTransaction::transaction_async" =>
        any::<&DatabaseTransaction>().transaction_async(async |_| Ok::<_, DbErr>(()));
    "sea_orm::DatabaseTransaction::transaction_with_config_async" =>
        any::<&DatabaseTransaction>()
            .transaction_with_config_async(async |_| Ok::<_, DbErr>(()), None, None);
    "sea_orm::TransactionSession::commit" =>
        TransactionSession::commit(any::<DatabaseTransaction>());
    "sea_orm::TransactionTrait::begin" => sea().begin();
    "sea_orm::TransactionTrait::begin_with_config" => sea().begin_with_config(None, None);
    "sea_orm::TransactionTrait::begin_with_options" => sea().begin_with_options(any());
    "sea_orm::TransactionTrait::transaction" =>
        sea().transaction(|_| Box::pin(async { Ok::<_, DbErr>(()) }));
    "sea_orm::TransactionTrait::transaction_with_config" =>
        sea().transaction_with_config(|_| Box::pin(async { Ok::<_, DbErr>(()) }), None, None);
    "toasty::sql::query" => toasty::sql::query("");
    "toasty::sql::statement" => toasty::sql::statement("");
    "toasty::Executor::exec_raw_sql" => any::<&mut toasty::Db>().exec_raw_sql(any());
    "toasty::Connection::transaction" => any::<&mut toasty::Connection>().transaction();
    "toasty::Connection::transaction_builder" =>
        any::<&mut toasty::Connection>().transaction_builder();
    "toasty::Db::transaction" => any::<&mut toasty::Db>().transaction();
    "toasty::Db::transaction_builder" => any::<&mut toasty::Db>().transaction_builder();
    "toasty::Executor::transaction" => any::<&mut dyn Executor>().transaction();
    "toasty::Transaction::commit" => any::<toasty::Transaction<'_>>().commit();
    "toasty::Transaction::transaction" => any::<&mut toasty::Transaction<'_>>().transaction();
}

#[test]
fn every_name_in_the_list_is_a_function_of_the_orms_and_has_a_reason() {
    let list: toml::Table = LIST.parse().unwrap();
    let mut listed = BTreeSet::new();
    for key in ["disallowed-macros", "disallowed-methods"] {
        for entry in list[key].as_array().unwrap() {
            assert!(!entry["reason"].as_str().unwrap().is_empty(), "{entry}");
            assert!(
                listed.insert(entry["path"].as_str().unwrap()),
                "twice: {entry}"
            );
        }
    }
    assert_eq!(listed, NAMES.iter().copied().collect());
}
