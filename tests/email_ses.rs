//! `Ses` against moto, and against a mock where the exact request matters.
#![cfg(feature = "ses")]

#[path = "support/aws/mod.rs"]
mod aws;
#[path = "support/clients/mod.rs"]
mod common;
#[path = "support/aws/limits.rs"]
mod limits;

use std::time::Duration;

use aws::{Mock, Reply, SECRET, settings};
use dayzero::Error;
use dayzero::config::{EmailConfig, EmailKind};
use dayzero::email::{Attachment, Email, EmailError, EmailMessage, Ses, SesOptions};
use limits::{Limits, of_the_app};
use serde_json::json;

const SENT: &str = r#"{"MessageId":"m-1"}"#;

fn message() -> EmailMessage {
    EmailMessage::new("ann@example.com", "Hi")
        .from("app@example.com")
        .text("Hello")
}

async fn connect(endpoint: &str) -> Ses {
    let section = EmailConfig::new(EmailKind::Ses);
    Ses::connect(&section, &settings(endpoint)).await.unwrap()
}

async fn accepting() -> (Mock, Ses) {
    let mock = Mock::start(|_, _| Reply::ok(SENT)).await;
    let ses = connect(&mock.endpoint).await;
    (mock, ses)
}

#[tokio::test]
async fn every_part_of_a_plain_email_is_sent() {
    let (mock, ses) = accepting().await;
    let message = EmailMessage::new("ann@example.com", "Grüße")
        .from("Acme, Inc. <app@example.com>")
        .to("bob@example.com")
        .cc("cc@example.com")
        .bcc("bcc@example.com")
        .reply_to("help@example.com")
        .bounces_to("Bounces <bounces@example.com>")
        .header("List-Unsubscribe", "<https://example.com/stop>")
        .text("Hallo Jörg")
        .html("<p>Hallo</p>")
        .attach(Attachment::new("a b.txt", "text/plain", b"hello".to_vec()))
        .attach(Attachment::new("logo.png", "image/png", vec![0, 255]).inline("logo"));
    let options = SesOptions::new()
        .configuration_set("tracked")
        .tag("kind", "welcome");
    assert_eq!(ses.send_with(message, options).await.unwrap(), "m-1");

    let requests = mock.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].method, "POST");
    assert_eq!(requests[0].path, "/v2/email/outbound-emails");
    let text = |data: &str| json!({ "Data": data, "Charset": "UTF-8" });
    assert_eq!(
        requests[0].json(),
        json!({
            "FromEmailAddress": "\"Acme, Inc.\" <app@example.com>",
            "Destination": {
                "ToAddresses": ["ann@example.com", "bob@example.com"],
                "CcAddresses": ["cc@example.com"],
                "BccAddresses": ["bcc@example.com"],
            },
            "ReplyToAddresses": ["help@example.com"],
            "FeedbackForwardingEmailAddress": "bounces@example.com",
            "ConfigurationSetName": "tracked",
            "EmailTags": [{ "Name": "kind", "Value": "welcome" }],
            "Content": { "Simple": {
                "Subject": text("Grüße"),
                "Body": { "Text": text("Hallo Jörg"), "Html": text("<p>Hallo</p>") },
                "Headers": [
                    { "Name": "List-Unsubscribe", "Value": "<https://example.com/stop>" },
                ],
                "Attachments": [
                    {
                        "RawContent": "aGVsbG8=",
                        "ContentDisposition": "ATTACHMENT",
                        "FileName": "a b.txt",
                        "ContentTransferEncoding": "BASE64",
                        "ContentType": "text/plain",
                    },
                    {
                        "RawContent": "AP8=",
                        "ContentDisposition": "INLINE",
                        "FileName": "logo.png",
                        "ContentId": "logo",
                        "ContentTransferEncoding": "BASE64",
                        "ContentType": "image/png",
                    },
                ],
            }},
        })
    );
}

#[tokio::test]
async fn a_templated_email_sends_its_data_as_json_text() {
    let (mock, ses) = accepting().await;
    let data = json!({ "name": "Ann \"A\" Lee" });
    let file = Attachment::new("a.txt", "text/plain", b"hello".to_vec());
    let message = EmailMessage::new("ann@example.com", "")
        .from("app@example.com")
        .header("X-Kind", "welcome")
        .attach(file);
    let options = SesOptions::new().template("welcome", data.clone());
    ses.send_with(message, options).await.unwrap();
    let template = &mock.requests()[0].json()["Content"]["Template"];
    assert_eq!(template["TemplateName"], "welcome");
    assert_eq!(template["Headers"][0]["Name"], "X-Kind");
    assert_eq!(template["Attachments"][0]["FileName"], "a.txt");
    let sent = template["TemplateData"].as_str().unwrap();
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(sent).unwrap(),
        data
    );
}

/// What every provider refuses is tested beside `EmailMessage`.
#[tokio::test]
async fn what_ses_would_refuse_is_refused_before_anything_is_sent() {
    let (mock, ses) = accepting().await;
    let bare = || EmailMessage::new("ann@example.com", "").from("app@example.com");
    let template = |data| SesOptions::new().template("welcome", data);
    let mut crowd = message();
    for number in 0..50 {
        crowd = crowd.bcc(format!("p{number}@example.com"));
    }
    let none = SesOptions::new;
    let cases = [
        ("subject", message().header("Subject", "x"), none()),
        ("from", message().from("a@example.com\r\nX: y"), none()),
        ("no text or html", bare(), none()),
        ("recipients", crowd, none()),
        (
            "come from the template",
            bare().text("x"),
            template(json!({})),
        ),
        ("come from the template", message(), template(json!({}))),
        (
            "template data",
            bare(),
            template(json!(["not", "an", "object"])),
        ),
        ("template name", bare(), none().template("a/b", json!({}))),
        (
            "configuration_set",
            message(),
            none().configuration_set("a b"),
        ),
        ("tag name", message(), none().tag("", "x")),
        ("tag value", message(), none().tag("x", "a\nb")),
    ];
    for (field, message, options) in cases {
        let error = ses.send_with(message, options).await.unwrap_err();
        assert!(matches!(error, EmailError::InvalidEmail(_)), "{error:?}");
        let text = error.to_string().to_lowercase();
        assert!(text.contains(field), "{text:?} does not name {field}");
        assert!(!text.contains("example"), "{text:?} repeats the input");
    }
    assert!(mock.requests().is_empty());

    let mut most = message();
    for number in 0..49 {
        most = most.bcc(format!("p{number}@example.com"));
    }
    Email::new(ses).send(most).await.unwrap();
}

#[tokio::test]
async fn the_sender_in_the_settings_is_used_by_both_ways_to_send() {
    let mock = Mock::start(|_, _| Reply::ok(SENT)).await;
    let mut config = settings(&mock.endpoint);
    let section = EmailConfig {
        from: "Acme <hello@example.com>".into(),
        ..EmailConfig::new(EmailKind::Ses)
    };
    let without = || EmailMessage::new("ann@example.com", "Hi").text("Hello");
    let email = Email::connect(&section, &config).await.unwrap();
    email.send(without()).await.unwrap();
    let ses = Ses::connect(&section, &config).await.unwrap();
    ses.send_with(without(), SesOptions::new()).await.unwrap();
    for request in mock.requests() {
        let from = &request.json()["FromEmailAddress"];
        assert_eq!(from, "\"Acme\" <hello@example.com>");
    }

    let wrong = EmailConfig {
        from: "Acme".into(),
        ..section.clone()
    };
    let error = Email::connect(&wrong, &config).await.err().unwrap();
    assert!(error.to_string().contains("`email.from`"), "{error}");
    config.aws.secret_key.clear();
    let error = Email::connect(&section, &config).await.err().unwrap();
    assert!(matches!(error, EmailError::InvalidConfig(_)), "{error:?}");
}

/// What a failure means for the caller: how many requests went out, and whether the email
/// may have been sent.
#[tokio::test]
async fn an_email_that_may_have_been_accepted_is_never_sent_again() {
    #[derive(Clone, Copy)]
    enum Failure {
        Status(u16, &'static str),
        Close,
    }
    let cases = [
        (Failure::Close, 1, None),
        (Failure::Status(500, "InternalFailure"), 1, None),
        (Failure::Status(503, "ServiceUnavailable"), 1, None),
        (
            Failure::Status(429, "TooManyRequestsException"),
            3,
            Some(true),
        ),
        (Failure::Status(400, "ThrottlingException"), 3, Some(true)),
        (Failure::Status(400, "MessageRejected"), 1, Some(false)),
    ];
    for (failure, requests, not_sent) in cases {
        let mock = Mock::start(move |_, _| match failure {
            Failure::Status(status, code) => Reply::json_error(status, code),
            Failure::Close => Reply::Close,
        })
        .await;
        let ses = connect(&mock.endpoint).await;
        let error = Email::new(ses).send(message()).await.unwrap_err();
        assert_eq!(mock.requests().len(), requests, "{error}");
        let found = match &error {
            EmailError::NotSent { temporary, .. } => Some(*temporary),
            EmailError::Unknown { .. } => None,
            other => panic!("{other:?}"),
        };
        assert_eq!(found, not_sent, "{error}");
        assert_eq!(error.is_temporary(), not_sent == Some(true), "{error}");
        assert!(!format!("{error:?}").contains(SECRET));
        let status = Error::from(error).status;
        assert_eq!(status, if not_sent == Some(true) { 503 } else { 500 });
    }
}

#[tokio::test]
async fn throttling_is_retried_until_it_passes() {
    let mock = Mock::start(|_, number| match number {
        0 => Reply::json_error(429, "TooManyRequestsException"),
        _ => Reply::ok(SENT),
    })
    .await;
    let ses = connect(&mock.endpoint).await;
    assert_eq!(Email::new(ses).send(message()).await.unwrap(), "m-1");
    assert_eq!(mock.requests().len(), 2);
}

#[tokio::test]
async fn a_refused_connection_means_not_sent() {
    let ses = connect("http://127.0.0.1:1").await;
    let error = Email::new(ses).send(message()).await.unwrap_err();
    assert!(error.is_temporary(), "{error:?}");
}

#[tokio::test]
async fn missing_credentials_mean_not_sent_and_no_retry() {
    use aws_credential_types::provider::{ProvideCredentials, error::CredentialsError, future};
    #[derive(Debug)]
    struct Nothing;
    impl ProvideCredentials for Nothing {
        fn provide_credentials<'a>(&'a self) -> future::ProvideCredentials<'a>
        where
            Self: 'a,
        {
            future::ProvideCredentials::ready(Err(CredentialsError::not_loaded("none here")))
        }
    }
    let (mock, ses) = accepting().await;
    let builder = ses.client().config().to_builder();
    let sdk = builder.credentials_provider(Nothing).build();
    let ses = Ses::from_client(aws_sdk_sesv2::Client::from_conf(sdk));
    let error = Email::new(ses).send(message()).await.unwrap_err();
    assert!(matches!(error, EmailError::NotSent { .. }), "{error:?}");
    assert!(!error.is_temporary(), "{error:?}");
    assert!(mock.requests().is_empty());
}

/// One attempt of 10 seconds. A second one could send the email twice.
#[tokio::test]
async fn a_silent_server_is_given_up_on_after_one_attempt() {
    let mock = Mock::start(|_, _| Reply::Silence).await;
    let email = Email::new(connect(&mock.endpoint).await);
    let send = async {
        let send = tokio::time::timeout(Duration::from_secs(14), email.send(message()));
        send.await.expect("it tried again or hung").unwrap_err()
    };
    let (error, ()) = tokio::join!(send, mock.skip_time_after_the_first_request());
    assert!(matches!(error, EmailError::Unknown { .. }), "{error:?}");
    assert_eq!(mock.requests().len(), 1);
}

/// A large email gets the time that its upload takes on top of what the app allows.
#[tokio::test]
async fn an_sdk_client_that_the_app_built_keeps_its_time_limits() {
    let (_mock, ses) = accepting().await;
    let limits = Limits::default();
    let sdk = ses.client().config().to_builder();
    let sdk = sdk.timeout_config(of_the_app()).interceptor(limits.clone());
    let ses = Ses::from_client(aws_sdk_sesv2::Client::from_conf(sdk.build()));
    let email = Email::new(ses);
    email.send(message()).await.unwrap();
    let file = Attachment::new(
        "a.bin",
        "application/octet-stream",
        vec![0; 3 * 1024 * 1024],
    );
    email.send(message().attach(file)).await.unwrap();
    // Base64 makes 4 MiB of it, at 64 KiB in a second.
    assert_eq!(limits.attempts(), [120, 120 + 64]);
}

#[tokio::test]
async fn a_reply_without_a_message_id_is_not_a_success() {
    let mock = Mock::start(|_, _| Reply::ok("{}")).await;
    let ses = connect(&mock.endpoint).await;
    let error = Email::new(ses).send(message()).await.unwrap_err();
    assert!(matches!(error, EmailError::Unknown { .. }), "{error:?}");
}

#[tokio::test]
async fn health_reports_a_paused_account_and_forgives_throttling() {
    let cases = [
        (200, r#"{"SendingEnabled":true}"#, None),
        (200, r#"{"SendingEnabled":false}"#, Some("paused")),
        (429, r#"{"__type":"TooManyRequestsException"}"#, None),
        (
            403,
            r#"{"__type":"AccessDeniedException"}"#,
            Some("AccessDenied"),
        ),
        (500, "{}", Some("500")),
    ];
    for (status, body, expected) in cases {
        let mock = Mock::start(move |_, _| Reply::Status(status, body.into())).await;
        let ses = connect(&mock.endpoint).await;
        let (name, error) = common::run_check(Email::new(ses).health()).await;
        assert_eq!(name, "email");
        match (expected, &error) {
            (None, None) => {}
            (Some(text), Some(error)) if error.contains(text) => {}
            _ => panic!("{body}: {error:?}"),
        }
        let requests = mock.requests();
        assert_eq!(requests.len(), 1, "a check must not retry");
        assert_eq!(
            (requests[0].method.as_str(), requests[0].path.as_str()),
            ("GET", "/v2/email/account")
        );
    }
}
