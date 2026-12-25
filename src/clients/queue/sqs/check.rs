//! What is checked at start: that every queue is there, and that SQS leaves the tries to us.

use aws_sdk_sqs::{error::ProvideErrorMetadata, types::QueueAttributeName};
use futures::future::join_all;
use serde_json::Value;

use crate::clients::queue::QueueError;
use crate::clients::queue::sqs::error::queue_error;
use crate::clients::queue::sqs::queue::SqsQueue;

/// Find the two queues of every job, or name all that are missing.
pub(super) async fn check_queues(sqs: &SqsQueue, jobs: &[&str]) -> Result<(), QueueError> {
    let names = jobs
        .iter()
        .flat_map(|job| [sqs.waiting_name(job), sqs.failed_name(job)]);
    let answers = join_all(names.map(|name| async move { sqs.url(&name).await })).await;
    let mut missing = Vec::new();
    for answer in answers {
        match answer {
            Err(QueueError::Missing(names)) => missing.extend(names),
            answer => drop(answer?),
        }
    }
    if !missing.is_empty() {
        return Err(QueueError::Missing(missing));
    }
    for job in jobs {
        check_redrive_policy(sqs, &sqs.waiting_name(job)).await?;
    }
    Ok(())
}

/// With a redrive policy, SQS moves a job away by itself after so many tries. That must not
/// happen before dayzero gives the job up, because only dayzero logs and counts it.
async fn check_redrive_policy(sqs: &SqsQueue, queue: &str) -> Result<(), QueueError> {
    let answer = sqs
        .client()
        .get_queue_attributes()
        .queue_url(sqs.url(queue).await?)
        .attribute_names(QueueAttributeName::RedrivePolicy)
        .send()
        .await;
    let attributes = match answer {
        Ok(found) => found.attributes.unwrap_or_default(),
        Err(error)
            if error
                .code()
                .is_some_and(|code| code.contains("AccessDenied")) =>
        {
            tracing::warn!(
                queue,
                "not allowed to read the redrive policy, so it is not known whether SQS gives \
                 jobs up before dayzero does"
            );
            return Ok(());
        }
        Err(error) => return Err(queue_error("check", queue, &error)),
    };
    let policy = attributes.get(&QueueAttributeName::RedrivePolicy);
    match policy.and_then(|policy| max_receives(policy)) {
        Some(receives) if receives < u64::from(sqs.tries()) => {
            Err(QueueError::InvalidConfig(format!(
                "the redrive policy of the queue {queue} gives a job up after {receives} tries, \
                 before `jobs.tries` = {}: remove the policy, dayzero does not need it, or raise \
                 its maxReceiveCount",
                sqs.tries()
            )))
        }
        _ => Ok(()),
    }
}

/// SQS returns the count as a number or as text, depending on how it was set.
fn max_receives(policy: &str) -> Option<u64> {
    let policy: Value = serde_json::from_str(policy).ok()?;
    match policy.get("maxReceiveCount")? {
        Value::String(text) => text.parse().ok(),
        count => count.as_u64(),
    }
}
