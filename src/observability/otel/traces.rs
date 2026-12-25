//! Sending the last spans before the program ends.

use std::{fmt, time::Duration};

use opentelemetry_sdk::trace::SdkTracerProvider;
use tokio::sync::oneshot;

use crate::runtime::Shutdown;

/// The traces of this process, from [`init`](crate::otel::init). Clones share them.
#[derive(Clone)]
#[must_use = "spans that are still waiting at exit are lost unless flushed"]
pub struct Traces {
    provider: Option<SdkTracerProvider>,
    timeout: Duration,
}

impl Traces {
    pub(super) fn new(provider: Option<SdkTracerProvider>, timeout: Duration) -> Self {
        Self { provider, timeout }
    }

    /// Send what is waiting when `shutdown` runs its cleanup hooks. Hooks run in reverse
    /// order, so call this before adding others, to include their spans.
    pub fn flush_on(&self, shutdown: &Shutdown) {
        let traces = self.clone();
        shutdown.on_cleanup("traces", move || async move { traces.finish().await });
    }

    /// Send what is waiting and stop. Takes at most `timeout_secs`; what has not been sent
    /// by then is lost, and logged.
    pub async fn finish(&self) {
        let Some(provider) = self.provider.clone() else {
            return;
        };
        let timeout = self.timeout;
        let (sender, done) = oneshot::channel();
        // It blocks. A plain thread, because the runtime waits for its own on exit.
        let thread = std::thread::Builder::new()
            .name("traces-flush".into())
            .spawn(move || drop(sender.send(provider.shutdown_with_timeout(timeout))));
        let error = match (thread, tokio::time::timeout(timeout, done).await) {
            (Err(error), _) => error.to_string(),
            (_, Ok(Ok(Err(error)))) => error.to_string(),
            (_, Err(_)) => format!("not done within {timeout:?}"),
            (_, Ok(_)) => return,
        };
        tracing::error!(%error, "could not send the last traces");
    }

    /// The OpenTelemetry provider, or `None` when no endpoint is set.
    pub fn provider(&self) -> Option<&SdkTracerProvider> {
        self.provider.as_ref()
    }
}

impl fmt::Debug for Traces {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Traces")
            .field("active", &self.provider.is_some())
            .finish()
    }
}
