//! Creating the database of one test, also for a test that stops waiting for it.

use std::thread::{JoinHandle, spawn};
use std::time::Duration;

use tokio::runtime::Builder;
use tokio::sync::oneshot;
use tokio::time::Instant;

use crate::clients::database::{DatabaseError, ScratchDatabase};
use crate::config::DatabaseConfig;
use crate::runtime::{add, retry};

/// How long one thread tries to connect. A test that stops waiting has to wait for its thread, and
/// a server that is away must not keep it.
const CONNECT_SECS: u64 = 5;
/// The first and the longest pause between two threads.
const PAUSES: (Duration, Duration) = (Duration::from_millis(100), Duration::from_secs(1));

/// Create a database on the server of `section`. A server that is not up yet gets about as long as
/// the settings say.
pub(super) async fn create(section: &DatabaseConfig) -> Result<ScratchDatabase, DatabaseError> {
    let limit = section.connect_timeout_secs;
    let end = add(Instant::now(), Duration::from_secs(limit));
    let section = DatabaseConfig {
        connect_timeout_secs: limit.min(CONNECT_SECS),
        ..section.clone()
    };
    let is_away = |error: &DatabaseError| {
        matches!(error, DatabaseError::Connect { .. }) && error.is_temporary()
    };
    let what = "creating a test database";
    retry(what, PAUSES, end, is_away, || create_apart(&section)).await
}

/// Create it in a thread of its own.
///
/// A test with a time limit around the start can stop waiting at any moment, and the server
/// creates the database all the same. The thread still hears of it, and deletes what nobody waits
/// for.
async fn create_apart(section: &DatabaseConfig) -> Result<ScratchDatabase, DatabaseError> {
    let section = section.clone();
    let (sender, created) = oneshot::channel();
    let _creating = Creating(Some(spawn(move || {
        let runtime = Builder::new_current_thread().enable_all().build();
        let created = match runtime {
            Ok(runtime) => runtime.block_on(ScratchDatabase::create(&section)),
            Err(error) => Err(DatabaseError::Statement(error.into())),
        };
        // If nobody waits, it comes back, and is deleted here.
        drop(sender.send(created));
    })));
    let gone = |_| Err(DatabaseError::Statement("creating it panicked".into()));
    created.await.unwrap_or_else(gone)
}

/// Waits for the thread when it is dropped. The program may end with the test, and would take the
/// thread with it.
struct Creating(Option<JoinHandle<()>>);

impl Drop for Creating {
    fn drop(&mut self) {
        if let Some(thread) = self.0.take() {
            thread.join().ok();
        }
    }
}
