//! Google's tokens and the REST client against a local server.
#![cfg(feature = "gcp")]

#[path = "support/gcp/mod.rs"]
mod gcp;
#[path = "support/gcp/server.rs"]
mod google;
#[path = "support/http/mod.rs"]
mod server;

use std::time::Duration;

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use dayzero::config::{GcpConfig, HttpConfig};
use dayzero::gcp::{Gcp, GcpError, scopes};
use dayzero::http::HttpError;
use dayzero::runtime::Health;
use gcp::{EMAIL, client, config, key_json, signed_by_key};
use google::{is_token, token, with_key};
use serde_json::json;
use server::{Reply, Server};

#[tokio::test]
async fn a_key_is_exchanged_for_a_token_once() {
    let server = Server::start(|request, _| match request.path() {
        "/token" => token("t-key"),
        _ => Reply::json(json!({ "ok": true })),
    })
    .await;
    let google = with_key(&server)
        .await
        .with_scopes([scopes::SHEETS, scopes::DRIVE]);
    let url = format!("{}/v4/values", server.url);
    for client in [
        google.clone(),
        // The order of the scopes does not matter.
        google.with_scopes([scopes::DRIVE, scopes::SHEETS]),
    ] {
        let reply = client.get(&url).send().await.unwrap();
        assert_eq!(reply.status(), 200);
    }

    let requests = server.requests();
    assert_eq!(requests.len(), 3);
    assert_eq!(requests[1].header("authorization"), Some("Bearer t-key"));

    let form = requests[0].text();
    let assertion = form.split("assertion=").nth(1).unwrap();
    let parts: Vec<_> = assertion.split('.').collect();
    let decode = |part: &str| URL_SAFE_NO_PAD.decode(part).unwrap();
    let json = |part| serde_json::from_slice::<serde_json::Value>(&decode(part)).unwrap();
    assert_eq!(json(parts[0])["alg"], "RS256");
    assert_eq!(json(parts[0])["kid"], "key-1");
    let claims = json(parts[1]);
    assert_eq!(claims["iss"], EMAIL);
    assert_eq!(claims["aud"], format!("{}/token", server.url));
    assert_eq!(
        claims["scope"],
        format!("{} {}", scopes::DRIVE, scopes::SHEETS)
    );
    let signed = format!("{}.{}", parts[0], parts[1]);
    assert!(signed_by_key(signed.as_bytes(), &decode(parts[2])));
}

#[tokio::test]
async fn the_metadata_server_is_asked_for_the_right_scopes() {
    let server = Server::start(|request, _| {
        if is_token(request) {
            token("t-meta")
        } else {
            Reply::status(200)
        }
    })
    .await;
    let google = Gcp::connect(&config(&server.url)).await.unwrap();
    assert_eq!(google.access_token().await.unwrap(), "t-meta");
    let google = google.with_scopes(["scope-b", "scope-a"]);
    google.access_token().await.unwrap();

    let requests = server.requests();
    assert_eq!(requests.len(), 2, "each set of scopes has its own token");
    for request in &requests {
        assert_eq!(request.header("metadata-flavor"), Some("Google"));
        assert_eq!(
            request.path(),
            "/computeMetadata/v1/instance/service-accounts/default/token"
        );
    }
    assert!(requests[1].target.ends_with("?scopes=scope-a%2Cscope-b"));
}

#[tokio::test]
async fn many_callers_share_one_token_request() {
    let server = Server::start(|request, _| {
        if is_token(request) {
            token("t").delay(Duration::from_millis(100))
        } else {
            Reply::status(200)
        }
    })
    .await;
    let google = with_key(&server).await;
    let calls = (0..20).map(|_| google.get(&server.url).send());
    for reply in futures::future::join_all(calls).await {
        assert_eq!(reply.unwrap().status(), 200);
    }
    let tokens = server.requests().into_iter().filter(is_token).count();
    assert_eq!(tokens, 1);
}

#[tokio::test]
async fn refused_credentials_are_reported_and_not_remembered() {
    let server = Server::start(|request, before| match (is_token(request), before) {
        (true, 0) => Reply::json(
            json!({ "error": "invalid_grant", "error_description": "Invalid JWT Signature." }),
        )
        .with_status(400),
        (true, _) => token("t"),
        _ => Reply::status(200),
    })
    .await;
    let google = with_key(&server).await;
    let error = google.access_token().await.unwrap_err();
    assert!(
        error.to_string().contains("Invalid JWT Signature."),
        "{error}"
    );
    assert!(!error.is_temporary());
    assert_eq!(server.count(), 1, "a refusal is not retried");
    assert_eq!(dayzero::Error::from(error).status, 500);
    assert_eq!(google.access_token().await.unwrap(), "t");

    let down = Server::start(|_, _| Reply::status(503).body("<html>s3cret</html>")).await;
    let error = with_key(&down).await.access_token().await.unwrap_err();
    assert!(error.is_temporary());
    assert!(!error.to_string().contains("s3cret"), "{error}");
    assert_eq!(down.count(), 3);
    assert_eq!(dayzero::Error::from(error).status, 503);
}

#[tokio::test]
async fn a_refused_token_is_replaced_once() {
    // Only the second token works.
    let server = Server::start(|request, before| {
        if is_token(request) {
            token(if before == 0 { "old" } else { "new" })
        } else if request.header("authorization") == Some("Bearer new") {
            Reply::status(200)
        } else {
            Reply::status(401)
        }
    })
    .await;
    let google = with_key(&server).await;
    let reply = google.post(&server.url).body("data").send().await.unwrap();
    assert_eq!(reply.status(), 200);
    let bodies: Vec<_> = server
        .requests()
        .into_iter()
        .filter(|request| !is_token(request))
        .map(|request| request.text())
        .collect();
    assert_eq!(bodies, ["data", "data"]);

    // None works.
    let server = Server::start(|request, before| {
        if is_token(request) {
            token(format!("t{before}"))
        } else {
            Reply::status(401)
        }
    })
    .await;
    let google = with_key(&server).await;
    assert_eq!(google.get(&server.url).send().await.unwrap().status(), 401);
    assert_eq!(server.count(), 4, "two tokens, two tries");
}

/// While one caller gets a new token, the others whose token was refused wait for it, but no longer
/// than their own time limit.
#[tokio::test]
async fn a_refused_token_does_not_stretch_the_time_limit() {
    let server = Server::start(|request, before| {
        if is_token(request) {
            let slow = if before == 0 { 0 } else { 5 };
            token(format!("t{before}")).delay(Duration::from_secs(slow))
        } else if request.path() == "/late" {
            // By then the other caller is waiting for its new token.
            Reply::status(401).delay(Duration::from_millis(500))
        } else {
            Reply::status(401)
        }
    })
    .await;
    let google = with_key(&server).await;
    google.access_token().await.unwrap();

    let patient = tokio::spawn(google.get(&server.url).send());
    let started = std::time::Instant::now();
    let limit = Duration::from_secs(1);
    let late = google.get(format!("{}/late", server.url)).timeout(limit);
    let error = late.send().await.err().unwrap();
    assert!(matches!(error, HttpError::Timeout { .. }), "{error}");
    let took = started.elapsed();
    assert!(took < Duration::from_secs(3), "took {took:?}");
    patient.abort();
}

#[tokio::test]
async fn tokens_stay_with_google_and_trusted_urls() {
    let server = Server::start(|_, _| token("t")).await;
    let other = Server::start(|_, _| Reply::status(200)).await;
    let google = client(&server.url).await;
    let error = google.get(&other.url).send().await.err().unwrap();
    assert!(matches!(error, HttpError::InvalidRequest(_)), "{error}");
    assert_eq!(other.count(), 0);

    let config = GcpConfig {
        trusted_urls: vec![other.url.clone()],
        ..config(&server.url)
    };
    let google = Gcp::connect(&config).await.unwrap();
    google.get(&other.url).send().await.unwrap();
    assert_eq!(
        other.requests()[0].header("authorization"),
        Some("Bearer t")
    );

    // A redirect to elsewhere is not followed.
    let elsewhere = other.url.clone();
    let server =
        Server::start(move |_, _| Reply::status(302).header("location", elsewhere.clone())).await;
    let google = client(&server.url).await;
    assert_eq!(google.get(&server.url).send().await.unwrap().status(), 302);
    assert_eq!(other.count(), 1);
}

#[tokio::test]
async fn bad_settings_name_the_setting_and_hide_the_key() {
    let connect = |config: GcpConfig| async move {
        let error = Gcp::connect(&config).await.err().unwrap();
        assert!(matches!(error, GcpError::InvalidConfig(_)));
        format!("{error} {error:?} {config:?}")
    };
    let key = |json: &str| GcpConfig {
        credentials_json: json.into(),
        ..Default::default()
    };
    for (json, expected) in [
        ("s3cret", "credentials_json"),
        (
            r#"{"type": 5, "private_key": "s3cret"}"#,
            "credentials_json",
        ),
        (
            r#"{"type": "authorized_user", "refresh_token": "s3cret"}"#,
            "service_account",
        ),
        (
            r#"{"type": "service_account", "private_key": "s3cret"}"#,
            "client_email",
        ),
        (
            r#"{"type": "service_account", "client_email": "a@b", "private_key": "s3cret"}"#,
            "private_key",
        ),
    ] {
        let text = connect(key(json)).await;
        assert!(text.contains(expected), "{text}");
        assert!(!text.contains("s3cret"), "{text}");
    }
    let text = connect(GcpConfig {
        credentials_file: "/nowhere/key.json".into(),
        ..Default::default()
    })
    .await;
    assert!(text.contains("credentials_file"), "{text}");
    let text = connect(GcpConfig {
        kms_url: "https://user:s3cret@kms.example".into(),
        ..Default::default()
    })
    .await;
    assert!(
        text.contains("kms_url") && !text.contains("s3cret"),
        "{text}"
    );
    let text = connect(GcpConfig {
        http: HttpConfig {
            timeout_secs: 0,
            ..Default::default()
        },
        ..Default::default()
    })
    .await;
    assert!(text.contains("timeout_secs"), "{text}");
}

#[tokio::test]
async fn a_key_file_with_escaped_line_breaks_works() {
    let server = Server::start(|request, _| match request.path() {
        "/token" => token("t"),
        _ => Reply::status(200),
    })
    .await;
    let file = tempfile::NamedTempFile::new().unwrap();
    let json = key_json(&format!("{}/token", server.url)).replace("\\n", "\\\\n");
    std::fs::write(file.path(), json).unwrap();
    let google = Gcp::connect(&GcpConfig {
        credentials_file: file.path().to_str().unwrap().into(),
        project: String::new(),
        ..config(&server.url)
    })
    .await
    .unwrap();
    google.get(&server.url).send().await.unwrap();
    assert!(
        Health::new()
            .check(google.health())
            .run()
            .await
            .is_healthy()
    );
}
