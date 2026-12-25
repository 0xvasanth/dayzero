//! Telling an email that was not sent from one that may have been.

use std::{error::Error, io};

use aws_credential_types::provider::error::CredentialsError;
use aws_sdk_sesv2::{
    config::{
        interceptors::InterceptorContext,
        retry::{ClassifyRetry, RetryAction},
    },
    error::SdkError,
    operation::send_email::SendEmailError,
};

use crate::clients::email::EmailError;
use crate::clients::providers::aws::{describe, is_unavailable};

pub(super) fn is_throttled<E>(error: &SdkError<E>) -> bool {
    error
        .raw_response()
        .is_some_and(|response| response.status().as_u16() == 429)
}

pub(super) fn send_error(error: &SdkError<SendEmailError>) -> EmailError {
    let message = describe(error);
    let refused = match error {
        SdkError::ConstructionFailure(_) => true,
        SdkError::ServiceError(reply) => !reply.raw().status().is_server_error(),
        SdkError::DispatchFailure(failure) => failure
            .as_connector_error()
            .is_some_and(|cause| never_left(cause)),
        _ => false,
    };
    if refused {
        EmailError::NotSent {
            message,
            temporary: is_unavailable(error),
        }
    } else {
        EmailError::Unknown { message }
    }
}

/// Whether a request failed before any of it was sent: there were no credentials, or no
/// connection. Anything not recognised counts as sent.
fn never_left(error: &(dyn Error + 'static)) -> bool {
    let mut cause = Some(error);
    while let Some(current) = cause {
        if current.is::<CredentialsError>() || current.to_string() == "client error (Connect)" {
            return true;
        }
        if let Some(io) = current.downcast_ref::<io::Error>()
            && io.kind() == io::ErrorKind::ConnectionRefused
        {
            return true;
        }
        cause = current.source();
    }
    false
}

/// Stops the SDK from repeating a request that SES may have acted on.
#[derive(Debug)]
pub(super) struct OnlyIfNotSent;

impl ClassifyRetry for OnlyIfNotSent {
    fn classify_retry(&self, context: &InterceptorContext) -> RetryAction {
        let Some(Err(error)) = context.output_or_error() else {
            return RetryAction::NoActionIndicated;
        };
        let refused = match error.as_connector_error() {
            Some(cause) => never_left(cause),
            None => {
                error.is_operation_error()
                    && context
                        .response()
                        .is_some_and(|response| !response.status().is_server_error())
            }
        };
        if refused {
            // Leave the decision to the SDK's own rules.
            RetryAction::NoActionIndicated
        } else {
            RetryAction::RetryForbidden
        }
    }

    fn name(&self) -> &'static str {
        "only if not sent"
    }
}
