//! Amazon CloudFront: dropping files from its caches, and waiting until that is done.

use std::time::Duration;

use async_trait::async_trait;
use aws_sdk_cloudfront::{
    Client,
    error::{ProvideErrorMetadata, SdkError},
    types::InvalidationBatch,
};
use uuid::Uuid;

use crate::clients::cdn::cloudfront::batches::{batches, checked_id};
use crate::clients::cdn::wait::Waiter;
use crate::clients::cdn::{CdnError, CdnProvider};
use crate::clients::providers::aws::{describe, endpoint, is_unavailable, load, missing_limits};
use crate::config::{CdnConfig, Config};

/// An invalidation that CloudFront has accepted.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Invalidation {
    /// The ID that CloudFront gave it.
    pub id: String,
    /// Whether every edge location has dropped the paths.
    pub completed: bool,
}

impl Invalidation {
    fn from_sdk(found: aws_sdk_cloudfront::types::Invalidation) -> Self {
        Self {
            completed: found.status == "Completed",
            id: found.id,
        }
    }
}

/// A client for one CloudFront distribution. Clones share connections.
///
/// [`Cdn`](crate::cdn::Cdn) covers the usual case. Ask for this one to wait until the caches
/// are done, or to choose the reference:
///
/// ```no_run
/// use std::time::Duration;
/// use dayzero::cdn::CloudFront;
///
/// # async fn example(cdn: CloudFront) -> dayzero::Result<()> {
/// let limit = Duration::from_secs(300);
/// cdn.invalidate_and_wait("release-42", &["/index.html", "/docs/*"], limit).await?;
/// # Ok(())
/// # }
/// ```
///
/// # References
///
/// The `reference` names one change to the content, such as a release or an upload ID. A
/// repeated call with the same reference and paths finds the earlier invalidation and does
/// not start another, so it is safe to retry. The next change needs a new reference:
/// reusing an old one does nothing, and with other paths CloudFront refuses it.
#[derive(Clone)]
pub struct CloudFront {
    client: Client,
    distribution: String,
}

impl CloudFront {
    /// Build a client from the `cdn` section and the shared `aws` section. With an empty
    /// `access_key`, credentials come from the standard AWS chain. Nothing is sent to
    /// CloudFront.
    pub async fn connect(section: &CdnConfig, config: &Config) -> Result<Self, CdnError> {
        let aws = config.aws.with(&section.aws);
        let shared = load(&aws).await.map_err(CdnError::InvalidConfig)?;
        let mut builder = aws_sdk_cloudfront::config::Builder::from(&shared);
        builder.set_endpoint_url(endpoint(&aws));
        Self::from_client(Client::from_conf(builder.build()), &section.distribution)
    }

    /// Use an SDK client you built. If it does not limit how long an attempt may take, the
    /// usual limit of 10 seconds is added.
    pub fn from_client(client: Client, distribution: &str) -> Result<Self, CdnError> {
        if distribution.is_empty() || !distribution.chars().all(|c| c.is_ascii_alphanumeric()) {
            return Err(CdnError::InvalidConfig(
                "`cdn.distribution` must be the ID of a distribution, such as E1A2B3C4D5".into(),
            ));
        }
        let client = match missing_limits(client.config().timeout_config()) {
            Some(limits) => {
                Client::from_conf(client.config().to_builder().timeout_config(limits).build())
            }
            None => client,
        };
        Ok(Self {
            client,
            distribution: distribution.to_owned(),
        })
    }

    /// The same client for another distribution.
    pub fn with_distribution(&self, distribution: &str) -> Result<Self, CdnError> {
        Self::from_client(self.client.clone(), distribution)
    }

    /// The underlying SDK client, for operations this one does not wrap.
    pub fn client(&self) -> &Client {
        &self.client
    }

    /// Start dropping paths from the cache, without waiting for the edge locations.
    ///
    /// Each path starts with `/`, is percent-encoded, and may end in `*`. Repeated paths
    /// count once. More than 3000 paths, or more than 15 ending in `*`, are split into
    /// several invalidations. CloudFront works on no more than that at once, so such a call
    /// is likely to end in [`CdnError::TooManyInProgress`] with the first ones
    /// started; [`invalidate_and_wait`](Self::invalidate_and_wait) handles that.
    pub async fn invalidate<P: AsRef<str>>(
        &self,
        reference: &str,
        paths: &[P],
    ) -> Result<Vec<Invalidation>, CdnError> {
        let mut started = Vec::new();
        for batch in batches(reference, paths)? {
            started.push(self.create(batch).await?);
        }
        Ok(started)
    }

    /// Drop paths from the cache and wait until every edge location has done so, for at
    /// most `limit`. This usually takes a minute or two. The rules for `paths` are those of
    /// [`invalidate`](Self::invalidate), with no limit on how many there are.
    ///
    /// Temporary failures are retried while time remains.
    pub async fn invalidate_and_wait<P: AsRef<str>>(
        &self,
        reference: &str,
        paths: &[P],
        limit: Duration,
    ) -> Result<(), CdnError> {
        let batches = batches(reference, paths)?;
        let mut waiter = Waiter::new(limit);
        let mut started = Vec::new();
        for batch in batches {
            started.push(
                waiter
                    .until(|| async {
                        let created = self.create(batch.clone()).await;
                        created.map(Some)
                    })
                    .await?,
            );
        }
        for invalidation in started.iter().filter(|started| !started.completed) {
            self.wait_with(&mut waiter, &invalidation.id).await?;
        }
        Ok(())
    }

    /// Look up an invalidation.
    pub async fn invalidation(&self, id: &str) -> Result<Invalidation, CdnError> {
        const OPERATION: &str = "get_invalidation";
        checked_id("invalidation ID", id)?;
        let reply = self
            .client
            .get_invalidation()
            .distribution_id(&self.distribution)
            .id(id)
            .send()
            .await
            .map_err(|error| self.failure(OPERATION, &error))?;
        reply
            .invalidation
            .map(Invalidation::from_sdk)
            .ok_or_else(|| self.incomplete(OPERATION))
    }

    /// Wait until an invalidation is complete, for at most `limit`. Temporary failures are
    /// retried while time remains.
    pub async fn wait(&self, id: &str, limit: Duration) -> Result<(), CdnError> {
        self.wait_with(&mut Waiter::new(limit), id).await
    }

    async fn wait_with(&self, waiter: &mut Waiter, id: &str) -> Result<(), CdnError> {
        waiter
            .until(|| async {
                let found = self.invalidation(id).await?;
                Ok(found.completed.then_some(()))
            })
            .await
    }

    async fn create(&self, batch: InvalidationBatch) -> Result<Invalidation, CdnError> {
        const OPERATION: &str = "create_invalidation";
        let reply = self
            .client
            .create_invalidation()
            .distribution_id(&self.distribution)
            .invalidation_batch(batch)
            .send()
            .await
            .map_err(|error| self.failure(OPERATION, &error))?;
        reply
            .invalidation
            .map(Invalidation::from_sdk)
            .ok_or_else(|| self.incomplete(OPERATION))
    }

    fn failure<E>(&self, operation: &str, error: &SdkError<E>) -> CdnError
    where
        E: ProvideErrorMetadata + std::error::Error + 'static,
    {
        if error.code() == Some("TooManyInvalidationsInProgress") {
            return CdnError::TooManyInProgress {
                site: self.distribution.clone(),
            };
        }
        self.failed(operation, &describe(error), is_unavailable(error))
    }

    fn incomplete(&self, operation: &str) -> CdnError {
        self.failed(operation, "the reply was incomplete", false)
    }

    fn failed(&self, operation: &str, message: &str, temporary: bool) -> CdnError {
        let distribution = &self.distribution;
        CdnError::Failed {
            message: format!("cloudfront {operation} failed for {distribution}: {message}"),
            temporary,
        }
    }
}

#[async_trait]
impl CdnProvider for CloudFront {
    /// For CloudFront, a path without a query stands for the answers to requests without one.
    /// `/*` at the end of a path covers the queries as well.
    async fn forget(&self, paths: &[&str]) -> Result<(), CdnError> {
        let reference = Uuid::new_v4().to_string();
        self.invalidate(&reference, paths).await.map(|_| ())
    }

    async fn ping(&self) -> Result<(), CdnError> {
        let request = self.client.get_distribution().id(&self.distribution);
        match request.send().await {
            Ok(_) => Ok(()),
            Err(error) => Err(self.failure("get_distribution", &error)),
        }
    }
}
