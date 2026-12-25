//! Whether and when a call is repeated.

use std::time::Duration;

use reqwest::header::{HeaderMap, RETRY_AFTER};

use crate::clients::http::HttpError;
use crate::runtime::backoff;

const FIRST_RETRY_DELAY: Duration = Duration::from_millis(200);
const MAX_RETRY_DELAY: Duration = Duration::from_secs(5);
/// The longest `Retry-After` to wait for. A longer one ends the retries.
const MAX_RETRY_AFTER: Duration = Duration::from_secs(30);

/// How long to wait before trying again, or `None` if that would not help.
pub(super) fn retry_delay(
    outcome: &Result<reqwest::Response, HttpError>,
    retry: u32,
) -> Option<Duration> {
    let delay = backoff(retry, FIRST_RETRY_DELAY, MAX_RETRY_DELAY);
    match outcome {
        Err(HttpError::Connection { .. }) => Some(delay),
        Err(_) => None,
        Ok(response) if matches!(response.status().as_u16(), 429 | 502 | 503 | 504) => {
            match retry_after(response.headers()) {
                Some(asked) if asked > MAX_RETRY_AFTER => None,
                Some(asked) => Some(asked.max(delay)),
                None => Some(delay),
            }
        }
        Ok(_) => None,
    }
}

/// `Retry-After` is a number of seconds or a date.
fn retry_after(headers: &HeaderMap) -> Option<Duration> {
    let value = headers.get(RETRY_AFTER)?.to_str().ok()?.trim();
    if let Ok(seconds) = value.parse() {
        return Some(Duration::from_secs(seconds));
    }
    let date = jiff::fmt::rfc2822::parse(value).ok()?.timestamp();
    let wait = date.duration_since(jiff::Timestamp::now());
    Some(wait.try_into().unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use reqwest::header::HeaderValue;

    use super::*;

    fn parse(value: &str) -> Option<Duration> {
        let mut headers = HeaderMap::new();
        headers.insert(RETRY_AFTER, HeaderValue::from_str(value).unwrap());
        retry_after(&headers)
    }

    #[test]
    fn retry_after_is_seconds_or_a_date() {
        assert_eq!(parse("7"), Some(Duration::from_secs(7)));
        assert_eq!(parse("Wed, 21 Oct 2015 07:28:00 GMT"), Some(Duration::ZERO));
        let later = jiff::Timestamp::now() + Duration::from_secs(20);
        let wait = parse(&later.strftime("%a, %d %b %Y %H:%M:%S GMT").to_string()).unwrap();
        assert!((18..=20).contains(&wait.as_secs()), "{wait:?}");
        assert_eq!(parse("soon"), None);
        assert_eq!(parse("-1"), None);
    }
}
