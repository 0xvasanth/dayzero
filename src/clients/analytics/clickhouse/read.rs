//! Reading: queries that are repeated on the next server when that may help.

use std::{future::Future, time::Duration};

use ::clickhouse::error::{Error, Result as LibraryResult};
use ::clickhouse::query::{Query, RowCursor};
use ::clickhouse::{Client, RowOwned, RowRead};
use futures::{
    StreamExt,
    stream::{self, BoxStream},
};
use tokio::time::{Instant, sleep, timeout, timeout_at};

use crate::clients::analytics::clickhouse::client::RETRY_DELAY;
use crate::clients::analytics::clickhouse::servers::Request;
use crate::clients::analytics::clickhouse::{ClickHouse, ClickHouseError};

/// Rows of a query result as they arrive. An ordinary stream, so all of
/// [`futures::TryStreamExt`] works. An error is always the last item.
pub type RowStream<T> = BoxStream<'static, Result<T, ClickHouseError>>;

impl ClickHouse {
    /// Run a query and collect all rows. Use [`stream`](Self::stream) for large results.
    ///
    /// `query` builds the query on the client it is given, and may be called again for
    /// another server. Reads run in read-only mode, so ClickHouse refuses anything that
    /// writes. Set options for one query with the query's own `with_option`.
    pub async fn fetch_all<T>(
        &self,
        query: impl Fn(&Client) -> Query,
    ) -> Result<Vec<T>, ClickHouseError>
    where
        T: RowOwned + RowRead,
    {
        self.read(query, Query::fetch_all::<T>).await
    }

    /// Run a query and return its first row, or [`ClickHouseError::RowNotFound`].
    pub async fn fetch_one<T>(&self, query: impl Fn(&Client) -> Query) -> Result<T, ClickHouseError>
    where
        T: RowOwned + RowRead,
    {
        self.read(query, Query::fetch_one::<T>).await
    }

    /// Run a query and return its first row, if there is one.
    pub async fn fetch_optional<T>(
        &self,
        query: impl Fn(&Client) -> Query,
    ) -> Result<Option<T>, ClickHouseError>
    where
        T: RowOwned + RowRead,
    {
        self.read(query, Query::fetch_optional::<T>).await
    }

    /// Run a query and return its rows as they arrive, without holding them all in memory.
    ///
    /// Failover ends with the first row: a stream that breaks later gives an error, since
    /// starting over would repeat rows. There is no limit on the total time, only on the
    /// time without new data. Dropping the stream stops the query.
    pub async fn stream<T>(
        &self,
        query: impl Fn(&Client) -> Query,
    ) -> Result<RowStream<T>, ClickHouseError>
    where
        T: RowOwned + RowRead + Send + 'static,
    {
        let ((cursor, first), request) = self
            .read_with(&query, |query| async move {
                let mut cursor = query.fetch::<T>()?;
                let first = cursor.next().await?;
                Ok((cursor, first))
            })
            .await?;
        let Some(first) = first else {
            return Ok(stream::empty().boxed());
        };
        let limit = self.query_timeout;
        let (address, query_id) = (request.server.address.clone(), request.query_id);
        let rest = rows(
            move |error| ClickHouseError::new(error, &address, &query_id, limit.as_secs()),
            limit,
            cursor,
        );
        Ok(stream::iter([Ok(first)]).chain(rest).boxed())
    }

    async fn read<T, F, Fut>(
        &self,
        query: impl Fn(&Client) -> Query,
        run: F,
    ) -> Result<T, ClickHouseError>
    where
        F: Fn(Query) -> Fut,
        Fut: Future<Output = LibraryResult<T>>,
    {
        let seconds = self.query_timeout.as_secs();
        // Stops the query on the server as well.
        let limited = |client: &Client| {
            let client = client.clone();
            query(&client.with_setting("max_execution_time", seconds.to_string()))
        };
        self.read_with(&limited, run).await.map(|(value, _)| value)
    }

    /// Run a read, moving on to other servers when that may help. Every server gets a try,
    /// and the first one a second, so that even a single server gets two.
    async fn read_with<T, F, Fut>(
        &self,
        query: &impl Fn(&Client) -> Query,
        run: F,
    ) -> Result<(T, Request<'_>), ClickHouseError>
    where
        F: Fn(Query) -> Fut,
        Fut: Future<Output = LibraryResult<T>>,
    {
        let limit = self.query_timeout;
        let deadline = Instant::now() + limit;
        let first = self.servers.current();
        let mut attempt = 0;
        loop {
            let mut request = self.servers.request(first + attempt);
            // The server refuses a write sent as a read, and stops a query nobody waits for.
            request.client = request
                .client
                .with_setting("readonly", "2")
                .with_setting("cancel_http_readonly_queries_on_client_close", "1");
            let read = async {
                tokio::select! {
                    biased;
                    result = run(query(&request.client)) => {
                        result.map_err(|error| request.error(error, limit))
                    }
                    error = self.servers.watch(request.server) => Err(error),
                }
            };
            let error = match timeout_at(deadline, read).await {
                Ok(Ok(value)) => return Ok((value, request)),
                Ok(Err(error)) => error,
                Err(_) => {
                    // Too short to tell a dead server from a slow query. A second server has had
                    // only the rest of the time, which says even less.
                    if attempt == 0 && limit <= self.servers.time_to_notice() {
                        self.servers.leave(&request);
                    }
                    return Err(request.timeout(limit));
                }
            };
            if !error.is_retryable() {
                return Err(error);
            }
            self.servers.leave(&request);
            if attempt == self.servers.count() {
                return Err(error);
            }
            attempt += 1;
            tracing::warn!(%error, "clickhouse read failed, trying again");
            if attempt == self.servers.count() {
                if Instant::now() + RETRY_DELAY >= deadline {
                    return Err(error);
                }
                sleep(RETRY_DELAY).await;
            }
        }
    }
}

fn rows<T>(
    describe: impl Fn(Error) -> ClickHouseError + Send + 'static,
    limit: Duration,
    cursor: RowCursor<T>,
) -> impl futures::Stream<Item = Result<T, ClickHouseError>> + Send
where
    T: RowOwned + RowRead + Send + 'static,
{
    stream::unfold(Some((cursor, describe)), move |state| async move {
        let (mut cursor, describe) = state?;
        let next = timeout(limit, cursor.next()).await;
        match next.unwrap_or(Err(Error::TimedOut)) {
            Ok(Some(row)) => Some((Ok(row), Some((cursor, describe)))),
            Ok(None) => None,
            Err(error) => Some((Err(describe(error)), None)),
        }
    })
}
