//! Waiting for the caches to finish.

use std::time::Duration;

use tokio::time::{Instant, sleep, timeout_at};

use crate::clients::cdn::CdnError;
use crate::runtime::backoff;

const FIRST_POLL_DELAY: Duration = Duration::from_secs(1);
const MAX_POLL_DELAY: Duration = Duration::from_secs(10);

/// Repeats a step until it is done or the time runs out.
pub(super) struct Waiter {
    limit: Duration,
    deadline: Option<Instant>,
    last_error: Option<String>,
}

impl Waiter {
    pub(super) fn new(limit: Duration) -> Self {
        Self {
            limit,
            // A limit too long to represent is no limit.
            deadline: Instant::now().checked_add(limit),
            last_error: None,
        }
    }

    /// Run `step` until it returns something. Temporary errors count as not done yet.
    pub(super) async fn until<T, F>(&mut self, mut step: impl FnMut() -> F) -> Result<T, CdnError>
    where
        F: Future<Output = Result<Option<T>, CdnError>>,
    {
        let mut retry = 0;
        loop {
            let attempt = async {
                let outcome = step().await;
                if !matches!(outcome, Ok(Some(_))) {
                    self.last_error = outcome.as_ref().err().map(ToString::to_string);
                }
                match outcome {
                    Ok(Some(done)) => return Ok(Some(done)),
                    Err(error) if !error.is_temporary() => return Err(error),
                    Ok(None) | Err(_) => {}
                }
                sleep(backoff(retry, FIRST_POLL_DELAY, MAX_POLL_DELAY)).await;
                Ok(None)
            };
            let outcome = match self.deadline {
                Some(deadline) => timeout_at(deadline, attempt).await,
                None => Ok(attempt.await),
            };
            match outcome {
                Ok(Ok(Some(done))) => return Ok(done),
                Ok(Ok(None)) => {}
                Ok(Err(error)) => return Err(error),
                Err(_) => {
                    let message = self.last_error.take();
                    return Err(CdnError::TimedOut {
                        limit: self.limit,
                        message: message.unwrap_or_else(|| "still in progress".into()),
                    });
                }
            }
            retry = retry.saturating_add(1);
        }
    }
}
