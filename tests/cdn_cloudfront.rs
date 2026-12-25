//! `CloudFront` against moto, and against a mock where moto cannot act out the case.
#![cfg(feature = "cloudfront")]

#[path = "support/aws/mod.rs"]
mod aws;
#[path = "support/aws/cdn.rs"]
mod aws_cdn;
#[path = "support/clients/mod.rs"]
mod common;

use std::time::{Duration, Instant};

use aws::{Mock, Reply, Request, settings};
use aws_credential_types::provider::{ProvideCredentials, error::CredentialsError, future};
use dayzero::cdn::{Cdn, CdnError, CloudFront};
use dayzero::config::{CdnConfig, CdnKind};

const MINUTE: Duration = Duration::from_secs(60);

async fn connect(endpoint: &str, distribution: &str) -> Result<CloudFront, CdnError> {
    let section = CdnConfig {
        distribution: distribution.into(),
        ..CdnConfig::new(CdnKind::CloudFront)
    };
    CloudFront::connect(&section, &settings(endpoint)).await
}

async fn client(mock: &Mock) -> CloudFront {
    connect(&mock.endpoint, "E1").await.unwrap()
}

/// CloudFront's description of an invalidation.
fn reply(id: &str, status: &str) -> Reply {
    Reply::ok(format!(
        "<Invalidation><Id>{id}</Id><Status>{status}</Status>\
         <CreateTime>2026-01-01T00:00:00Z</CreateTime><InvalidationBatch><Paths>\
         <Quantity>0</Quantity></Paths><CallerReference>r</CallerReference>\
         </InvalidationBatch></Invalidation>"
    ))
}

fn failure(status: u16, code: &str) -> Reply {
    Reply::Status(
        status,
        format!(
            "<ErrorResponse><Error><Code>{code}</Code><Message>no</Message></Error></ErrorResponse>"
        ),
    )
}

fn values<'a>(body: &'a str, tag: &str) -> Vec<&'a str> {
    let (open, close) = (format!("<{tag}>"), format!("</{tag}>"));
    body.split(open.as_str())
        .skip(1)
        .map(|rest| rest.split(close.as_str()).next().unwrap())
        .collect()
}

fn reference(request: &Request) -> &str {
    values(&request.body, "CallerReference")[0]
}

#[tokio::test]
async fn an_invalidation_can_be_started_found_and_waited_for() {
    let endpoint = common::aws_endpoint();
    if !common::available("CloudFront", &endpoint).await {
        return;
    }
    let cdn = connect(&endpoint, "NEW").await.unwrap();
    let cdn = cdn
        .with_distribution(&aws_cdn::distribution(&cdn).await)
        .unwrap();
    let started = cdn
        .invalidate("release-1", &["/index.html", "/docs/*"])
        .await
        .unwrap();
    assert_eq!(started.len(), 1);
    let found = cdn.invalidation(&started[0].id).await.unwrap();
    assert_eq!(found.id, started[0].id);
    cdn.wait(&started[0].id, MINUTE).await.unwrap();
    cdn.invalidate_and_wait("release-2", &["/*"], MINUTE)
        .await
        .unwrap();
}

/// CloudFront does nothing for a reference that it has seen, so a new change needs a new one.
#[tokio::test]
async fn forgetting_the_same_path_again_starts_another_invalidation() {
    let mock = Mock::start(|_, _| reply("I1", "InProgress")).await;
    let cdn = Cdn::new(client(&mock).await);
    cdn.forget(&["/a", "/b/*"]).await.unwrap();
    cdn.forget(&["/a", "/b/*"]).await.unwrap();
    let requests = mock.requests();
    assert_eq!(values(&requests[0].body, "Path"), ["/a", "/b/*"]);
    assert_eq!(values(&requests[1].body, "Path"), ["/a", "/b/*"]);
    assert_ne!(reference(&requests[0]), reference(&requests[1]));
}

#[tokio::test]
async fn repeating_a_call_sends_the_same_requests() {
    let mock = Mock::start(|_, _| reply("I1", "InProgress")).await;
    let cdn = client(&mock).await;
    cdn.invalidate("release-42", &["/b", "/a?x=1&y=%20", "/b"])
        .await
        .unwrap();
    cdn.invalidate("release-42", &["/a?x=1&y=%20", "/b"])
        .await
        .unwrap();
    let requests = mock.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].body, requests[1].body);
    assert_eq!(requests[0].method, "POST");
    assert_eq!(requests[0].path, "/2020-05-31/distribution/E1/invalidation");
    assert_eq!(reference(&requests[0]), "release-42-1");
    assert_eq!(values(&requests[0].body, "Quantity"), ["2"]);
    assert_eq!(
        values(&requests[0].body, "Path"),
        ["/a?x=1&amp;y=%20", "/b"]
    );
}

#[tokio::test]
async fn paths_are_split_at_the_limits_and_none_is_lost() {
    let mock = Mock::start(|_, number| reply(&format!("I{number}"), "InProgress")).await;
    let cdn = client(&mock).await;
    let files: Vec<_> = (0..3001).map(|n| format!("/f{n:04}")).collect();
    let wildcards: Vec<_> = (0..31).map(|n| format!("/w{n:02}/*")).collect();
    for (paths, sizes) in [
        (files[..3000].to_vec(), vec![3000]),
        (files, vec![3000, 1]),
        (wildcards[..15].to_vec(), vec![15]),
        (wildcards, vec![15, 15, 1]),
    ] {
        let before = mock.requests().len();
        let started = cdn.invalidate("r", &paths).await.unwrap();
        assert_eq!(started.len(), sizes.len());
        let requests = &mock.requests()[before..];
        let mut sent = Vec::new();
        for (index, (request, size)) in requests.iter().zip(&sizes).enumerate() {
            let batch = values(&request.body, "Path");
            assert_eq!(batch.len(), *size);
            assert_eq!(reference(request), format!("r-{}", index + 1));
            sent.extend(batch.into_iter().map(String::from));
        }
        assert_eq!(sent, paths);
    }
}

#[tokio::test]
async fn unusable_input_is_refused_before_anything_is_sent() {
    let mock = Mock::start(|_, _| reply("I1", "InProgress")).await;
    let cdn = client(&mock).await;
    let long = format!("/{}", "a".repeat(4000));
    for path in ["", "a", "*", "/a b", "/é", "/a\n", "/a/*/b", "/a**", &long] {
        // One bad path among good ones refuses them all.
        let error = cdn.invalidate("r", &["/ok", path]).await;
        let error = error.unwrap_err();
        assert!(
            matches!(error, CdnError::InvalidInput(_)),
            "{path:?}: {error:?}"
        );
    }
    let none: [&str; 0] = [];
    assert!(cdn.invalidate("r", &none).await.is_err());
    assert!(cdn.invalidate(" ", &["/a"]).await.is_err());
    // These would change the URL of the request.
    for id in ["", "E1/../E2", "E1?x"] {
        assert!(cdn.invalidation(id).await.is_err(), "{id}");
        let error = connect(&mock.endpoint, id).await.err().unwrap();
        assert!(error.to_string().contains("`cdn.distribution`"), "{error}");
        assert!(cdn.with_distribution(id).is_err(), "{id}");
    }
    assert!(mock.requests().is_empty());
}

/// The second batch is refused until the first finishes, and one status request fails.
#[tokio::test]
async fn waiting_gets_through_the_limit_and_temporary_failures() {
    let mock = Mock::start(|request, number| match (request.method.as_str(), number) {
        ("POST", 1) => failure(400, "TooManyInvalidationsInProgress"),
        ("POST", _) => reply(&reference(request).replace('-', ""), "InProgress"),
        ("GET", 3) => failure(400, "Throttling"),
        ("GET", _) => reply("x", "Completed"),
        other => panic!("{other:?}"),
    })
    .await;
    let cdn = client(&mock).await;
    let paths: Vec<_> = (0..16).map(|n| format!("/w{n:02}/*")).collect();
    cdn.invalidate_and_wait("r", &paths, MINUTE).await.unwrap();
    let seen: Vec<_> = mock
        .requests()
        .iter()
        .map(|request| match request.method.as_str() {
            "POST" => reference(request).to_string(),
            _ => request.path.rsplit('/').next().unwrap().to_string(),
        })
        .collect();
    assert_eq!(seen, ["r-1", "r-2", "r-2", "r1", "r1", "r2"]);
}

#[tokio::test]
async fn without_waiting_the_limit_is_a_temporary_error() {
    let mock = Mock::start(|_, _| failure(400, "TooManyInvalidationsInProgress")).await;
    let error = client(&mock)
        .await
        .invalidate("r", &["/a"])
        .await
        .unwrap_err();
    assert!(matches!(error, CdnError::TooManyInProgress { .. }));
    assert!(error.is_temporary());
    assert_eq!(dayzero::Error::from(error).status, 503);
}

/// Credentials that cannot be had, for the reason that the function gives.
#[derive(Debug)]
struct Unavailable(fn() -> CredentialsError);

impl ProvideCredentials for Unavailable {
    fn provide_credentials<'a>(&'a self) -> future::ProvideCredentials<'a>
    where
        Self: 'a,
    {
        future::ProvideCredentials::ready(Err(self.0()))
    }
}

/// Without credentials nothing can ever be sent. A service that hands them out can come back.
#[tokio::test]
async fn waiting_ends_at_once_if_there_are_no_credentials() {
    let mock = Mock::start(|_, _| reply("I1", "Completed")).await;
    let cdn = client(&mock).await;
    let without = |reason| {
        let builder = cdn.client().config().to_builder();
        let sdk = builder.credentials_provider(Unavailable(reason)).build();
        CloudFront::from_client(aws_sdk_cloudfront::Client::from_conf(sdk), "E1").unwrap()
    };
    let permanent: [fn() -> CredentialsError; 2] = [
        || CredentialsError::not_loaded("none here"),
        || CredentialsError::invalid_configuration("no such profile"),
    ];
    for reason in permanent {
        let cdn = without(reason);
        let wait = cdn.invalidate_and_wait("r", &["/a"], MINUTE);
        let ended = tokio::time::timeout(MINUTE / 2, wait).await;
        let error = ended.expect("it kept trying").unwrap_err();
        assert!(matches!(error, CdnError::Failed { .. }), "{error:?}");
        assert!(!error.is_temporary(), "{error:?}");
        assert!(error.to_string().contains("credential"), "{error}");
    }
    let outage = without(|| CredentialsError::provider_error("503"));
    let error = outage.invalidate("r", &["/a"]).await.unwrap_err();
    assert!(error.is_temporary(), "{error:?}");
    assert!(mock.requests().is_empty());
}

#[tokio::test]
async fn waiting_stops_at_the_deadline_and_at_permanent_errors() {
    let limit = Duration::from_secs(2);
    // Less than the 10 seconds that the SDK gives a silent server, and enough for a busy machine.
    let soon = Duration::from_secs(8);
    let mock = Mock::start(|_, _| reply("I1", "InProgress")).await;
    // Before the clock starts: it reads the certificates of the machine, which can take seconds.
    let cdn = client(&mock).await;
    let started = Instant::now();
    let error = cdn.wait("I1", limit).await.unwrap_err();
    assert!(matches!(error, CdnError::TimedOut { .. }), "{error}");
    assert!(error.to_string().contains("in progress"), "{error}");
    assert!(started.elapsed() >= limit && started.elapsed() < soon);
    assert!(mock.requests().len() >= 2, "it never looked again");

    // A server that never answers must not outlast the deadline either.
    let mock = Mock::start(|_, _| Reply::Silence).await;
    let cdn = client(&mock).await;
    let started = Instant::now();
    let result = cdn.invalidate_and_wait("r", &["/a"], limit).await;
    assert!(matches!(result, Err(CdnError::TimedOut { .. })));
    assert!(started.elapsed() < soon);

    let mock = Mock::start(|_, _| failure(404, "NoSuchInvalidation")).await;
    let error = client(&mock).await.wait("I1", MINUTE).await;
    let error = error.unwrap_err();
    assert!(error.to_string().contains("NoSuchInvalidation"), "{error}");
    assert_eq!(mock.requests().len(), 1);
}
