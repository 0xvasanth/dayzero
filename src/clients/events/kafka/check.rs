//! Asking whether a broker answers.

use std::time::Duration;

use rdkafka::{error::KafkaResult, metadata::Metadata};

use super::{
    KafkaContext, KafkaError,
    blocking::detached,
    error::{describe, is_temporary},
};
use crate::config::KafkaConfig;

/// Time limit of a health check's request.
pub(super) const HEALTH_TIMEOUT: Duration = Duration::from_secs(2);

/// The check of a new client. Whether a failure is an error or only a warning is up to the
/// `required` setting.
pub(super) async fn at_start(
    context: &KafkaContext,
    config: &KafkaConfig,
    fetch: impl FnOnce(Duration) -> KafkaResult<Metadata> + Send + 'static,
) -> Result<(), KafkaError> {
    let brokers = config.brokers.join(",");
    let limit = Duration::from_secs(config.connect_timeout_secs);
    match check(context, &brokers, limit, fetch).await {
        Ok(()) => tracing::info!(brokers, "kafka connected"),
        Err(error) if config.required => return Err(error),
        Err(error) => {
            tracing::warn!(%error, "kafka did not answer, starting without it and trying again");
        }
    }
    Ok(())
}

/// Fetch metadata to see that a broker answers. The error includes what the client reported
/// meanwhile, which says more than the outcome of the call. A refused login ends the wait
/// early.
pub(super) async fn check(
    context: &KafkaContext,
    brokers: &str,
    limit: Duration,
    fetch: impl FnOnce(Duration) -> KafkaResult<Metadata> + Send + 'static,
) -> Result<(), KafkaError> {
    let failed = |message, temporary| KafkaError::Connect {
        brokers: brokers.into(),
        message,
        temporary,
    };
    let mut problems = context.problems();
    let mut problem = None;
    // The call has the same limit, but may take slightly longer to notice.
    let fetched = detached(limit, move || fetch(limit));
    tokio::pin!(fetched);
    let (message, temporary) = loop {
        tokio::select! {
            fetched = &mut fetched => match fetched {
                Ok(Ok(_)) => return Ok(()),
                Ok(Err(error)) => break (describe(&error), is_temporary(&error)),
                Err(message) => break (message, true),
            },
            Ok(()) = problems.changed() => {
                problem.clone_from(&problems.borrow_and_update());
                if let Some(problem) = &problem && problem.is_refusal {
                    return Err(failed(problem.message.clone(), false));
                }
            }
        }
    };
    let message = match problem {
        Some(problem) => format!("{message} ({})", problem.message),
        None => message,
    };
    Err(failed(message, temporary))
}
