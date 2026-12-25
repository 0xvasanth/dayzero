//! How a job is stored.
//!
//! This is part of what 1.0 promises: every later release reads what this one wrote. A job is
//! one line of JSON, the same for every provider:
//!
//! ```json
//! {"version":1,"id":"019b4f0e-7d3c-7c1a-9f59-2f5d3c1e8a44","request_id":"req-7","content":42}
//! ```
//!
//! | Field | Meaning |
//! | --- | --- |
//! | `version` | Goes up only when an older program would misread the job |
//! | `id` | The same on every try, also after a failed job was sent back |
//! | `request_id` | The request that sent the job. Left out when there was none |
//! | `content` | What the app gave to `Queue::send` |
//!
//! A new field needs no new version, because readers skip what they do not know. The samples in
//! the tests below are never changed, only added to.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::context::RequestId;
use crate::error::describe_json;
use crate::types::time_ordered_id;

/// The version that this release writes, and the newest one that it reads.
const VERSION: u32 = 1;

/// A job as it waits in a queue.
#[derive(Serialize, Deserialize)]
pub(crate) struct StoredJob {
    version: u32,
    pub(crate) id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) request_id: Option<String>,
    pub(crate) content: Value,
}

/// Read on its own first, since a newer version may differ in everything else.
#[derive(Deserialize)]
struct Version {
    version: u32,
}

impl StoredJob {
    pub(super) fn new(content: Value, request: Option<RequestId>) -> Self {
        Self {
            version: VERSION,
            id: time_ordered_id(),
            request_id: request.map(|RequestId(id)| id),
            content,
        }
    }

    /// Read a job. The error never quotes what was stored.
    pub(crate) fn read(text: &str) -> Result<Self, String> {
        let unreadable = |error| describe_json(&error);
        let Version { version } = serde_json::from_str(text).map_err(unreadable)?;
        if version > VERSION {
            return Err(format!(
                "a newer release of dayzero stored it in version {version}, and this one reads \
                 up to {VERSION}"
            ));
        }
        serde_json::from_str(text).map_err(unreadable)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    /// What earlier releases stored. Never change one, only add to them.
    #[test]
    fn jobs_from_earlier_releases_can_still_be_read() {
        // 0.1
        let sample = r#"{"version":1,"id":"019b4f0e-7d3c-7c1a-9f59-2f5d3c1e8a44","request_id":"req-7","content":{"note":42,"sizes":["small","large"]}}"#;
        let job = StoredJob::read(sample).unwrap();
        assert_eq!(job.id, "019b4f0e-7d3c-7c1a-9f59-2f5d3c1e8a44");
        assert_eq!(job.request_id.as_deref(), Some("req-7"));
        assert_eq!(
            job.content,
            json!({ "note": 42, "sizes": ["small", "large"] })
        );

        // 0.1, sent outside of a request and without content.
        let sample = r#"{"version":1,"id":"019b4f0e-7d3c-7c1a-9f59-2f5d3c1e8a45","content":null}"#;
        let job = StoredJob::read(sample).unwrap();
        assert_eq!((job.request_id, job.content), (None, Value::Null));
    }

    #[test]
    fn this_release_writes_the_form_that_is_described_above() {
        let mut job = StoredJob::new(json!(42), Some(RequestId("req-7".into())));
        job.id = "a".into();
        assert_eq!(
            serde_json::to_string(&job).unwrap(),
            r#"{"version":1,"id":"a","request_id":"req-7","content":42}"#
        );
        job.request_id = None;
        assert_eq!(
            serde_json::to_string(&job).unwrap(),
            r#"{"version":1,"id":"a","content":42}"#
        );
    }

    #[test]
    fn a_field_that_a_later_release_adds_is_skipped() {
        let text = r#"{"version":1,"id":"a","content":1,"trace":{"id":"4bf9"}}"#;
        assert_eq!(StoredJob::read(text).unwrap().content, json!(1));
    }

    /// During a release, an old copy can receive what a new one sent. It must leave that job
    /// for a new copy instead of guessing.
    #[test]
    fn a_newer_version_is_refused_by_its_number() {
        let text = r#"{"version":2,"body":"hunter2"}"#;
        let error = StoredJob::read(text).err().unwrap();
        assert!(error.contains("version 2"), "{error}");
        assert!(!error.contains("hunter2"), "{error}");
    }

    #[test]
    fn what_cannot_be_read_is_not_quoted() {
        for text in [
            "",
            "hunter2",
            r#""hunter2""#,
            r#"{"id":"hunter2"}"#,
            r#"{"version":"hunter2"}"#,
            r#"{"version":1,"id":["hunter2"],"content":1}"#,
            r#"{"version":1,"id":"hunter2"}"#,
        ] {
            let error = StoredJob::read(text).err().unwrap();
            assert!(!error.contains("hunter2"), "{text}: {error}");
        }
    }
}
