//! What every content delivery provider has to do. A new one passes by joining this suite.
#![cfg(any(feature = "cloudfront", feature = "gcp-cdn"))]

#[path = "support/clients/mod.rs"]
mod common;

use dayzero::cdn::{Cdn, CdnError};
use dayzero::config::{CdnConfig, Config};

/// `section` names a site that is there, and `missing` one that is not.
async fn suite(section: &CdnConfig, missing: &CdnConfig, config: &Config) {
    let cdn = Cdn::connect(section, config).await.unwrap();
    cdn.forget(&["/index.html", "/docs/*", "/%C3%A9.png"])
        .await
        .unwrap();
    // The same file can change again.
    cdn.forget(&["/index.html"]).await.unwrap();

    // One unusable path among good ones refuses them all.
    for bad in ["", "a", "/a b", "/a*", "/a/*/b", "/a?b=1"] {
        let error = cdn.forget(&["/ok", bad]).await.unwrap_err();
        assert!(matches!(error, CdnError::InvalidInput(_)), "{bad}");
    }
    let nothing: [&str; 0] = [];
    let error = cdn.forget(&nothing).await.unwrap_err();
    assert!(matches!(error, CdnError::InvalidInput(_)), "{error}");

    let (name, error) = common::run_check(cdn.health()).await;
    assert_eq!((name.as_str(), error), ("cdn", None));

    let cdn = Cdn::connect(missing, config).await.unwrap();
    let error = common::run_check(cdn.health()).await.1.unwrap();
    assert!(error.contains("404"), "{error}");
    let error = cdn.forget(&["/a"]).await.unwrap_err();
    assert!(!error.is_temporary(), "{error}");
}

#[cfg(feature = "cloudfront")]
#[path = "support/aws/mod.rs"]
mod aws;
#[cfg(feature = "cloudfront")]
#[path = "support/aws/cdn.rs"]
mod aws_cdn;

#[cfg(feature = "cloudfront")]
#[tokio::test]
async fn cloudfront() {
    use dayzero::cdn::CloudFront;
    use dayzero::config::CdnKind;

    let endpoint = common::aws_endpoint();
    if !common::available("CloudFront", &endpoint).await {
        return;
    }
    let config = aws::settings(&endpoint);
    let section = |distribution: &str| CdnConfig {
        distribution: distribution.into(),
        ..CdnConfig::new(CdnKind::CloudFront)
    };
    let missing = section("EMISSING");
    let cdn = CloudFront::connect(&missing, &config).await.unwrap();
    let distribution = aws_cdn::distribution(&cdn).await;
    suite(&section(&distribution), &missing, &config).await;
}

#[cfg(feature = "gcp-cdn")]
#[path = "support/gcp/mod.rs"]
mod gcp;
#[cfg(feature = "gcp-cdn")]
#[path = "support/gcp/server.rs"]
mod google;
#[cfg(feature = "gcp-cdn")]
#[path = "support/http/mod.rs"]
mod server;

#[cfg(feature = "gcp-cdn")]
#[tokio::test]
async fn gcp_cdn() {
    use dayzero::config::CdnKind;
    use serde_json::json;
    use server::{Reply, Server};

    let server = Server::start(|request, _| {
        let site = "/compute/v1/projects/p1/global/urlMaps/web";
        match request.path().strip_prefix(site) {
            _ if google::is_token(request) => google::token("t"),
            Some("") => Reply::json(json!({ "name": "web" })),
            Some("/invalidateCache") => {
                Reply::json(json!({ "name": "operation-1", "status": "PENDING" }))
            }
            _ => Reply::status(404),
        }
    })
    .await;
    let config = Config {
        gcp: gcp::config(&server.url),
        ..Config::default()
    };
    let section = |url_map: &str| CdnConfig {
        url_map: url_map.into(),
        ..CdnConfig::new(CdnKind::GcpCdn)
    };
    suite(&section("web"), &section("missing"), &config).await;

    let requests = server.requests();
    let started = requests.iter().filter(|request| {
        request.method == "POST" && request.path().ends_with("/web/invalidateCache")
    });
    let paths: Vec<_> = started
        .map(|request| request.json()["path"].clone())
        .collect();
    let expected = ["/index.html", "/docs/*", "/%C3%A9.png", "/index.html"];
    assert_eq!(paths, expected, "Google takes one path at a time");
}
