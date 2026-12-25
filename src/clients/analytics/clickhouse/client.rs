//! The client: connecting, statements and health.

use std::{pin::pin, sync::Arc, time::Duration};

use ::clickhouse::Client;
use ::clickhouse::query::Query;
use tokio::time::{Instant, timeout, timeout_at};

use crate::clients::analytics::clickhouse::ClickHouseError;
use crate::clients::analytics::clickhouse::inserter::Closing;
use crate::clients::analytics::clickhouse::servers::{Request, Servers};
use crate::clients::analytics::clickhouse::transport;
use crate::config::ClickHouseConfig;
use crate::runtime::{HealthCheck, retry};

/// How long `connect` keeps trying a server that the app cannot do without.
const STARTUP_LIMIT: Duration = Duration::from_secs(8);
pub(super) const RETRY_DELAY: Duration = Duration::from_millis(250);

/// A ClickHouse client. Clones share connections and the choice of server. See the
/// [module](crate::clickhouse) for an example.
#[derive(Clone)]
pub struct ClickHouse {
    pub(super) servers: Arc<Servers>,
    pub(super) query_timeout: Duration,
    pub(super) write_timeout: Duration,
    pub(super) closing: Arc<Closing>,
}

impl ClickHouse {
    /// Connect to the first server that answers.
    ///
    /// If none can be reached, `required` decides. When it is off, this logs a warning and
    /// returns a client whose calls fail until a server is back. When it is on, this keeps
    /// trying for up to 8 seconds and then fails. Mistakes in the settings, such as a wrong
    /// password, are always returned at once.
    pub async fn connect(config: &ClickHouseConfig) -> Result<Self, ClickHouseError> {
        transport::check(config)?;
        let client = Self::from_client(transport::client(config)?, config)?;
        let answer = match config.required {
            true => client.wait_for_a_server().await,
            false => client.servers.find().await,
        };
        match answer {
            Ok(()) => {
                let address = &client.servers.server(client.servers.current()).address;
                tracing::info!(address, "clickhouse connected");
            }
            Err(error) if error.is_temporary() && !config.required => {
                tracing::warn!(%error, "starting without clickhouse, because it is not reachable");
            }
            Err(error) => return Err(error),
        }
        Ok(client)
    }

    async fn wait_for_a_server(&self) -> Result<(), ClickHouseError> {
        let deadline = Instant::now() + STARTUP_LIMIT;
        let find = || async {
            let found = timeout_at(deadline, self.servers.find()).await;
            found.unwrap_or_else(|_| {
                Err(ClickHouseError::Connection {
                    address: self.servers.server(0).address.clone(),
                    message: "timed out".into(),
                })
            })
        };
        let (pauses, temporary) = ((RETRY_DELAY, RETRY_DELAY), ClickHouseError::is_temporary);
        retry("clickhouse", pauses, deadline, temporary, find).await
    }

    /// Use a client the app built itself, for example for ClickHouse Cloud tokens or
    /// client certificates. It keeps its own login, headers and settings. Only `urls` and
    /// the time limits are taken from `config`. No connection is made yet.
    pub fn from_client(client: Client, config: &ClickHouseConfig) -> Result<Self, ClickHouseError> {
        transport::check(config)?;
        let connect_timeout = Duration::from_secs(config.connect_timeout_secs);
        Ok(Self {
            servers: Arc::new(Servers::new(&client, &config.urls, connect_timeout)),
            query_timeout: Duration::from_secs(config.query_timeout_secs),
            write_timeout: Duration::from_secs(config.write_timeout_secs),
            closing: Arc::default(),
        })
    }

    /// The `clickhouse` crate's client for the server in use, for anything not wrapped
    /// here. It has no time limits or failover, and its errors can quote bound values.
    pub fn client(&self) -> &Client {
        &self.servers.server(self.servers.current()).client
    }

    /// Run a statement that returns no rows, such as `CREATE TABLE`. It is never repeated.
    ///
    /// After [`ClickHouseError::Timeout`] the server may still be working on it.
    pub async fn execute(
        &self,
        query: impl FnOnce(&Client) -> Query,
    ) -> Result<(), ClickHouseError> {
        let request = self.request();
        let limit = self.write_timeout;
        let query = query(&request.client);
        let run = async {
            match timeout(limit, query.execute()).await {
                Ok(result) => result.map_err(|error| request.error(error, limit)),
                Err(_) => Err(request.timeout(limit)),
            }
        };
        self.run_once(&request, run).await
    }

    /// Run `SELECT 1` on every server at once. Succeeds when the first one answers.
    pub async fn ping(&self) -> Result<(), ClickHouseError> {
        self.servers.first_to_answer().await.map(|_| ())
    }

    /// A check named `clickhouse` that runs [`ping`](Self::ping).
    pub fn health(&self) -> HealthCheck {
        let client = self.clone();
        HealthCheck::new("clickhouse", move || {
            let client = client.clone();
            async move { client.ping().await }
        })
    }

    /// Prepare a request to the server in use.
    pub(super) fn request(&self) -> Request<'_> {
        self.servers.request(self.servers.current())
    }

    /// Wait for a request that is not repeated. If the server cannot be reached or stops
    /// answering, or the time runs out, later requests go to the next one.
    pub(super) async fn run_once<T>(
        &self,
        request: &Request<'_>,
        run: impl Future<Output = Result<T, ClickHouseError>>,
    ) -> Result<T, ClickHouseError> {
        let mut run = pin!(run);
        let result = tokio::select! {
            biased;
            result = &mut run => result,
            _ = self.servers.watch(request.server) => {
                // Now, because whoever waits for this one may give up before its time is over.
                self.servers.leave(request);
                // It may still succeed.
                return run.await;
            }
        };
        // It may only have been slow. But if the server hangs, every later write that stays with it
        // loses its whole time limit too.
        let failed = |error: &ClickHouseError| {
            error.is_retryable() || matches!(error, ClickHouseError::Timeout { .. })
        };
        if result.as_ref().is_err_and(failed) {
            self.servers.leave(request);
        }
        result
    }
}
