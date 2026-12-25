//! What only `GcpCdn` does, against a local server.
#![cfg(feature = "gcp-cdn")]

#[path = "support/gcp/mod.rs"]
mod gcp;
#[path = "support/http/mod.rs"]
mod server;

use std::time::{Duration, Instant};

use dayzero::cdn::{CdnError, GcpCdn};
use dayzero::config::{CdnConfig, CdnKind, Config, GcpConfig};
use gcp::{client, key_json};
use serde_json::json;
use server::{Reply, Server};

#[tokio::test]
async fn cdn_invalidates_and_waits() {
    let server = Server::start(|request, before| {
        if request.method == "POST" {
            return if before == 0 {
                Reply::status(503)
            } else {
                Reply::json(json!({ "name": "op-1", "status": "PENDING" }))
            };
        }
        let status = if before < 3 { "RUNNING" } else { "DONE" };
        Reply::json(json!({ "name": "op-1", "status": status, "progress": 40 }))
    })
    .await;
    let cdn = GcpCdn::new(&client(&server.url).await, "web").unwrap();
    let started = cdn
        .invalidate("/static/*", Some("cdn.example.com"))
        .await
        .unwrap();
    assert!(!started.done);
    assert!(
        cdn.wait(&started.name, Duration::from_secs(20))
            .await
            .unwrap()
            .done
    );

    let requests = server.requests();
    assert_eq!(
        requests[0].path(),
        "/compute/v1/projects/p1/global/urlMaps/web/invalidateCache"
    );
    assert_eq!(
        requests[0].json(),
        json!({ "path": "/static/*", "host": "cdn.example.com" })
    );
    assert!(requests[0].target.contains("requestId="));
    assert_eq!(
        requests[0].target, requests[1].target,
        "a repeat has the same ID"
    );

    let before = server.count();
    for path in ["static", "", "/a*b", "/a*", "/a/*/b", "/a?b"] {
        let error = cdn.invalidate(path, None).await.unwrap_err();
        assert!(matches!(error, CdnError::InvalidInput(_)), "{path}");
    }
    assert!(cdn.status("..").await.is_err());
    assert_eq!(server.count(), before);
}

#[tokio::test]
async fn cdn_waiting_ends_at_the_limit_or_on_failure() {
    let running =
        Server::start(|_, _| Reply::json(json!({ "name": "o", "status": "RUNNING" }))).await;
    let cdn = GcpCdn::new(&client(&running.url).await, "web").unwrap();
    let start = Instant::now();
    let error = cdn.wait("o", Duration::from_millis(300)).await.unwrap_err();
    assert!(matches!(error, CdnError::TimedOut { .. }));
    assert!(error.is_temporary());
    assert!(start.elapsed() < Duration::from_secs(2));

    let failed = Server::start(|_, _| {
        Reply::json(json!({
            "name": "o", "status": "DONE",
            "error": { "errors": [{ "code": "QUOTA", "message": "too many" }] }
        }))
    })
    .await;
    let cdn = GcpCdn::new(&client(&failed.url).await, "web").unwrap();
    let state = cdn.status("o").await.unwrap();
    assert_eq!(state.error.as_deref(), Some("QUOTA: too many"));
    let error = cdn.wait("o", Duration::from_secs(5)).await.unwrap_err();
    assert!(error.to_string().contains("QUOTA: too many"));

    let gone = Server::start(|_, _| Reply::status(404)).await;
    let cdn = GcpCdn::new(&client(&gone.url).await, "web").unwrap();
    let error = cdn.wait("o", Duration::from_secs(5)).await.unwrap_err();
    assert!(!error.is_temporary());
    assert!(error.to_string().contains("404"), "{error}");
}

#[tokio::test]
async fn the_project_comes_from_the_settings_or_the_key() {
    let connect = |project: &str, json: String, url_map: &str| {
        let config = Config {
            gcp: GcpConfig {
                project: project.into(),
                credentials_json: json,
                ..GcpConfig::default()
            },
            ..Config::default()
        };
        let section = CdnConfig {
            url_map: url_map.into(),
            ..CdnConfig::new(CdnKind::GcpCdn)
        };
        async move { GcpCdn::connect(&section, &config).await }
    };
    let key = key_json("http://127.0.0.1:1/token");
    assert!(connect("", key.clone(), "web").await.is_ok());
    assert!(connect("p1", String::new(), "web").await.is_ok());
    let error = connect("", String::new(), "web").await.err().unwrap();
    assert!(error.to_string().contains("`gcp.project`"), "{error}");
    for bad in ["", ".."] {
        let error = connect("p1", key.clone(), bad).await.err().unwrap();
        assert!(error.to_string().contains("`cdn.url_map`"), "{error}");
    }
}
