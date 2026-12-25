//! What an error of Toasty means for the caller.

use std::error::Error as _;
use std::io;

use tokio_postgres::error::DbError;

use crate::Error;
use crate::clients::database::error::Cause;
use crate::clients::database::meaning::Meaning;

impl From<::toasty::Error> for Error {
    /// The status of each kind of error is listed in [`database`](crate::database).
    fn from(error: ::toasty::Error) -> Self {
        let rule = from_postgres(&error).and_then(|error| error.constraint().or(error.column()));
        Meaning::from(&error).into_error(&error, rule)
    }
}

impl From<&::toasty::Error> for Meaning {
    fn from(error: &::toasty::Error) -> Self {
        if let Some(error) = from_postgres(error) {
            return Self::of_code(error.code().code());
        }
        if from_driver(error).is_some_and(is_a_large_number) {
            return Self::NUMBER_OUT_OF_RANGE;
        }
        if error.is_record_not_found() {
            Self::Missing
        } else if error.is_condition_failed() {
            Self::Outdated
        } else if error.is_validation() {
            Self::BrokenRule
        } else if error.is_connection_lost()
            || error.is_connection_pool()
            || error.is_serialization_failure()
            || error.is_transaction_timeout()
        {
            Self::Unavailable
        } else {
            Self::Mistake
        }
    }
}

/// What went wrong, for the log. Postgres adds details that quote stored values, and Toasty prints
/// them, so only the first line of what Postgres said is taken.
pub(super) fn without_values(error: ::toasty::Error) -> Cause {
    match from_postgres(&error) {
        Some(said) => format!("{} ({})", said.message(), said.code().code()).into(),
        None => error.into(),
    }
}

/// What Postgres itself said, if the error came from there.
pub(super) fn from_postgres(error: &::toasty::Error) -> Option<&DbError> {
    from_driver(error)?.as_db_error()
}

fn from_driver(error: &::toasty::Error) -> Option<&tokio_postgres::Error> {
    let mut cause = error.source();
    while let Some(error) = cause {
        if let Some(error) = error.downcast_ref() {
            return Some(error);
        }
        cause = error.source();
    }
    None
}

/// Whether a `u64` was above `i64::MAX`, the largest number that Postgres stores.
///
/// Toasty finds that out before it sends the query, and takes it for a lost connection like
/// everything that Postgres did not say itself. The driver tells it apart only by its text.
fn is_a_large_number(error: &tokio_postgres::Error) -> bool {
    error.to_string().starts_with("error serializing parameter")
        && error.source().is_some_and(|cause| cause.is::<io::Error>())
}
