//! Watches the services around the app, and answers the two health addresses.

use std::sync::Arc;
use std::time::Duration;

use http::{HeaderValue, Method, StatusCode, header};
use serde_json::{Map, Value, json};
use tokio::sync::watch;
use tokio::time::{MissedTickBehavior, interval};

use crate::runtime::{CheckResult, Health, HealthReport, Shutdown};
use crate::server::middleware::{HEALTH, Layer, Next, READY};
use crate::server::routes::{IntoResponse, Json, MatchedRoute, Needs, Response};

/// The pause between two rounds of checks.
const PAUSE: Duration = Duration::from_secs(5);

/// The outcome of the last round. The addresses answer from it, so a probe is never slow, and
/// nobody can load the database by calling them.
#[derive(Clone)]
pub(super) struct Latest(watch::Receiver<Arc<HealthReport>>);

/// Keep checking until the app stops. `first` is the round of the start.
pub(super) fn watch(health: Health, first: HealthReport, shutdown: &Shutdown) -> Latest {
    let (sender, receiver) = watch::channel(Arc::new(first));
    shutdown.spawn("health", move |shutdown| async move {
        let mut pause = interval(PAUSE);
        pause.set_missed_tick_behavior(MissedTickBehavior::Delay);
        pause.reset();
        loop {
            tokio::select! {
                () = shutdown.triggered() => return,
                _ = pause.tick() => {}
            }
            let report = Arc::new(health.run().await);
            log_changes(&sender.borrow(), &report);
            sender.send_replace(report);
        }
    });
    Latest(receiver)
}

/// Say it once when a service stops answering, and once when it is back.
fn log_changes(before: &HealthReport, now: &HealthReport) {
    for (before, now) in before.checks.iter().zip(&now.checks) {
        match (&before.error, &now.error) {
            (None, Some(error)) => {
                tracing::warn!(service = now.name, %error, "a service does not answer");
            }
            (Some(_), None) => tracing::info!(service = now.name, "a service answers again"),
            _ => {}
        }
    }
}

/// Answers the two addresses before a layer of the app runs. A rate limit of the app must not
/// make a healthy copy look broken.
pub(super) fn layer(latest: Latest, shutdown: Shutdown) -> Layer {
    Layer::new("health", Needs::default(), move |next, _| {
        let (latest, shutdown) = (latest.clone(), shutdown.clone());
        Ok(Next::new(move |request| {
            let reads = matches!(*request.method(), Method::GET | Method::HEAD);
            let (path, response) = match request.uri().path() {
                HEALTH if reads => (HEALTH, services(&latest)),
                READY if reads => (READY, ready(&latest, &shutdown)),
                _ => return next.clone().run(request),
            };
            if let Some(route) = request.extensions().get::<MatchedRoute>() {
                route.set(path);
            }
            Box::pin(std::future::ready(response))
        }))
    })
}

/// Whether a check of this name failed. Two services can have one name, such as the pools of both
/// ORMs, and it stands for both.
pub(super) fn fails(checks: &[CheckResult], name: &str) -> bool {
    let mut same = checks.iter().filter(|check| check.name == name);
    same.any(|check| check.error.is_some())
}

fn services(Latest(latest): &Latest) -> Response {
    let report = Arc::clone(&latest.borrow());
    let state = |failed| Value::from(if failed { "failing" } else { "ok" });
    let names = report.checks.iter().map(|check| &check.name);
    let services: Map<_, _> = names
        .map(|name| (name.clone(), state(fails(&report.checks, name))))
        .collect();
    reply(
        StatusCode::OK,
        json!({ "status": "ok", "services": services }),
    )
}

fn ready(Latest(latest): &Latest, shutdown: &Shutdown) -> Response {
    let unavailable = StatusCode::SERVICE_UNAVAILABLE;
    if shutdown.is_triggered() {
        return reply(unavailable, json!({ "status": "shutting_down" }));
    }
    let report = Arc::clone(&latest.borrow());
    if report.is_healthy() {
        return reply(StatusCode::OK, json!({ "status": "ready" }));
    }
    // Not those that the app can do without: they are not the reason.
    let needed = report.checks.iter().filter(|check| check.required);
    let mut failed = Vec::new();
    for check in needed.filter(|check| check.error.is_some()) {
        if !failed.contains(&&check.name) {
            failed.push(&check.name);
        }
    }
    reply(
        unavailable,
        json!({ "status": "unavailable", "failed": failed }),
    )
}

/// Why a check failed is in the log, not in the answer.
fn reply(status: StatusCode, body: Value) -> Response {
    let mut response = (status, Json(body)).into_response();
    let no_store = HeaderValue::from_static("no-store");
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, no_store);
    response
}

#[cfg(test)]
mod tests {
    use http_body_util::BodyExt;

    use super::*;
    use crate::runtime::ShutdownTimings;

    /// What both addresses say after these checks: name, whether the app needs it, whether it
    /// answers.
    async fn answers(checks: &[(&str, bool, bool)]) -> [Value; 2] {
        let checks = checks.iter().map(|(name, required, is_there)| CheckResult {
            name: (*name).to_owned(),
            required: *required,
            error: (!is_there).then(|| "refused".to_owned()),
        });
        let checks = checks.collect();
        let latest = Latest(watch::channel(Arc::new(HealthReport { checks })).1);
        let shutdown = Shutdown::new(ShutdownTimings::default());
        let read = async |response: Response| {
            let body = response.into_body().collect().await.unwrap().to_bytes();
            serde_json::from_slice(&body).unwrap()
        };
        [
            read(services(&latest)).await,
            read(ready(&latest, &shutdown)).await,
        ]
    }

    /// For example the pools of both ORMs, which are called `database`.
    #[tokio::test]
    async fn one_name_for_two_services_is_fine_only_if_both_answer() {
        for (one, other) in [(true, false), (false, true), (false, false)] {
            let checks = [("database", true, one), ("database", true, other)];
            let [services, ready] = answers(&checks).await;
            assert_eq!(services["services"], json!({ "database": "failing" }));
            let once = json!({ "status": "unavailable", "failed": ["database"] });
            assert_eq!(ready, once);
        }
        let both = [("database", true, true), ("database", false, true)];
        let [services, ready] = answers(&both).await;
        assert_eq!(services["services"], json!({ "database": "ok" }));
        assert_eq!(ready["status"], "ready");

        // The app needs only the one that answers.
        let checks = [("database", true, true), ("database", false, false)];
        let [services, ready] = answers(&checks).await;
        assert_eq!(services["services"], json!({ "database": "failing" }));
        assert_eq!(ready["status"], "ready");
    }
}
