//! Amazon SES: sending an email, and what only SES can do with one.

use std::time::Duration;

use async_trait::async_trait;
use aws_sdk_sesv2::{
    Client,
    config::{retry::RetryConfig, timeout::TimeoutConfig},
};

use crate::clients::email::check::invalid;
use crate::clients::email::client::sender;
use crate::clients::email::ses::failure::{OnlyIfNotSent, is_throttled, send_error};
use crate::clients::email::ses::{SesOptions, request};
use crate::clients::email::{EmailAddress, EmailError, EmailMessage, EmailProvider, OutgoingEmail};
use crate::clients::providers::aws::{
    describe, endpoint, is_unavailable, load, missing_limits, time_limit,
};
use crate::config::{Config, EmailConfig};

/// The most recipients SES allows for one email, counting to, cc and bcc.
const MAX_RECIPIENTS: usize = 50;
/// The slowest upload to allow for, in bytes per second.
const MIN_UPLOAD_RATE: u64 = 64 * 1024;

/// A client for Amazon SES. Clones share connections.
///
/// [`Email`](crate::email::Email) covers most emails. Ask for this one to use what only SES
/// has:
///
/// ```no_run
/// use dayzero::email::{EmailMessage, Ses, SesOptions};
///
/// # async fn example(ses: Ses) -> dayzero::Result<()> {
/// let options = SesOptions::new()
///     .configuration_set("tracked")
///     .template("welcome", serde_json::json!({ "name": "Ann" }));
/// ses.send_with(EmailMessage::new("ann@example.com", ""), options).await?;
/// # Ok(())
/// # }
/// ```
///
/// # Retries
///
/// SES has no way to recognise a repeated request. So sending repeats only what was
/// certainly not sent: a connection that could not be opened, or a refusal because of too
/// many requests. When the answer is lost, it returns [`EmailError::Unknown`] and leaves the
/// choice to you.
#[derive(Clone)]
pub struct Ses {
    client: Client,
    sender: Option<EmailAddress>,
}

impl Ses {
    /// Build a client from the `email` section and the shared `aws` section. With an empty
    /// `access_key`, credentials come from the standard AWS chain. Nothing is sent to SES.
    pub async fn connect(section: &EmailConfig, config: &Config) -> Result<Self, EmailError> {
        let aws = config.aws.with(&section.aws);
        let shared = load(&aws).await.map_err(EmailError::InvalidConfig)?;
        let mut builder = aws_sdk_sesv2::config::Builder::from(&shared);
        builder.set_endpoint_url(endpoint(&aws));
        Ok(Self {
            sender: sender(section)?,
            ..Self::from_client(Client::from_conf(builder.build()))
        })
    }

    /// Use an SDK client you built. If it does not limit how long an attempt may take, the
    /// usual limit of 10 seconds is added. Its own retries are kept, except for those that
    /// could send an email twice.
    pub fn from_client(client: Client) -> Self {
        let mut builder = client.config().to_builder().retry_classifier(OnlyIfNotSent);
        if let Some(limits) = missing_limits(client.config().timeout_config()) {
            builder = builder.timeout_config(limits);
        }
        Self {
            client: Client::from_conf(builder.build()),
            sender: None,
        }
    }

    /// The underlying SDK client, for operations this one does not wrap. It never repeats
    /// a request that the service may have acted on.
    pub fn client(&self) -> &Client {
        &self.client
    }

    /// Send an email with what only SES can do. Returns the ID that SES gives it.
    pub async fn send_with(
        &self,
        message: EmailMessage,
        options: SesOptions,
    ) -> Result<String, EmailError> {
        options.check()?;
        let sender = self.sender.as_ref();
        let email = if options.template.is_none() {
            message.check(sender)?
        } else if message.has_content() {
            return Err(invalid("subject, text and html come from the template"));
        } else {
            message.check_all_but_body(sender)?
        };
        self.deliver(email, options).await
    }

    async fn deliver(
        &self,
        email: OutgoingEmail,
        options: SesOptions,
    ) -> Result<String, EmailError> {
        let recipients = email.recipients().count();
        if recipients > MAX_RECIPIENTS {
            return Err(invalid(format!(
                "it has {recipients} recipients and SES allows {MAX_RECIPIENTS}"
            )));
        }
        let overrides = aws_sdk_sesv2::Config::builder().timeout_config(self.limits(&email));
        let tags = request::tags(options.tags)?;
        let reply = self
            .client
            .send_email()
            .from_email_address(email.from.to_header())
            .destination(request::destination(&email))
            .set_reply_to_addresses(Some(request::headers(&email.reply_to)))
            .set_feedback_forwarding_email_address(
                email.bounces_to.as_ref().map(|to| to.address().to_owned()),
            )
            .set_configuration_set_name(options.configuration_set)
            .set_email_tags((!tags.is_empty()).then_some(tags))
            .content(request::content(email, options.template)?)
            .customize()
            .config_override(overrides)
            .send()
            .await
            .map_err(|error| send_error(&error))?;
        reply.message_id.ok_or_else(|| EmailError::Unknown {
            message: "the reply had no message ID".into(),
        })
    }

    /// The client's own limits, with more time for an attempt that uploads a large email.
    fn limits(&self, email: &OutgoingEmail) -> TimeoutConfig {
        let upload_time = Duration::from_secs(size(email) / MIN_UPLOAD_RATE);
        let Some(limits) = self.client.config().timeout_config() else {
            return time_limit(upload_time);
        };
        match limits.operation_attempt_timeout() {
            Some(attempt) => limits
                .to_builder()
                .operation_attempt_timeout(attempt + upload_time)
                .build(),
            None => limits.clone(),
        }
    }
}

#[async_trait]
impl EmailProvider for Ses {
    async fn send(&self, email: OutgoingEmail) -> Result<String, EmailError> {
        self.deliver(email, SesOptions::default()).await
    }

    /// Checks that the credentials work and that sending is not paused for the account. Needs
    /// the `ses:GetAccount` permission.
    ///
    /// AWS allows about one such request per second for the whole account. Being refused
    /// for that reason counts as healthy, since SES answered.
    async fn ping(&self) -> Result<(), EmailError> {
        let once = aws_sdk_sesv2::Config::builder().retry_config(RetryConfig::disabled());
        let request = self.client.get_account().customize().config_override(once);
        let (message, temporary) = match request.send().await {
            Ok(account) if account.sending_enabled => return Ok(()),
            Ok(_) => ("sending is paused for this account".into(), false),
            Err(error) if is_throttled(&error) => return Ok(()),
            Err(error) => (describe(&error), is_unavailable(&error)),
        };
        Err(EmailError::NotReady { message, temporary })
    }
}

/// Roughly how many bytes an email takes to upload.
fn size(email: &OutgoingEmail) -> u64 {
    let bodies = [&email.text, &email.html].into_iter().flatten();
    let files = email.attachments.iter().map(|file| file.bytes().len());
    // Base64 makes files a third larger.
    (bodies.map(String::len).sum::<usize>() + files.sum::<usize>() / 3 * 4) as u64
}
