//! What every email provider has to do. A new one passes by joining this suite.

#[path = "support/clients/mod.rs"]
mod common;

use dayzero::email::{Attachment, Email, EmailError, EmailMessage};

/// `sender` may send with this provider, and `stranger` may not. The health check is not part
/// of it, because moto does not know the request that SES needs for it.
async fn suite(email: Email, sender: &str, stranger: &str) {
    let message = |from: &str| {
        EmailMessage::new("Jörg <joerg@example.com>", "Grüße")
            .from(from)
            .cc("cc@example.com")
            .bcc("bcc@example.com")
            .reply_to("help@example.com")
            .bounces_to(sender)
            .header("List-Unsubscribe", "<https://example.com/stop>")
            .text("Hallo")
            .html("<p>Hallo</p>")
            .attach(Attachment::new("a.txt", "text/plain", b"hello".to_vec()))
    };
    let first = email.send(message(sender)).await.unwrap();
    let second = email.send(message(sender)).await.unwrap();
    assert!(!first.is_empty());
    assert_ne!(first, second, "an ID stands for one email");

    let refused = email.send(message(stranger)).await.unwrap_err();
    let temporary = refused.is_temporary();
    assert!(matches!(refused, EmailError::NotSent { .. }), "{refused:?}");
    assert!(!temporary, "{refused}");

    let injected = EmailMessage::new("ann@example.com", "Hi\r\nBcc: eve@example.com")
        .from(sender)
        .text("x");
    let error = email.send(injected).await.unwrap_err();
    assert!(matches!(error, EmailError::InvalidEmail(_)), "{error:?}");
}

#[cfg(feature = "ses")]
#[path = "support/aws/mod.rs"]
mod aws;

#[cfg(feature = "ses")]
#[tokio::test]
async fn ses() {
    use dayzero::config::{EmailConfig, EmailKind};
    use dayzero::email::Ses;

    let endpoint = common::aws_endpoint();
    if !common::available("SES", &endpoint).await {
        return;
    }
    let section = EmailConfig::new(EmailKind::Ses);
    let config = aws::settings(&endpoint);
    let ses = Ses::connect(&section, &config).await.unwrap();
    let sender = format!("{}@example.com", common::unique("sender"));
    let create = ses.client().create_email_identity().email_identity(&sender);
    create.send().await.unwrap();
    let stranger = format!("{}@example.com", common::unique("stranger"));

    let email = Email::connect(&section, &config).await.unwrap();
    suite(email, &sender, &stranger).await;
    let delete = ses.client().delete_email_identity().email_identity(&sender);
    delete.send().await.unwrap();
}

/// A provider that an app wrote, which speaks the language of mail servers: an envelope, and
/// a text with headers. It shows that the trait has all that SMTP needs.
mod own {
    use std::sync::{Arc, Mutex};

    use base64::{Engine, engine::general_purpose::STANDARD};
    use dayzero::email::{Email, EmailError, EmailMessage, EmailProvider, OutgoingEmail};

    #[derive(Clone, Default)]
    struct Outbox(Arc<Mutex<Vec<String>>>);

    #[async_trait::async_trait]
    impl EmailProvider for Outbox {
        async fn send(&self, email: OutgoingEmail) -> Result<String, EmailError> {
            if email.from.address().starts_with("stranger") {
                return Err(EmailError::NotSent {
                    message: "550 unknown sender".into(),
                    temporary: false,
                });
            }
            let mut sent = self.0.lock().unwrap();
            sent.push(transcript(&email));
            Ok(format!("queued-{}", sent.len()))
        }

        async fn ping(&self) -> Result<(), EmailError> {
            Ok(())
        }
    }

    fn transcript(email: &OutgoingEmail) -> String {
        let bounces_to = email.bounces_to.as_ref().unwrap_or(&email.from);
        let mut lines = vec![format!("MAIL FROM:<{}>", bounces_to.address())];
        for to in email.recipients() {
            lines.push(format!("RCPT TO:<{}>", to.address()));
        }
        lines.push(format!("From: {}", email.from.to_header()));
        for to in &email.to {
            lines.push(format!("To: {}", to.to_header()));
        }
        for cc in &email.cc {
            lines.push(format!("Cc: {}", cc.to_header()));
        }
        let subject = STANDARD.encode(&email.subject);
        lines.push(format!("Subject: =?UTF-8?B?{subject}?="));
        for (name, value) in &email.headers {
            lines.push(format!("{name}: {value}"));
        }
        lines.extend(email.text.clone());
        lines.extend(email.html.clone());
        for file in &email.attachments {
            let (name, kind) = (file.file_name(), file.content_type());
            let bytes = STANDARD.encode(file.bytes());
            lines.push(format!("{name} {kind} {bytes}"));
        }
        lines.join("\n")
    }

    #[tokio::test]
    async fn an_apps_own_provider() {
        let outbox = Outbox::default();
        let email = Email::new(outbox.clone());
        let (name, error) = super::common::run_check(email.health()).await;
        assert_eq!((name.as_str(), error), ("email", None));
        super::suite(email, "app@example.com", "stranger@example.com").await;
        let sent = outbox.0.lock().unwrap();
        assert_eq!(sent.len(), 2);
        let expected = "MAIL FROM:<app@example.com>
RCPT TO:<joerg@example.com>
RCPT TO:<cc@example.com>
RCPT TO:<bcc@example.com>
From: app@example.com
To: =?UTF-8?B?SsO2cmc=?= <joerg@example.com>
Cc: cc@example.com
Subject: =?UTF-8?B?R3LDvMOfZQ==?=
List-Unsubscribe: <https://example.com/stop>
Hallo
<p>Hallo</p>
a.txt text/plain aGVsbG8=";
        assert_eq!(sent[0], expected);
    }

    #[tokio::test]
    async fn a_default_sender_can_be_set_for_it() {
        let outbox = Outbox::default();
        let email = Email::new(outbox.clone());
        let message = || EmailMessage::new("ann@example.com", "Hi").text("x");
        let error = email.send(message()).await.unwrap_err();
        assert!(error.to_string().contains("no sender"), "{error}");
        let email = email.with_sender("app@example.com").unwrap();
        email.send(message()).await.unwrap();
        assert!(outbox.0.lock().unwrap()[0].contains("From: app@example.com"));
    }
}
