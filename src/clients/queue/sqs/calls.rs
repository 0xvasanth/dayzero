//! The calls to SQS, each about one queue by its name.

use std::time::{Duration, Instant};

use aws_sdk_sqs::types::{Message, MessageSystemAttributeName};

use crate::clients::providers::aws::longer_limits;
use crate::clients::queue::sqs::error::{queue_error, settle_error};
use crate::clients::queue::sqs::lease::latest_start;
use crate::clients::queue::sqs::queue::{MAX_BATCH, SqsQueue};
use crate::clients::queue::{LeasedJob, QueueError};
use crate::config::jobs::LONGEST_SQS_LEASE_SECS;

impl SqsQueue {
    pub(super) async fn url(&self, queue: &str) -> Result<String, QueueError> {
        if let Some(url) = self.urls().get(queue) {
            return Ok(url.clone());
        }
        let request = self.client().get_queue_url().queue_name(queue);
        let found = request.send().await;
        let found = found.map_err(|error| queue_error("find", queue, &error))?;
        let url = found.queue_url.unwrap_or_default();
        self.urls().insert(queue.to_owned(), url.clone());
        Ok(url)
    }

    pub(super) async fn send_text(&self, queue: &str, text: &str) -> Result<(), QueueError> {
        let url = self.url(queue).await?;
        let request = self
            .client()
            .send_message()
            .queue_url(url)
            .message_body(text);
        match request.send().await {
            Ok(_) => Ok(()),
            Err(error) => Err(queue_error("send", queue, &error)),
        }
    }

    pub(super) async fn delete(&self, queue: &str, leased: &LeasedJob) -> Result<(), QueueError> {
        let request = self
            .client()
            .delete_message()
            .queue_url(self.url(queue).await?)
            .receipt_handle(&leased.receipt);
        match request.send().await {
            Ok(_) => {
                self.leases.end(leased);
                Ok(())
            }
            Err(error) => Err(settle_error("finish", queue, leased, &error)),
        }
    }

    pub(super) async fn take(
        &self,
        queue: &str,
        max: usize,
        wait: Duration,
        lease: Duration,
    ) -> Result<Vec<LeasedJob>, QueueError> {
        let (wait, lease) = (whole_seconds(wait), whole_seconds(lease));
        if lease > LONGEST_SQS_LEASE_SECS {
            return Err(QueueError::InvalidConfig(format!(
                "`jobs.lease_secs` is {lease}, and SQS takes at most {LONGEST_SQS_LEASE_SECS}"
            )));
        }
        // SQS holds the request open while it waits.
        let limits = self.client().config().timeout_config();
        let limits = longer_limits(limits, Duration::from_secs(wait));
        let request = self
            .client()
            .receive_message()
            .queue_url(self.url(queue).await?)
            .max_number_of_messages(max.min(MAX_BATCH) as i32)
            .wait_time_seconds(wait as i32)
            .visibility_timeout(lease as i32)
            .message_system_attribute_names(MessageSystemAttributeName::ApproximateReceiveCount)
            .customize()
            .config_override(aws_sdk_sqs::Config::builder().timeout_config(limits));
        let asked = Instant::now();
        let answer = request.send().await;
        let answer = answer.map_err(|error| queue_error("receive", queue, &error))?;
        let began = latest_start(asked, Duration::from_secs(wait), Instant::now());
        let messages = answer.messages.unwrap_or_default();
        let jobs = messages.into_iter().map(|message| {
            let job = leased_job(message);
            self.leases.begin(&job.receipt, began, lease);
            job
        });
        Ok(jobs.collect())
    }
}

/// Round up to whole seconds. Rounding down would turn a short lease into none.
pub(super) fn whole_seconds(time: Duration) -> u64 {
    time.as_secs()
        .saturating_add(u64::from(time.subsec_nanos() > 0))
}

fn leased_job(message: Message) -> LeasedJob {
    let tries = message
        .attributes
        .as_ref()
        .and_then(|all| all.get(&MessageSystemAttributeName::ApproximateReceiveCount))
        .and_then(|count| count.parse().ok());
    LeasedJob {
        id: message.message_id.unwrap_or_default(),
        receipt: message.receipt_handle.unwrap_or_default(),
        text: message.body.unwrap_or_default(),
        tries: tries.unwrap_or(1),
    }
}
