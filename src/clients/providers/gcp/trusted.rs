//! Which addresses may receive a token.

use std::sync::Arc;

use futures::future::{BoxFuture, FutureExt};
use reqwest::Url;

use crate::clients::http::{Authorize, HttpError};
use crate::clients::providers::gcp::GcpError;
use crate::clients::providers::gcp::token::Tokens;
use crate::config::GcpConfig;

/// Check the URLs, remove trailing slashes, and return those that may get a token.
pub(super) fn check_urls(config: &mut GcpConfig) -> Result<Vec<Url>, GcpError> {
    let mut trusted = Vec::new();
    for (name, url) in [
        ("storage_url", &mut config.storage_url),
        ("kms_url", &mut config.kms_url),
        ("compute_url", &mut config.compute_url),
        ("iam_url", &mut config.iam_url),
    ] {
        trusted.push(check_url(name, url)?);
    }
    for url in &mut config.trusted_urls {
        trusted.push(check_url("trusted_urls", url)?);
    }
    // The metadata server hands out tokens and is never sent one.
    check_url("metadata_url", &mut config.metadata_url)?;
    Ok(trusted)
}

fn check_url(name: &str, text: &mut String) -> Result<Url, GcpError> {
    let url = Url::parse(text).ok().filter(|url| {
        matches!(url.scheme(), "http" | "https")
            && url.host_str().is_some()
            && url.username().is_empty()
            && url.password().is_none()
            && url.query().is_none()
            && url.fragment().is_none()
    });
    *text = text.trim_end_matches('/').to_owned();
    url.ok_or_else(|| {
        GcpError::InvalidConfig(format!(
            "{name} must be a http:// or https:// URL without credentials or a query"
        ))
    })
}

/// Adds tokens to requests that go to Google.
pub(super) struct Bearer {
    pub(super) tokens: Arc<Tokens>,
    pub(super) scopes: Arc<[String]>,
    pub(super) trusted: Arc<[Url]>,
}

impl Authorize for Bearer {
    fn token<'a>(&'a self, url: &'a Url) -> BoxFuture<'a, Result<String, HttpError>> {
        async move {
            if !is_google(url) && !self.trusted.iter().any(|base| is_below(url, base)) {
                return Err(HttpError::InvalidRequest(
                    "google tokens are only sent to googleapis.com and to trusted_urls".into(),
                ));
            }
            self.tokens.get(&self.scopes).await
        }
        .boxed()
    }

    fn refused<'a>(&'a self, token: &'a str) -> BoxFuture<'a, ()> {
        self.tokens.forget(&self.scopes, token).boxed()
    }
}

fn is_google(url: &Url) -> bool {
    url.scheme() == "https"
        && url.port().is_none()
        && url
            .host_str()
            .is_some_and(|host| host == "googleapis.com" || host.ends_with(".googleapis.com"))
}

fn is_below(url: &Url, base: &Url) -> bool {
    let rest = url
        .path()
        .strip_prefix(base.path().trim_end_matches('/'))
        .unwrap_or("outside");
    url.origin() == base.origin() && (rest.is_empty() || rest.starts_with('/'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_only_go_to_google_and_trusted_urls() {
        let google = |url: &str| is_google(&Url::parse(url).unwrap());
        assert!(google("https://sheets.googleapis.com/v4"));
        assert!(google("https://WWW.googleapis.com:443/drive"));
        for url in [
            "http://storage.googleapis.com/",
            "https://storage.googleapis.com:8443/",
            "https://googleapis.com.evil.example/",
            "https://evilgoogleapis.com/",
            "https://storage.googleapis.com@evil.example/",
            "https://evil.example/storage.googleapis.com",
        ] {
            assert!(!google(url), "{url}");
        }

        let base = Url::parse("http://127.0.0.1:4443/gcs/").unwrap();
        let below = |url: &str| is_below(&Url::parse(url).unwrap(), &base);
        assert!(below("http://127.0.0.1:4443/gcs"));
        assert!(below("http://127.0.0.1:4443/gcs/b/o?x=1"));
        for url in [
            "http://127.0.0.1:4443/gcs-other",
            "http://127.0.0.1:4443/gcs/../x",
            "http://127.0.0.1:4444/gcs/",
            "https://127.0.0.1:4443/gcs/",
        ] {
            assert!(!below(url), "{url}");
        }
    }
}
