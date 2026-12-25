//! Asks every service once, before the app relies on it.

use crate::runtime::{CheckResult, Health, HealthReport};
use crate::{Error, Result};

/// Ask each service once whether it answers. `refused` are those that could not be connected.
pub(crate) async fn ask(health: &Health, refused: Vec<(String, String)>) -> HealthReport {
    let mut report = health.run().await;
    let refused = refused.into_iter().map(|(name, error)| CheckResult {
        name,
        // A service that the app can do without is connected later.
        required: true,
        error: Some(error),
    });
    report.checks.extend(refused);
    report
}

/// An app does not start without a service that it needs.
pub(crate) fn stop_or_warn(report: &HealthReport) -> Result<()> {
    let mut needed = Vec::new();
    for check in &report.checks {
        let (service, Some(error)) = (&check.name, &check.error) else {
            continue;
        };
        match check.required {
            true => needed.push((service, error)),
            false => tracing::warn!(service, %error, "a service does not answer"),
        }
    }
    if needed.is_empty() {
        return Ok(());
    }
    let mut text = "The app needs these services, and cannot use them:\n".to_owned();
    for (service, error) in &needed {
        text.push_str(&format!("{service}: {error}\n"));
    }
    text.push_str(
        "Start them, or correct their sections in the settings. If the app can go on without one \
         of them, set `required: false` in its section.",
    );
    Err(Error::start(text))
}
