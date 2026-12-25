//! Transactions inside each other, in every combination, and what has to be saved after each.
//!
//! The app in these tests goes on after every error, which is the worst that one can do.

use std::cell::Cell;
use std::future::{Future, pending, poll_fn};
use std::pin::pin;
use std::task::Poll;

use dayzero::{Error, Result};

/// The id of a row that exists before the first transaction starts.
pub const TAKEN: i64 = 0;
/// How many ids each combination has for itself, so that many can use one table at the same time.
pub const IDS: i64 = 100;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Step {
    /// Add a row. The first step that does gets the first id, and so on.
    Add,
    /// Add a row that exists already, and ignore the error.
    Fail,
    /// Take these steps in an inner transaction, and go on whatever it returns.
    Inner(&'static [Step], End),
}

/// How an inner transaction ends.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum End {
    Ok,
    Err,
    /// Its caller gives up after the last step, as a time limit does.
    GivenUp,
    /// Its caller gives up after it was polled so many times, so while it starts or adds a row, or
    /// at its end if it gets there sooner.
    GivenUpAfter(usize),
}

use End::{GivenUp, GivenUpAfter};
use Step::{Add, Fail, Inner};

const KINDS: &[Step] = &[
    Fail,
    Inner(&[Add], End::Ok),
    Inner(&[Add], End::Err),
    Inner(&[Add], GivenUp),
    Inner(&[Add], GivenUpAfter(1)),
    Inner(&[Add], GivenUpAfter(2)),
    Inner(&[Add, Fail, Add], End::Ok),
    Inner(
        &[Add, Inner(&[Add], End::Err), Add, Inner(&[Add], End::Ok)],
        End::Ok,
    ),
    Inner(
        &[Inner(&[Add], End::Err), Add, Fail, Inner(&[Add], End::Ok)],
        End::Ok,
    ),
    Inner(
        &[
            Add,
            Inner(&[Add], GivenUpAfter(2)),
            Add,
            Inner(&[Add], End::Ok),
        ],
        End::Ok,
    ),
    Inner(&[Add, Inner(&[Add], GivenUp), Add], End::Err),
];

/// Every combination of three kinds, with a row before and after each, and its first id.
pub fn combinations() -> Vec<(i64, Vec<Step>)> {
    let mut all = Vec::new();
    for first in KINDS {
        for second in KINDS {
            for third in KINDS {
                let id = TAKEN + 1 + all.len() as i64 * IDS;
                all.push((id, vec![Add, *first, Add, *second, Add, *third, Add]));
            }
        }
    }
    all
}

/// How many ids the steps use.
pub fn ids_of(steps: &[Step]) -> i64 {
    let ids = steps.iter().map(|step| match step {
        Add => 1,
        Fail => 0,
        Inner(steps, _) => ids_of(steps),
    });
    ids.sum()
}

/// The rows that have to be there after a transaction with these steps, or `None` if it has to
/// return an error and save nothing.
pub fn expected(steps: &[Step], mut id: i64) -> Option<Vec<i64>> {
    let mut rows = Vec::new();
    for step in steps {
        match step {
            Add => rows.push(id),
            Fail => return None,
            Inner(steps, End::Ok) => rows.extend(expected(steps, id).unwrap_or_default()),
            Inner(..) => {}
        }
        id += ids_of(&[*step]);
    }
    Some(rows)
}

/// Whether one of the steps, or a step in one, is given up while it may still be starting.
pub fn gives_up_early(steps: &[Step]) -> bool {
    steps.iter().any(|step| match step {
        Add | Fail => false,
        Inner(_, GivenUpAfter(_)) => true,
        Inner(steps, _) => gives_up_early(steps),
    })
}

/// The end of an inner transaction, which has taken its steps.
pub async fn finish(end: End, rows: Vec<i64>, at_the_end: &Cell<bool>) -> Result<Vec<i64>> {
    at_the_end.set(true);
    match end {
        End::Ok => Ok(rows),
        End::Err => Err(Error::not_found("note")),
        GivenUp | GivenUpAfter(_) => pending().await,
    }
}

/// Wait for the inner transaction, or give it up where `end` says. Returns the rows it saved.
pub async fn wait_for(
    end: End,
    at_the_end: &Cell<bool>,
    inner: impl Future<Output = Result<Vec<i64>>>,
) -> Vec<i64> {
    let is_over = |polls| match end {
        End::Ok | End::Err => false,
        GivenUp => at_the_end.get(),
        // On a busy machine, all answers can be there after fewer polls. Then no other follows.
        GivenUpAfter(most) => polls == most || at_the_end.get(),
    };
    let result = give_up_when(is_over, inner).await;
    result.and_then(Result::ok).unwrap_or_default()
}

/// Drop `work` as soon as `is_over` says so, which gets the number of polls so far. Returns
/// `None` then.
pub async fn give_up_when<T>(
    is_over: impl Fn(usize) -> bool,
    work: impl Future<Output = T>,
) -> Option<T> {
    let mut work = pin!(work);
    let mut polls = 0;
    poll_fn(|context| {
        let polled = work.as_mut().poll(context).map(Some);
        polls += 1;
        match polled {
            Poll::Pending if is_over(polls) => Poll::Ready(None),
            polled => polled,
        }
    })
    .await
}
