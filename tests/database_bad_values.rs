//! A value that Postgres can do nothing with, such as a text with NUL, whatever stands in the table.
//!
//! Whoever sends one must hear that it is their mistake, and must not be able to fill the log with
//! errors.
#![cfg(all(feature = "postgres", any(feature = "seaorm", feature = "toasty")))]
// `toasty::Model` expands to a `target_os` check that this compiler does not know.
#![allow(unexpected_cfgs)]

#[path = "support/clients/mod.rs"]
mod common;
#[path = "support/database/mod.rs"]
mod database;

const TEXT: &str = "A text has a character that cannot be stored, such as NUL";
const DAY: &str = "A date or time is wrong or out of range";
const NUMBER: &str = "A number is out of range";
const SEARCH: &str = r"A search text ends with a character that cannot be its last, such as `\`";
#[cfg(feature = "seaorm")]
const PATTERN: &str = "A search pattern is not a valid regular expression";

#[cfg(feature = "seaorm")]
mod seaorm {
    use dayzero::Error;
    use dayzero::database::seaorm::connect;
    use dayzero::sea_orm::prelude::Date;
    use dayzero::sea_orm::sea_query::{Expr, ExprTrait, extension::postgres::PgBinOper};
    use dayzero::sea_orm::{
        ActiveModelTrait, ColumnTrait, DbErr, EntityTrait, IntoActiveModel, QueryFilter,
    };

    use super::common::Logs;
    use super::database::TestDb;
    use super::{DAY, NUMBER, PATTERN, SEARCH, TEXT};

    mod paper {
        use dayzero::sea_orm::{self, entity::prelude::*};

        #[derive(Clone, Debug, Default, PartialEq, DeriveEntityModel)]
        #[sea_orm(table_name = "secret_papers")]
        pub struct Model {
            #[sea_orm(primary_key, auto_increment = false)]
            pub id: i64,
            pub title: String,
            pub data: Option<Json>,
            pub day: Option<Date>,
            pub copies: i32,
        }

        #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
        pub enum Relation {}
        impl ActiveModelBehavior for ActiveModel {}
    }

    const PAPERS: &str = "CREATE TABLE secret_papers (id BIGINT PRIMARY KEY, title TEXT NOT NULL,
         data JSONB, day DATE, copies INT NOT NULL)";

    #[tokio::test]
    async fn it_is_the_callers_mistake() {
        let Some(test) = TestDb::create().await else {
            return;
        };
        test.client().await.batch_execute(PAPERS).await.unwrap();
        let db = connect(&test.config).await.unwrap();
        let add = async |paper: paper::Model| paper.into_active_model().insert(&db).await;
        let find = async |which: Expr| paper::Entity::find().filter(which).all(&db).await;
        let titled = |title: &str| paper::Model {
            title: title.into(),
            ..Default::default()
        };
        let first = paper::Model {
            copies: 7,
            ..titled(r"tax\")
        };
        add(first).await.unwrap();

        let (logs, _guard) = Logs::capture();
        let with_nul = paper::Model {
            data: Some(serde_json::json!({"note": "tax\0"})),
            ..Default::default()
        };
        let too_early = paper::Model {
            day: Some(Date::MIN),
            ..Default::default()
        };
        let more = Expr::col(paper::Column::Copies).add(i32::MAX);
        let more = paper::Entity::update_many().col_expr(paper::Column::Copies, more);
        let no_day = Expr::col(paper::Column::Day).eq(Expr::val("tax").cast_as("date"));
        let half_pattern = Expr::col(paper::Column::Title).binary(PgBinOper::Regex, "tax(");
        let refused: [(Option<DbErr>, &str); 9] = [
            (add(titled("tax\0")).await.err(), TEXT),
            (find(paper::Column::Title.eq("tax\0")).await.err(), TEXT),
            (add(with_nul).await.err(), TEXT),
            (add(too_early).await.err(), DAY),
            (find(no_day).await.err(), DAY),
            (more.exec(&db).await.err(), NUMBER),
            (
                find(paper::Column::Title.ends_with(r"tax\")).await.err(),
                SEARCH,
            ),
            (find(paper::Column::Title.like(r"tax\")).await.err(), SEARCH),
            (find(half_pattern).await.err(), PATTERN),
        ];
        for (error, message) in refused {
            let error = Error::from(error.expect(message));
            let told = (error.status, error.code.as_ref(), error.message.as_str());
            assert_eq!(told, (422, "VALIDATION_ERROR", message));
        }
        let logs = logs.text();
        assert!(!logs.contains(" ERROR ") && !logs.contains("tax"), "{logs}");
    }

    /// Every column with an index has this limit, also a `TEXT` that is only unique.
    #[tokio::test]
    async fn a_text_that_is_too_long_for_an_index_is_the_callers_mistake() {
        let Some(test) = TestDb::create().await else {
            return;
        };
        let unique = format!("{PAPERS}; CREATE UNIQUE INDEX ON secret_papers (title)");
        test.client().await.batch_execute(&unique).await.unwrap();
        let db = connect(&test.config).await.unwrap();
        // Numbers without a pattern, because Postgres compresses a text before it measures it.
        let long = (1..5_000_u64).map(|n| format!("{:x}", n * 2_654_435_761));
        let paper = paper::Model {
            title: long.collect(),
            ..Default::default()
        };

        let (logs, _guard) = Logs::capture();
        let refused = paper.into_active_model().insert(&db).await.unwrap_err();
        let error = Error::from(refused);
        let told = (error.status, error.code.as_ref());
        assert_eq!(told, (422, "BUSINESS_RULE_VIOLATION"));
        let logs = logs.text();
        assert!(!logs.contains(" ERROR "), "{logs}");
    }
}

#[cfg(feature = "toasty")]
mod toasty {
    use dayzero::Error;
    use dayzero::database::toasty::connect;
    use dayzero::toasty;
    use jiff::Timestamp;

    use super::common::Logs;
    use super::database::TestDb;
    use super::{DAY, NUMBER, SEARCH, TEXT};

    #[derive(Debug, toasty::Model)]
    #[table = "secret_papers"]
    struct Paper {
        #[key]
        id: u64,
        title: Option<String>,
        at: Option<Timestamp>,
    }

    const PAPERS: &str =
        "CREATE TABLE secret_papers (id BIGINT PRIMARY KEY, title TEXT, at TIMESTAMPTZ)";

    #[tokio::test]
    async fn it_is_the_callers_mistake() {
        let Some(test) = TestDb::create().await else {
            return;
        };
        test.client().await.batch_execute(PAPERS).await.unwrap();
        let mut db = connect(&test.config, toasty::models!(Paper)).await.unwrap();
        let db = &mut db;
        let title = |text: &str| Some(text.to_owned());
        let first = toasty::create!(Paper {
            id: 1,
            title: title(r"tax\")
        });
        first.exec(db).await.unwrap();

        let (logs, _guard) = Logs::capture();
        let with_nul = toasty::create!(Paper {
            id: 2,
            title: title("tax\0")
        });
        let find_nul = Paper::filter(Paper::fields().title().eq(title("tax\0")));
        let too_early = toasty::create!(Paper {
            id: 3,
            at: Some(Timestamp::MIN)
        });
        let too_large = toasty::create!(Paper { id: u64::MAX });
        let half = Paper::filter(Paper::fields().title().like(r"tax\".to_owned()));
        let refused = [
            (with_nul.exec(db).await.err(), TEXT),
            (find_nul.exec(db).await.err(), TEXT),
            (too_early.exec(db).await.err(), DAY),
            (too_large.exec(db).await.err(), NUMBER),
            (Paper::get_by_id(db, u64::MAX).await.err(), NUMBER),
            (half.exec(db).await.err(), SEARCH),
        ];
        for (error, message) in refused {
            let error = Error::from(error.expect(message));
            let told = (error.status, error.code.as_ref(), error.message.as_str());
            assert_eq!(told, (422, "VALIDATION_ERROR", message));
        }
        let logs = logs.text();
        assert!(!logs.contains(" ERROR ") && !logs.contains("tax"), "{logs}");
    }
}
