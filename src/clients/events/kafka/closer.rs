//! Closing a consumer, which leaves its group.

use std::{
    sync::{Arc, mpsc},
    time::Duration,
};

use super::{blocking::detached, consumer::Client};

/// How long dropping a consumer may block. Normally it takes milliseconds.
const DROP_LIMIT: Duration = Duration::from_secs(3);

/// Closes the client on another thread when dropped, because closing never ends while the
/// brokers are unreachable. Must hold the last reference.
pub(super) struct Closer(Option<Arc<Client>>);

impl Closer {
    pub(super) fn new(client: &Arc<Client>) -> Self {
        Self(Some(Arc::clone(client)))
    }

    /// Close now, waiting up to `limit`.
    pub(super) async fn close(mut self, limit: Duration) {
        let client = self.0.take();
        if let Err(reason) = detached(limit, move || drop(client)).await {
            tracing::warn!(reason, "kafka consumer did not leave its group in time");
        }
    }
}

impl Drop for Closer {
    fn drop(&mut self) {
        let Some(client) = self.0.take() else { return };
        let (closed, wait) = mpsc::channel();
        let close = move || {
            drop(client);
            let _ = closed.send(());
        };
        let started = std::thread::Builder::new()
            .name("kafka".into())
            .spawn(close);
        if started.is_err() || wait.recv_timeout(DROP_LIMIT).is_err() {
            tracing::warn!("kafka consumer did not leave its group in time");
        }
    }
}
