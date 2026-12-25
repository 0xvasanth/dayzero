//! A job on its way into the function that runs it.

use std::fmt;

use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::clients::queue::stored::StoredJob;
use crate::clients::queue::{LeasedJob, QueueError};
use crate::error::describe_json;

/// A job as it reaches the function that runs it.
#[derive(Clone)]
#[non_exhaustive]
pub struct JobMessage {
    /// The same on every try, also after a failed job was sent back. Use it to recognise a job
    /// that has already run, for example as an idempotency key.
    pub id: String,
    /// The ID of the request that sent the job, if one did.
    pub request_id: Option<String>,
    /// Which try this is, starting at 1.
    pub tries: u32,
    /// The content, as JSON.
    pub content: Value,
}

impl JobMessage {
    /// Read what a provider handed out. The error never quotes it.
    pub(super) fn read(leased: &LeasedJob) -> Result<Self, String> {
        let stored = StoredJob::read(&leased.text)?;
        Ok(Self {
            id: stored.id,
            request_id: stored.request_id,
            tries: leased.tries,
            content: stored.content,
        })
    }

    /// The content in the type that belongs to the name of the job. The error says what does not
    /// fit, but does not quote it.
    pub fn content<T: DeserializeOwned>(&self) -> Result<T, QueueError> {
        T::deserialize(&self.content).map_err(|error| QueueError::Content(describe_json(&error)))
    }
}

impl fmt::Debug for JobMessage {
    /// Leaves out the content, which may be private.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("JobMessage")
            .field("id", &self.id)
            .field("request_id", &self.request_id)
            .field("tries", &self.tries)
            .finish_non_exhaustive()
    }
}
