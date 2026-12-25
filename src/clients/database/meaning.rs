//! What a failed query means for whoever sent the request.

use crate::Error;
use crate::error::ErrorCode;

/// The code that Postgres answers with in a transaction in which something failed before.
pub(super) const ALREADY_FAILED: &str = "25P02";

/// What a failed query means for whoever sent the request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Meaning {
    /// The row is not there.
    Missing,
    /// There is one like it already.
    Duplicate,
    /// Somebody else changed the row first.
    #[cfg_attr(
        not(feature = "toasty"),
        allow(dead_code, reason = "SeaORM has no such error")
    )]
    Outdated,
    /// A rule of the table does not allow it.
    BrokenRule,
    /// Postgres can do nothing with a value, whatever stands in the table. The text says why.
    BadValue(&'static str),
    /// The database is away or too busy, so trying again can help.
    Unavailable,
    /// The app or its settings are wrong.
    Mistake,
}

impl Meaning {
    pub(super) const NUMBER_OUT_OF_RANGE: Self = Self::BadValue("A number is out of range");

    /// The meaning of an [error code of Postgres](https://www.postgresql.org/docs/current/errcodes-appendix.html).
    pub(super) fn of_code(code: &str) -> Self {
        let class = |classes: &[&str]| classes.iter().any(|class| code.starts_with(class));
        match code {
            // The same value again, or a range that overlaps another one.
            "23505" | "23P01" => Self::Duplicate,
            // A text that is too long for its column, or for the index on it.
            "22001" | "54000" => Self::BrokenRule,
            // NUL is the one character of a Rust text that Postgres never takes. The second code
            // is for JSON, and for a database that is not in UTF-8.
            "22021" | "22P05" => {
                Self::BadValue("A text has a character that cannot be stored, such as NUL")
            }
            "22003" => Self::NUMBER_OUT_OF_RANGE,
            "22007" | "22008" => Self::BadValue("A date or time is wrong or out of range"),
            "22025" => Self::BadValue(
                r"A search text ends with a character that cannot be its last, such as `\`",
            ),
            "2201B" => Self::BadValue("A search pattern is not a valid regular expression"),
            // A missing value, a missing row on the other side, or a failed check.
            _ if class(&["23"]) => Self::BrokenRule,
            // No connection, a conflict with another transaction, out of resources, a lock that
            // was not free in time, or a server that is stopping or starting.
            _ if class(&["08", "40", "53", "55P03", "57P"]) => Self::Unavailable,
            // Also 22P02, a text that is no number or no UUID: Postgres says the same about a
            // value that a migration forgot to add to an enum, and that has to reach the log.
            _ => Self::Mistake,
        }
    }

    /// The error for the caller, who learns the kind of problem and never a table, a column or
    /// a value.
    ///
    /// `rule` is the constraint or column that refused the change, for the log.
    pub(super) fn into_error(self, cause: &dyn std::error::Error, rule: Option<&str>) -> Error {
        let (code, message) = match self {
            Self::Missing => (ErrorCode::NotFound, "Not found"),
            Self::Duplicate => (ErrorCode::AlreadyExists, "It already exists"),
            Self::Outdated => (
                ErrorCode::ResourceConflict,
                "It has changed in the meantime",
            ),
            Self::BrokenRule => (
                ErrorCode::BusinessRuleViolation,
                "The request does not fit the existing data",
            ),
            Self::BadValue(message) => (ErrorCode::ValidationError, message),
            Self::Unavailable => return Error::from_service("database", cause, true),
            Self::Mistake => return Error::from_service("database", cause, false),
        };
        // The whole text of the cause can hold values of the row.
        tracing::debug!(meaning = ?self, rule, "the database refused a request");
        Error::new(code, message)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BAD_TEXT: Meaning =
        Meaning::BadValue("A text has a character that cannot be stored, such as NUL");

    #[test]
    fn a_code_tells_what_the_caller_did_from_what_went_wrong_here() {
        for (code, meaning) in [
            ("23505", Meaning::Duplicate),
            ("23P01", Meaning::Duplicate),
            ("23502", Meaning::BrokenRule),
            ("23503", Meaning::BrokenRule),
            ("23514", Meaning::BrokenRule),
            // How newer versions of Postgres refuse to delete a row that others point to.
            ("23001", Meaning::BrokenRule),
            ("22001", Meaning::BrokenRule),
            ("54000", Meaning::BrokenRule),
            ("22021", BAD_TEXT),
            ("22P05", BAD_TEXT),
            ("22003", Meaning::NUMBER_OUT_OF_RANGE),
            ("40001", Meaning::Unavailable),
            ("40P01", Meaning::Unavailable),
            ("53300", Meaning::Unavailable),
            ("55P03", Meaning::Unavailable),
            ("57P01", Meaning::Unavailable),
            // A query over its time limit would only be too slow again.
            ("57014", Meaning::Mistake),
            ("28P01", Meaning::Mistake),
            // A value that an enum of the table does not have, and a division by zero.
            ("22P02", Meaning::Mistake),
            ("22012", Meaning::Mistake),
            ("42P01", Meaning::Mistake),
            ("", Meaning::Mistake),
        ] {
            assert_eq!(Meaning::of_code(code), meaning, "{code}");
        }
    }

    /// "Choose another name" and "load the page again" are two things to tell a user.
    #[test]
    fn a_program_can_tell_a_duplicate_from_a_row_that_somebody_else_changed() {
        let cause = std::fmt::Error;
        let told = |meaning: Meaning| {
            let error = meaning.into_error(&cause, None);
            (error.status, error.code.clone())
        };
        assert_eq!(told(Meaning::Duplicate), (409, ErrorCode::AlreadyExists));
        assert_eq!(told(Meaning::Outdated), (409, ErrorCode::ResourceConflict));
    }
}
