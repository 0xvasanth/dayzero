//! Points in time as text.

use jiff::Timestamp;

use crate::Error;
use crate::error::ErrorCode;

/// The start of the year 0.
const YEAR_0: i64 = -62_167_219_200;

/// Text that is not a usable point in time. The text itself is not repeated.
///
/// With `?` it becomes a 422 with the text of this error, for a time that the caller sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum TimeError {
    /// Not RFC 3339.
    #[error("expected an RFC 3339 time with an offset, such as 2026-12-24T10:00:00Z")]
    Rfc3339,
    /// Not Unix time in seconds.
    #[error("expected Unix time in whole seconds, between the years 0 and 9999")]
    Unix,
}

impl From<TimeError> for Error {
    fn from(error: TimeError) -> Self {
        Self::new(ErrorCode::ValidationError, error.to_string())
    }
}

/// Read a time such as `2026-12-24T10:00:00Z` or `2026-12-24T15:30:00.25+05:30`.
///
/// The offset is required, since a time without one is ambiguous. In a query string the
/// `+` must be sent as `%2B`.
pub fn parse_rfc3339(text: &str) -> Result<Timestamp, TimeError> {
    text.parse().map_err(|_| TimeError::Rfc3339)
}

/// Write a time in UTC, such as `2026-12-24T10:00:00Z`. Fractions of a second appear only
/// when there are any.
pub fn format_rfc3339(time: Timestamp) -> String {
    time.to_string()
}

/// Read Unix time in seconds, such as `1798106400`. To write it, use
/// [`Timestamp::as_second`].
///
/// Milliseconds sent by mistake are an error: they would be a year far beyond 9999.
pub fn parse_unix(text: &str) -> Result<Timestamp, TimeError> {
    text.parse()
        .ok()
        .filter(|seconds| *seconds >= YEAR_0)
        .and_then(|seconds| Timestamp::from_second(seconds).ok())
        .ok_or(TimeError::Unix)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rfc3339_times_are_converted_to_utc_and_keep_their_fraction() {
        for (text, expected) in [
            ("2026-12-24T10:00:00Z", "2026-12-24T10:00:00Z"),
            ("2026-01-01T01:00:00+05:30", "2025-12-31T19:30:00Z"),
            ("2026-12-24T10:00:00.250-08:00", "2026-12-24T18:00:00.25Z"),
            (
                "1969-12-31T23:59:59.000000001Z",
                "1969-12-31T23:59:59.000000001Z",
            ),
        ] {
            assert_eq!(format_rfc3339(parse_rfc3339(text).unwrap()), expected);
        }
    }

    #[test]
    fn ambiguous_or_impossible_times_are_refused() {
        for text in [
            "",
            "2026-12-24",
            "2026-12-24T10:00:00",
            "2026-02-30T10:00:00Z",
            "2026-12-24T10:00:00Z trailing",
        ] {
            assert_eq!(parse_rfc3339(text), Err(TimeError::Rfc3339), "{text}");
        }
    }

    #[test]
    fn a_wrong_time_is_the_callers_mistake_and_says_what_is_expected() {
        let read = |text| -> crate::Result<Timestamp> { Ok(parse_rfc3339(text)?) };
        let error = read("tomorrow").unwrap_err();
        assert_eq!(
            (error.status, error.code.as_ref()),
            (422, "VALIDATION_ERROR")
        );
        assert!(error.message.contains("such as 2026-12-24T10:00:00Z"));
        assert!(!error.message.contains("tomorrow"));
    }

    #[test]
    fn unix_time_is_whole_seconds_in_a_sane_range() {
        for (text, expected) in [
            ("0", "1970-01-01T00:00:00Z"),
            ("-1", "1969-12-31T23:59:59Z"),
            ("253402207200", "9999-12-30T22:00:00Z"),
        ] {
            assert_eq!(format_rfc3339(parse_unix(text).unwrap()), expected);
        }
        let milliseconds = "1798106400000";
        for text in [
            milliseconds,
            "253402300800",
            "1.5",
            "",
            "99999999999999999999",
        ] {
            assert_eq!(parse_unix(text), Err(TimeError::Unix), "{text}");
        }
    }
}
