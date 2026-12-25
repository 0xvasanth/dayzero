//! Content delivery through Google Cloud CDN.

use std::time::Duration;

use async_trait::async_trait;
use serde::Deserialize;
use serde_json::json;
use uuid::Uuid;

use crate::clients::cdn::wait::Waiter;
use crate::clients::cdn::{CdnError, CdnProvider, path};
use crate::clients::providers::gcp::error::{check, read};
use crate::clients::providers::gcp::{Gcp, GcpError, encode, scopes, shorten};
use crate::config::{CdnConfig, Config};

/// Drops cached content of one global load balancer from Cloud CDN. Clones share connections.
///
/// [`Cdn`](crate::cdn::Cdn) covers the usual case. Ask for this one to name a host, or to wait
/// until the caches are done.
#[derive(Clone)]
pub struct GcpCdn {
    gcp: Gcp,
    url_map: String,
}

/// The state of an invalidation.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Operation {
    /// Name to pass to [`GcpCdn::status`] and [`GcpCdn::wait`].
    pub name: String,
    /// Whether it has ended, well or badly.
    pub done: bool,
    /// Roughly how far it is, from 0 to 100.
    pub progress: u8,
    /// Why it failed.
    pub error: Option<String>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Reply {
    name: String,
    status: String,
    progress: u8,
    error: Problems,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Problems {
    errors: Vec<Problem>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Problem {
    code: String,
    message: String,
}

impl From<Reply> for Operation {
    fn from(reply: Reply) -> Self {
        let problems: Vec<_> = reply
            .error
            .errors
            .iter()
            .map(|problem| format!("{}: {}", problem.code, problem.message))
            .collect();
        Self {
            name: reply.name,
            done: reply.status == "DONE",
            progress: reply.progress,
            error: (!problems.is_empty()).then(|| shorten(&problems.join("; "))),
        }
    }
}

impl GcpCdn {
    /// Build a client from the `cdn` section and the shared `gcp` section. Nothing is sent.
    pub async fn connect(section: &CdnConfig, config: &Config) -> Result<Self, CdnError> {
        let gcp = Gcp::connect(&config.gcp.with(&section.gcp)).await?;
        Self::new(&gcp, &section.url_map)
    }

    /// Use a Google client you have. `url_map` is the name of the load balancer. The client
    /// needs `project` in its settings, unless its key names it.
    pub fn new(gcp: &Gcp, url_map: &str) -> Result<Self, CdnError> {
        if gcp.config.project.is_empty() {
            return Err(CdnError::InvalidConfig(
                "`gcp.project` must be set to use the CDN".into(),
            ));
        }
        let url_map = segment(url_map).ok_or_else(|| {
            CdnError::InvalidConfig("`cdn.url_map` must be the name of a load balancer".into())
        })?;
        Ok(Self {
            gcp: gcp.with_scopes([scopes::COMPUTE]),
            url_map,
        })
    }

    /// The same client for another load balancer.
    pub fn with_url_map(&self, url_map: &str) -> Result<Self, CdnError> {
        Self::new(&self.gcp, url_map)
    }

    /// Start removing a path from the caches. The path looks as in
    /// [`Cdn::forget`](crate::cdn::Cdn::forget). With `host`, only that host's content is
    /// removed.
    ///
    /// Google limits how many of these a project may start per minute, so prefer one
    /// wildcard to many paths, or put a version in file names.
    pub async fn invalidate(&self, path: &str, host: Option<&str>) -> Result<Operation, CdnError> {
        const OPERATION: &str = "cdn invalidate";
        path::check(path)?;
        let mut body = json!({ "path": path });
        if let Some(host) = host {
            body["host"] = json!(host);
        }
        let response = self
            .gcp
            .post(self.url(&format!("urlMaps/{}/invalidateCache", self.url_map)))
            // Google starts only one operation for each request ID.
            .query(&[("requestId", Uuid::new_v4().to_string())])
            .repeatable()
            .json(&body)
            .send()
            .await
            .map_err(GcpError::http(OPERATION))?;
        Ok(named(OPERATION, read(OPERATION, response).await?)?)
    }

    /// How far an invalidation is.
    pub async fn status(&self, operation: &str) -> Result<Operation, CdnError> {
        const OPERATION: &str = "cdn status";
        let operation = segment(operation)
            .ok_or_else(|| CdnError::InvalidInput("the operation is not a name".into()))?;
        let response = self
            .gcp
            .get(self.url(&format!("operations/{operation}")))
            .send()
            .await
            .map_err(GcpError::http(OPERATION))?;
        Ok(named(OPERATION, read(OPERATION, response).await?)?)
    }

    /// Wait until an invalidation is done, for at most `limit`. Returns an error if the
    /// invalidation itself failed. Temporary failures are retried while time remains.
    pub async fn wait(&self, operation: &str, limit: Duration) -> Result<Operation, CdnError> {
        Waiter::new(limit)
            .until(|| async {
                let state = self.status(operation).await?;
                match &state.error {
                    Some(message) if state.done => Err(CdnError::Failed {
                        message: format!("cdn invalidation failed: {message}"),
                        temporary: false,
                    }),
                    _ => Ok(state.done.then_some(state)),
                }
            })
            .await
    }

    fn url(&self, rest: &str) -> String {
        let config = &self.gcp.config;
        let project = encode(&config.project, ":");
        let base = &config.compute_url;
        format!("{base}/compute/v1/projects/{project}/global/{rest}")
    }
}

#[async_trait]
impl CdnProvider for GcpCdn {
    async fn forget(&self, paths: &[&str]) -> Result<(), CdnError> {
        // Google takes one path at a time.
        for path in paths {
            self.invalidate(path, None).await?;
        }
        Ok(())
    }

    async fn ping(&self) -> Result<(), CdnError> {
        const OPERATION: &str = "cdn look up url map";
        let request = self.gcp.get(self.url(&format!("urlMaps/{}", self.url_map)));
        let response = request.send().await.map_err(GcpError::http(OPERATION))?;
        check(OPERATION, response).await?;
        Ok(())
    }
}

/// A name as part of an address, if it is one.
fn segment(name: &str) -> Option<String> {
    (!matches!(name, "" | "." | "..")).then(|| encode(name, ""))
}

fn named(operation: &str, reply: Reply) -> Result<Operation, GcpError> {
    if reply.name.is_empty() {
        return Err(GcpError::corrupt(operation, "the reply names no operation"));
    }
    Ok(reply.into())
}

impl From<GcpError> for CdnError {
    fn from(error: GcpError) -> Self {
        match error {
            GcpError::InvalidConfig(message) => Self::InvalidConfig(message),
            GcpError::InvalidInput(message) => Self::InvalidInput(message),
            error => Self::Failed {
                temporary: error.is_temporary(),
                message: error.to_string(),
            },
        }
    }
}
