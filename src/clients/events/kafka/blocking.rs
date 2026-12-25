//! Calls of the library that block their thread and may never return.

use std::time::Duration;

use tokio::{sync::oneshot, time::timeout};

/// Run a call on a thread of its own, and wait up to `limit` for its result. The program can
/// exit while the call is stuck, which Tokio's own blocking threads would prevent.
///
/// The error says why there is no result. The call may still be running then.
pub(super) async fn detached<T: Send + 'static>(
    limit: Duration,
    call: impl FnOnce() -> T + Send + 'static,
) -> Result<T, String> {
    let (sender, result) = oneshot::channel();
    std::thread::Builder::new()
        .name("kafka".into())
        .spawn(move || drop(sender.send(call())))
        .map_err(|error| format!("no thread for it: {error}"))?;
    match timeout(limit, result).await {
        Ok(Ok(result)) => Ok(result),
        Ok(Err(_)) => Err("its thread ended early".into()),
        Err(_) => Err(format!("no answer within {limit:?}")),
    }
}
