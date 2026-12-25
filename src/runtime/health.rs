//! Checks that tell whether the services an app uses answer.

use std::{fmt::Display, future::Future, sync::Arc, time::Duration};

use futures::future::{BoxFuture, FutureExt, join_all};

use crate::config::redact::redact_text;
use crate::runtime::panic;

const DEFAULT_TIMEOUT: Duration = Duration::from_secs(2);

type CheckFn = dyn Fn() -> BoxFuture<'static, Result<(), String>> + Send + Sync;

/// Asks one service whether it answers.
///
/// ```
/// use std::time::Duration;
/// use dayzero::runtime::{Health, HealthCheck};
///
/// # #[tokio::main(flavor = "current_thread")]
/// # async fn main() {
/// let billing = HealthCheck::new("billing", || async { Err::<(), _>("connection refused") })
///     .required(false)
///     .with_timeout(Duration::from_secs(1));
///
/// let report = Health::new().check(billing).run().await;
/// assert_eq!(report.checks[0].error.as_deref(), Some("connection refused"));
/// // The app can do its work without this service.
/// assert!(report.is_healthy());
/// # }
/// ```
#[derive(Clone)]
pub struct HealthCheck {
    name: String,
    required: bool,
    timeout: Duration,
    check: Arc<CheckFn>,
}

impl HealthCheck {
    /// Create a check. It fails when `check` returns an error or exceeds its timeout,
    /// which is 2 seconds unless changed. A panic also counts as a failure.
    ///
    /// The app needs the service, unless [`required`](Self::required) says otherwise.
    ///
    /// A URL in the error's text loses its password. Leave any other secret out of the text,
    /// since it is logged.
    ///
    /// The check must not block its thread: a blocked thread cannot be timed out.
    pub fn new<F, Fut, E>(name: impl Into<String>, check: F) -> Self
    where
        F: Fn() -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<(), E>> + Send + 'static,
        E: Display,
    {
        let check = Arc::new(check);
        Self {
            name: name.into(),
            required: true,
            timeout: DEFAULT_TIMEOUT,
            check: Arc::new(move || {
                let check = Arc::clone(&check);
                // `check` is called inside the future so that a panic in the closure
                // itself is caught too.
                async move { check().await.map_err(|error| error.to_string()) }.boxed()
            }),
        }
    }

    /// Whether the app needs the service. An app does not start without a service it needs, and
    /// is not ready while one does not answer. For the others, only a warning is logged.
    pub fn required(mut self, required: bool) -> Self {
        self.required = required;
        self
    }

    pub(crate) fn is(&self, name: &str) -> bool {
        self.name == name
    }

    pub(crate) fn named(mut self, name: String) -> Self {
        self.name = name;
        self
    }

    /// Change the timeout.
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    async fn run(&self) -> CheckResult {
        let outcome = tokio::time::timeout(self.timeout, panic::catch((self.check)())).await;
        let error = match outcome {
            Ok(Ok(Ok(()))) => None,
            Ok(Ok(Err(error))) => Some(error),
            Ok(Err(message)) => Some(format!("panicked: {message}")),
            Err(_) => Some(format!("timed out after {:?}", self.timeout)),
        };
        CheckResult {
            name: self.name.clone(),
            required: self.required,
            error: error.map(|text| redact_text(&text)),
        }
    }
}

/// The set of checks that decide whether a service is ready.
#[derive(Clone, Default)]
pub struct Health {
    checks: Vec<HealthCheck>,
}

impl Health {
    /// Create an empty set, which is always healthy.
    pub fn new() -> Self {
        Self::default()
    }

    /// Add a check.
    pub fn check(mut self, check: HealthCheck) -> Self {
        self.checks.push(check);
        self
    }

    /// Run every check concurrently.
    pub async fn run(&self) -> HealthReport {
        HealthReport {
            checks: join_all(self.checks.iter().map(HealthCheck::run)).await,
        }
    }
}

/// The outcome of one check.
#[derive(Debug, Clone)]
pub struct CheckResult {
    /// Name of the check.
    pub name: String,
    /// Whether the app needs the service.
    pub required: bool,
    /// Why it failed, or `None` if it passed. For logs, not for responses.
    pub error: Option<String>,
}

/// The outcome of every check, in the order they were added.
#[derive(Debug, Clone)]
pub struct HealthReport {
    /// Individual results.
    pub checks: Vec<CheckResult>,
}

impl HealthReport {
    /// Whether every service that the app needs answered.
    pub fn is_healthy(&self) -> bool {
        self.checks
            .iter()
            .all(|check| check.error.is_none() || !check.required)
    }
}

#[cfg(test)]
mod tests {
    use std::{
        future::{pending, ready},
        sync::atomic::{AtomicBool, Ordering},
    };

    use tokio::time::{Instant, sleep};

    use super::*;

    fn passing(name: &str, takes: Duration) -> HealthCheck {
        HealthCheck::new(name, move || async move {
            sleep(takes).await;
            Ok::<_, String>(())
        })
    }

    #[tokio::test]
    async fn no_checks_is_healthy() {
        assert!(Health::new().run().await.is_healthy());
    }

    #[tokio::test(start_paused = true)]
    async fn checks_run_concurrently_and_report_in_order() {
        let health = Health::new()
            .check(passing("slow", Duration::from_millis(1500)))
            .check(passing("fast", Duration::from_millis(100)))
            .check(passing("medium", Duration::from_secs(1)));
        let start = Instant::now();
        let report = health.run().await;
        assert_eq!(start.elapsed(), Duration::from_millis(1500));
        assert!(report.is_healthy());
        let names: Vec<_> = report
            .checks
            .iter()
            .map(|check| check.name.as_str())
            .collect();
        assert_eq!(names, ["slow", "fast", "medium"]);
    }

    #[tokio::test(start_paused = true)]
    async fn each_check_has_its_own_timeout() {
        let hanging = || HealthCheck::new("hanging", pending::<Result<(), String>>);
        let health = Health::new()
            .check(hanging())
            .check(hanging().with_timeout(Duration::from_millis(50)))
            .check(passing("within limit", Duration::from_millis(1900)));
        let start = Instant::now();
        let report = health.run().await;
        assert_eq!(start.elapsed(), Duration::from_secs(2), "default timeout");
        assert_eq!(
            report.checks[0].error.as_deref(),
            Some("timed out after 2s")
        );
        assert_eq!(
            report.checks[1].error.as_deref(),
            Some("timed out after 50ms")
        );
        assert_eq!(report.checks[2].error, None);
        assert!(!report.is_healthy());
    }

    #[tokio::test]
    async fn errors_and_panics_fail_only_their_own_check() {
        #[allow(unreachable_code)]
        let health = Health::new()
            .check(HealthCheck::new("error", || ready(Err("refused"))))
            .check(HealthCheck::new("panic in future", || async {
                panic!("code {}", 7);
                Ok::<_, String>(())
            }))
            .check(HealthCheck::new("panic in closure", || {
                panic!("early, at redis://:hunter2@cache");
                ready(Ok::<_, String>(()))
            }))
            .check(passing("ok", Duration::ZERO));
        let errors: Vec<_> = health
            .run()
            .await
            .checks
            .into_iter()
            .map(|check| check.error)
            .collect();
        assert_eq!(
            errors,
            [
                Some("refused".to_owned()),
                Some("panicked: code 7".to_owned()),
                Some("panicked: early, at redis://:***@cache".to_owned()),
                None
            ]
        );
    }

    #[tokio::test]
    async fn a_service_the_app_can_do_without_does_not_make_it_unhealthy() {
        let failing = |name| HealthCheck::new(name, || ready(Err::<(), _>("refused")));
        let health = Health::new().check(failing("email").required(false));
        let report = health.run().await;
        assert!(report.is_healthy());
        assert!(!report.checks[0].required);
        assert_eq!(report.checks[0].error.as_deref(), Some("refused"));

        let report = health.check(failing("database")).run().await;
        assert!(!report.is_healthy());
        assert!(report.checks[1].required);
    }

    #[tokio::test]
    async fn each_run_checks_again() {
        let up = Arc::new(AtomicBool::new(false));
        let seen = Arc::clone(&up);
        let health = Health::new().check(HealthCheck::new("db", move || {
            ready(if seen.load(Ordering::SeqCst) {
                Ok(())
            } else {
                Err("down")
            })
        }));
        assert!(!health.run().await.is_healthy());
        up.store(true, Ordering::SeqCst);
        assert!(health.run().await.is_healthy());
    }
}
