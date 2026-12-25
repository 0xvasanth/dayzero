//! Watches the services around the app, and answers the two health addresses.

use std::sync::Arc;
use std::time::Duration;

use http::{HeaderValue, Method, StatusCode, header};
use serde_json::{Map, Value, json};
use tokio::sync::watch;
use tokio::time::{MissedTickBehavior, interval};

use crate::runtime::{Health, HealthReport, Shutdown};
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

fn services(Latest(latest): &Latest) -> Response {
    let report = Arc::clone(&latest.borrow());
    let state = |failed| Value::from(if failed { "failing" } else { "ok" });
    let checks = report.checks.iter();
    let services: Map<_, _> = checks
        .map(|check| (check.name.clone(), state(check.error.is_some())))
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
    let failed = needed.filter(|check| check.error.is_some());
    let failed: Vec<_> = failed.map(|check| &check.name).collect();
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
