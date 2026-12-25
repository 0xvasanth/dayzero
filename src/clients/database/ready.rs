//! Waiting for a database that is still starting.

use std::time::Duration;

use tokio::time::{Instant, sleep, timeout_at};

use crate::clients::database::DatabaseError;
use crate::config::DatabaseConfig;
use crate::config::checks::LONGEST_SECS;
use crate::runtime::{add, backoff};

const FIRST_PAUSE: Duration = Duration::from_millis(100);
const LONGEST_PAUSE: Duration = Duration::from_secs(2);

/// Open the first connection to `server`, for up to `connect_timeout_secs`.
///
/// Only a failure that may pass is tried again. A wrong password is reported at once.
pub(super) async fn first_connection<T, Opened>(
    server: &str,
    config: &DatabaseConfig,
    connect: impl Fn() -> Opened,
) -> Result<T, DatabaseError>
where
    Opened: Future<Output = Result<T, DatabaseError>>,
{
    let limit = config.connect_timeout();
    let end = add(Instant::now(), limit);
    let mut last = DatabaseError::Connect {
        server: server.to_owned(),
        cause: format!("no answer within {limit:?}").into(),
        temporary: true,
    };
    for attempt in 0.. {
        match timeout_at(end, connect()).await {
            Ok(Err(error)) if error.is_temporary() => last = error,
            Ok(result) => return result,
            Err(_) => break,
        }
        if attempt == 0 {
            tracing::warn!(error = %last, ?limit, "waiting for the database");
        }
        let pause = backoff(attempt, FIRST_PAUSE, LONGEST_PAUSE);
        if Instant::now() + pause >= end {
            break;
        }
        sleep(pause).await;
    }
    Err(last)
}

/// A time limit from the settings, where 0 stands for none.
pub(super) fn limit(secs: u64) -> Option<Duration> {
    (secs > 0).then(|| Duration::from_secs(secs.min(LONGEST_SECS)))
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::future::pending;

    use super::*;

    const LIMIT: Duration = Duration::from_secs(30);

    fn config() -> DatabaseConfig {
        DatabaseConfig::new("postgres://db/app")
    }

    fn failure(cause: &str, temporary: bool) -> DatabaseError {
        DatabaseError::Connect {
            server: "db:5432".into(),
            cause: cause.into(),
            temporary,
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_database_that_comes_up_late_is_waited_for() {
        let (config, started) = (config(), Instant::now());
        let connection = first_connection("db:5432", &config, || async {
            if started.elapsed() < Duration::from_secs(20) {
                return Err(failure("refused", true));
            }
            Ok("connected")
        });
        assert_eq!(connection.await.unwrap(), "connected");
        assert!(started.elapsed() <= Duration::from_secs(22));
    }

    #[tokio::test(start_paused = true)]
    async fn a_wrong_password_is_not_tried_again() {
        let (config, attempts) = (config(), Cell::new(0));
        let result = first_connection::<(), _>("db:5432", &config, || async {
            attempts.set(attempts.get() + 1);
            Err(failure("wrong password", false))
        });
        assert!(
            result
                .await
                .unwrap_err()
                .to_string()
                .contains("wrong password")
        );
        assert_eq!(attempts.get(), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn after_the_limit_the_last_reason_is_reported() {
        let started = Instant::now();
        let refused = || async { Err::<(), _>(failure("refused", true)) };
        let error = first_connection("db:5432", &config(), refused)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("refused"), "{error}");
        assert!(started.elapsed() <= LIMIT);

        let started = Instant::now();
        let silent = pending::<Result<(), DatabaseError>>;
        let error = first_connection("db:5432", &config(), silent)
            .await
            .unwrap_err();
        assert!(
            error.to_string().contains("no answer within 30s"),
            "{error}"
        );
        assert_eq!(started.elapsed(), LIMIT);
    }

    /// A pool adds them to the clock, which cannot hold every number.
    #[test]
    fn every_limit_of_a_pool_fits_on_the_clock() {
        assert_eq!(limit(0), None);
        assert_eq!(limit(600), Some(Duration::from_secs(600)));
        let longest = limit(u64::MAX).unwrap();
        assert!(std::time::Instant::now().checked_add(longest).is_some());
    }

    #[tokio::test]
    async fn a_limit_too_long_for_the_clock_means_none() {
        let mut config = config();
        config.connect_timeout_secs = u64::MAX;
        let connection = first_connection("db:5432", &config, || async { Ok("connected") });
        assert_eq!(connection.await.unwrap(), "connected");
    }
}
