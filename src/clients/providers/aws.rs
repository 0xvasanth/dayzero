//! Setup shared by the AWS clients: settings, time limits and error text.
// Which of these are used depends on the services that are switched on.
#![allow(dead_code)]

use std::{env, error::Error, sync::Once, time::Duration};

use aws_config::{BehaviorVersion, ConfigLoader};
use aws_credential_types::provider::error::CredentialsError;
use aws_smithy_runtime_api::client::{orchestrator::HttpResponse, result::SdkError};
use aws_smithy_types::error::metadata::ProvideErrorMetadata;
use aws_smithy_types::timeout::{TimeoutConfig, TimeoutConfigBuilder};

use crate::error::with_sources;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
/// Limit on one attempt at a request. By default the SDK waits forever for a server that
/// accepts a request and never answers.
const ATTEMPT_TIMEOUT: Duration = Duration::from_secs(10);
/// The variables that send other programs to a stand-in: the one for all of AWS, and those of the
/// services that have a client here.
const ENDPOINT_VARIABLES: [&str; 6] = [
    "AWS_ENDPOINT_URL",
    "AWS_ENDPOINT_URL_CLOUDFRONT",
    "AWS_ENDPOINT_URL_KMS",
    "AWS_ENDPOINT_URL_S3",
    "AWS_ENDPOINT_URL_SESV2",
    "AWS_ENDPOINT_URL_SQS",
];

/// Start loading the standard AWS settings and credential chain, with time limits.
pub(crate) fn loader() -> ConfigLoader {
    aws_config::defaults(BehaviorVersion::latest()).timeout_config(usual_limits().build())
}

/// Load everything an SDK client needs from `config`. The error names the setting to fix.
pub(crate) async fn load(
    config: &crate::config::AwsConfig,
) -> Result<aws_config::SdkConfig, String> {
    if config.region.trim().is_empty() {
        return Err("region is empty".into());
    }
    let mut loader = loader().region(aws_config::Region::new(config.region.clone()));
    match (config.access_key.is_empty(), config.secret_key.is_empty()) {
        (true, true) => {}
        (false, false) => {
            loader = loader.credentials_provider(aws_credential_types::Credentials::new(
                &config.access_key,
                &config.secret_key,
                None,
                None,
                "dayzero-config",
            ));
        }
        (false, true) => return Err("access_key is set but secret_key is empty".into()),
        (true, false) => return Err("secret_key is set but access_key is empty".into()),
    }
    if endpoint(config).is_none() {
        warn_of_ignored_endpoint();
    }
    Ok(loader.load().await)
}

/// Whoever sets such a variable means a stand-in, and would reach a real account without a word.
/// Every client comes by here, and one warning for all of them is enough.
fn warn_of_ignored_endpoint() {
    static WARNED: Once = Once::new();
    let is_set = |name: &&str| env::var_os(name).is_some_and(|value| !value.is_empty());
    let variables: Vec<_> = ENDPOINT_VARIABLES.into_iter().filter(is_set).collect();
    if !variables.is_empty() {
        WARNED.call_once(|| {
            tracing::warn!(
                ignored = variables.join(", "),
                "dayzero does not read this variable, so requests go to the real AWS: set \
                 `aws.endpoint` instead"
            );
        });
    }
}

/// The endpoint to set on a service's own settings, after [`load`]. Setting it even when
/// it is `None` stops `AWS_ENDPOINT_URL` from sending requests somewhere unexpected.
pub(crate) fn endpoint(config: &crate::config::AwsConfig) -> Option<String> {
    let endpoint = config.endpoint.trim_end_matches('/');
    (!endpoint.is_empty()).then(|| endpoint.to_string())
}

fn usual_limits() -> TimeoutConfigBuilder {
    TimeoutConfig::builder()
        .connect_timeout(CONNECT_TIMEOUT)
        .operation_attempt_timeout(ATTEMPT_TIMEOUT)
}

/// The usual limits beside its own, if a client that the app built has none on attempts.
pub(crate) fn missing_limits(current: Option<&TimeoutConfig>) -> Option<TimeoutConfig> {
    match current {
        Some(limits) if limits.operation_attempt_timeout().is_some() => None,
        _ => {
            let own = current.map(TimeoutConfig::to_builder).unwrap_or_default();
            let limits = own.take_unset_from(usual_limits());
            Some(limits.operation_attempt_timeout(ATTEMPT_TIMEOUT).build())
        }
    }
}

/// The limits of a client, for a request that may properly take `extra` time. Its own stay, for
/// the app may have built it for a slow service.
pub(crate) fn longer_limits(current: Option<&TimeoutConfig>, extra: Duration) -> TimeoutConfig {
    let limits = current.map_or_else(|| usual_limits().build(), Clone::clone);
    let attempt = limits.operation_attempt_timeout();
    let attempt = attempt.unwrap_or(ATTEMPT_TIMEOUT).saturating_add(extra);
    let limits = limits.into_builder();
    limits.operation_attempt_timeout(attempt).build()
}

/// Whether the service could not be reached or is overloaded, so that trying again later
/// may work.
pub(crate) fn is_unavailable<E: ProvideErrorMetadata>(error: &SdkError<E, HttpResponse>) -> bool {
    match error {
        SdkError::DispatchFailure(failure) => {
            let cause = failure.as_connector_error();
            !cause.is_some_and(|cause| lacks_credentials(cause))
        }
        SdkError::TimeoutError(_) => true,
        SdkError::ServiceError(service) => {
            let code = service.err().code().unwrap_or_default();
            let status = service.raw().status();
            status.is_server_error() || status.as_u16() == 429 || code.contains("Throttl")
        }
        _ => false,
    }
}

/// Whether there are no credentials, or wrong settings for them. That stays so until somebody
/// changes it, unlike an outage of the service that hands them out.
fn lacks_credentials(error: &(dyn Error + 'static)) -> bool {
    use CredentialsError::{CredentialsNotLoaded, InvalidConfiguration};
    let mut cause = Some(error);
    while let Some(current) = cause {
        if let Some(error) = current.downcast_ref() {
            return matches!(error, CredentialsNotLoaded(_) | InvalidConfiguration(_));
        }
        cause = current.source();
    }
    false
}

/// Describe an SDK error. Its own `Display` is only "service error", and its `Debug`
/// includes the raw response, so neither is usable in messages.
pub(crate) fn describe<E>(error: &SdkError<E, HttpResponse>) -> String
where
    E: ProvideErrorMetadata + Error + 'static,
{
    if let SdkError::ServiceError(context) = error {
        let status = context.raw().status().as_u16();
        return match (context.err().code(), context.err().message()) {
            (Some(code), Some(message)) => format!("{code}: {message} (HTTP {status})"),
            (Some(code), None) => format!("{code} (HTTP {status})"),
            (None, _) => format!("HTTP {status}"),
        };
    }
    with_sources(error)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECOND: Duration = Duration::from_secs(1);

    #[test]
    fn a_client_without_a_limit_on_attempts_gets_one_and_keeps_the_others() {
        let usual = missing_limits(None).unwrap();
        assert_eq!(usual.connect_timeout(), Some(CONNECT_TIMEOUT));
        assert_eq!(usual.operation_attempt_timeout(), Some(ATTEMPT_TIMEOUT));

        let own = TimeoutConfig::builder()
            .connect_timeout(9 * SECOND)
            .read_timeout(8 * SECOND)
            .build();
        let limits = missing_limits(Some(&own)).unwrap();
        assert_eq!(limits.connect_timeout(), Some(9 * SECOND));
        assert_eq!(limits.read_timeout(), Some(8 * SECOND));
        assert_eq!(limits.operation_attempt_timeout(), Some(ATTEMPT_TIMEOUT));

        // Turned off is no limit either.
        let limits = missing_limits(Some(&TimeoutConfig::disabled())).unwrap();
        assert_eq!(limits.operation_attempt_timeout(), Some(ATTEMPT_TIMEOUT));
        assert!(missing_limits(Some(&limits)).is_none());
    }

    #[test]
    fn more_time_for_an_attempt_changes_no_other_limit() {
        let own = TimeoutConfig::builder()
            .operation_attempt_timeout(120 * SECOND)
            .operation_timeout(900 * SECOND);
        let longer = longer_limits(Some(&own.clone().build()), 50 * SECOND);
        assert_eq!(longer, own.operation_attempt_timeout(170 * SECOND).build());

        // Some write "no limit" like this.
        let endless = TimeoutConfig::builder().operation_attempt_timeout(Duration::MAX);
        let endless = endless.build();
        assert_eq!(longer_limits(Some(&endless), SECOND), endless);
    }
}
