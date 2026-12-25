//! Errors whose cause is logged and kept from the caller.

use std::any::Any;
use std::error::Error as StdError;
use std::io;

use crate::Error;
use crate::config::redact::redact_text;
use crate::error::ErrorCode;
use crate::error::details::CANNOT_START;

const SOMETHING_WRONG: &str = "Something went wrong";
const UNAVAILABLE: &str = "The service is temporarily unavailable";

impl Error {
    /// Something failed inside the app. The caller learns nothing but that: status 500, and
    /// "Something went wrong".
    ///
    /// The cause is logged at `error` level, and kept in `debug_context` for tests and for code
    /// that handles the error. It can be an error or a text. An address in it loses its password.
    ///
    /// ```
    /// use dayzero::Error;
    ///
    /// fn port(text: &str) -> dayzero::Result<u16> {
    ///     text.parse().map_err(Error::internal)
    /// }
    ///
    /// let error = port("eighty").unwrap_err();
    /// assert_eq!((error.status, error.message.as_str()), (500, "Something went wrong"));
    /// assert_eq!(error.debug_context.as_deref(), Some("invalid digit found in string"));
    /// ```
    pub fn internal(cause: impl Into<Box<dyn StdError + Send + Sync>>) -> Self {
        let cause = with_sources(&*cause.into());
        tracing::error!(error = %cause, "something failed inside the app");
        let mut error =
            Self::new(ErrorCode::InternalServerError, SOMETHING_WRONG).with_debug_context(cause);
        error.is_logged = true;
        error
    }

    /// Turn a failure of a service behind the app into a response that is safe to send.
    ///
    /// The cause is logged at `error` level, without the password of an address in it. It is kept
    /// in `debug_context`, after the name of the service, and never put in the message. A
    /// `temporary` failure is a 503, which tells the caller to try again; any other is a 500. The
    /// errors of this crate's clients convert this way, so `?` works in a handler. Use it for your
    /// own clients too.
    ///
    /// ```
    /// use dayzero::Error;
    ///
    /// let cause = std::io::Error::other("connection to 10.0.0.7 refused");
    /// let error = Error::from_service("billing", &cause, true);
    /// assert_eq!(error.status, 503);
    /// assert!(!error.message.contains("10.0.0.7"));
    /// ```
    pub fn from_service(service: &str, cause: &dyn StdError, temporary: bool) -> Self {
        let cause = with_sources(cause);
        tracing::error!(service, temporary, error = %cause, "service call failed");
        let (code, message) = match temporary {
            true => (ErrorCode::ServiceUnavailable, UNAVAILABLE),
            false => (ErrorCode::InternalServerError, SOMETHING_WRONG),
        };
        let mut error = Self::new(code, message).with_debug_context(format!("{service}: {cause}"));
        error.is_logged = true;
        error
    }

    /// What went wrong, for the people who run the app: the message, and the cause that a caller
    /// never learns.
    pub(crate) fn reason(&self) -> String {
        let message = self.message.as_str();
        let Some(context) = &self.debug_context else {
            return message.to_owned();
        };
        let context = redact_text(context);
        match [SOMETHING_WRONG, UNAVAILABLE].contains(&message) {
            true => context,
            false => format!("{message}: {context}"),
        }
    }

    /// The same for whoever started the app, which cannot start or go on because `what` failed. An
    /// error made with [`Error::start`] is written for them already, so it stays as it is.
    pub(crate) fn into_start(self, what: &str) -> Self {
        match &self.code {
            ErrorCode::Custom(code) if code == CANNOT_START => self,
            _ => Self::start(format!("{what} failed: {}", self.reason())),
        }
    }

    /// Log what [`with_debug_context`](Error::with_debug_context) added, now that the error has
    /// reached the end of its way. Nothing is logged for a mistake of the caller, or twice.
    pub(crate) fn log_context(&mut self) {
        if self.is_logged || !self.is_server_error() {
            return;
        }
        if let Some(context) = &self.debug_context {
            let error = redact_text(context);
            tracing::error!(code = %self.code, error, "something failed inside the app");
            self.is_logged = true;
        }
    }
}

/// [`Error::log_context`] for the error of a job, which can be of any type.
pub(crate) fn log_context_of(error: &mut dyn Any) {
    if let Some(error) = error.downcast_mut::<Error>() {
        error.log_context();
    }
}

/// Reading or writing a file or a connection failed, which is never the caller's mistake.
///
/// Also a missing file is a 500. When the caller asked for that file, say so with
/// [`Error::not_found`].
///
/// An [`Error`] that was wrapped into the `io::Error` comes out as it was. So an upload over its
/// limit stays a 413 when it is read through `tokio::io::AsyncRead`.
impl From<io::Error> for Error {
    fn from(error: io::Error) -> Self {
        error.downcast().unwrap_or_else(Self::internal)
    }
}

/// The error's text followed by that of each cause, leaving out repeats, for the log. A driver may
/// put the address it connects to in its text, so the passwords of addresses are hidden.
pub(crate) fn with_sources(error: &dyn StdError) -> String {
    let mut text = error.to_string();
    let mut source = error.source();
    while let Some(cause) = source {
        let cause_text = cause.to_string();
        if !text.contains(&cause_text) {
            text.push_str(": ");
            text.push_str(&cause_text);
        }
        source = cause.source();
    }
    redact_text(&text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_internal_error_keeps_its_cause_out_of_the_answer() {
        let read = || -> crate::Result<()> {
            Err(io::Error::new(io::ErrorKind::NotFound, "/etc/hunter2"))?
        };
        for error in [
            read().unwrap_err(),
            Error::internal("row hunter2 is broken"),
        ] {
            assert_eq!(error.status, 500);
            assert!(error.debug_context.as_ref().unwrap().contains("hunter2"));
            let answer = serde_json::to_string(&error).unwrap();
            assert!(!answer.contains("hunter2"), "{answer}");
            assert!(!format!("{error} {error:?}").contains("hunter2"));
        }
    }

    #[test]
    fn an_error_that_went_through_a_reader_stays_what_it_was() {
        let too_large = Error::new(ErrorCode::PayloadTooLarge, "The file is too large");
        let error = Error::from(io::Error::other(too_large));
        assert_eq!(
            (error.status, error.code.as_ref()),
            (413, "PAYLOAD_TOO_LARGE")
        );
        assert_eq!(error.message, "The file is too large");
    }

    #[test]
    fn a_service_failure_keeps_its_cause_out_of_the_response() {
        let cause = std::io::Error::other("password=hunter2 at 10.0.0.7");
        for (temporary, status) in [(true, 503), (false, 500)] {
            let error = Error::from_service("billing", &cause, temporary);
            assert_eq!(error.status, status);
            let body = serde_json::to_string(&error).unwrap();
            assert!(
                !body.contains("hunter2") && !body.contains("billing"),
                "{body}"
            );
        }
    }

    #[test]
    fn the_logged_text_names_each_cause_once() {
        #[derive(Debug, thiserror::Error)]
        #[error("could not load the invoice")]
        struct Outer(#[source] std::io::Error);
        let text = with_sources(&Outer(std::io::Error::other("connection refused")));
        assert_eq!(text, "could not load the invoice: connection refused");
    }
}
