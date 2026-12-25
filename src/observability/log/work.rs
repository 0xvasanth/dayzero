//! A span for each piece of background work.

use std::future::Future;
use std::time::Instant;

use tracing::Instrument;

/// Runs a unit of background work, such as a queue job, inside a span.
///
/// Every log line written while `work` runs carries `kind` (what the work is) and
/// `id` (which item it handles). `work started` and `work completed` are logged
/// around it, the second with `latency_ms`.
///
/// ```
/// # async fn embed(_: &str) {}
/// # async fn example(job_id: &str) {
/// dayzero::log::instrument_work("memory.embed", job_id, async {
///     tracing::info!("embedding"); // carries kind and id
///     embed(job_id).await
/// })
/// .await;
/// # }
/// ```
pub async fn instrument_work<F, T>(kind: &str, id: &str, work: F) -> T
where
    F: Future<Output = T>,
{
    // At error level, so a filter such as `warn` keeps the span and its fields
    // stay on the warnings and errors that still get through.
    let span = tracing::error_span!(
        "work",
        kind = %kind,
        id = %id,
        latency_ms = tracing::field::Empty,
    );

    async move {
        tracing::info!("work started");

        let start = Instant::now();
        let output = work.await;
        let latency_ms = start.elapsed().as_secs_f64() * 1000.0;

        tracing::Span::current().record("latency_ms", latency_ms);
        tracing::info!(latency_ms, "work completed");

        output
    }
    .instrument(span)
    .await
}
