//! Storing rows in one batch.

use ::clickhouse::error::Error;
use ::clickhouse::insert::Insert;
use ::clickhouse::{Row, RowOwned, RowWrite};
use serde::Serialize;
use tokio::time::{Instant, timeout_at};

use crate::clients::analytics::clickhouse::error::on_one_line;
use crate::clients::analytics::clickhouse::servers::Request;
use crate::clients::analytics::clickhouse::{ClickHouse, ClickHouseError};

impl ClickHouse {
    /// Insert rows into `table`, or into `database.table`, as one batch. The name is
    /// quoted, so it may come from input. After an error the rows may still have been
    /// stored, see [avoiding duplicates](crate::clickhouse#avoiding-duplicates).
    ///
    /// ClickHouse slows down with many small inserts. Send at least a thousand rows at a
    /// time, or use an [`Inserter`](crate::clickhouse::Inserter).
    pub async fn insert<T>(&self, table: &str, rows: &[T]) -> Result<(), ClickHouseError>
    where
        T: RowOwned + RowWrite + Serialize,
    {
        self.insert_rows(table, rows, None).await
    }

    /// Insert rows as one batch that ClickHouse stores at most once per `token`, on tables
    /// set up for it. Read [avoiding duplicates](crate::clickhouse#avoiding-duplicates)
    /// first: by default a plain `MergeTree` table ignores tokens.
    ///
    /// Use a token that belongs to these rows, such as the ID of the job that made them.
    pub async fn insert_with_token<T>(
        &self,
        table: &str,
        rows: &[T],
        token: &str,
    ) -> Result<(), ClickHouseError>
    where
        T: RowOwned + RowWrite + Serialize,
    {
        if token.is_empty() {
            // ClickHouse would take this as no token at all.
            return Err(ClickHouseError::InvalidQuery("the token is empty".into()));
        }
        self.insert_rows(table, rows, Some(token)).await
    }

    async fn insert_rows<T>(
        &self,
        table: &str,
        rows: &[T],
        token: Option<&str>,
    ) -> Result<(), ClickHouseError>
    where
        T: RowOwned + RowWrite + Serialize,
    {
        check_row_type::<T>()?;
        let table = quote(table)?;
        if rows.is_empty() {
            return Ok(());
        }
        let deadline = Instant::now() + self.write_timeout;
        let mut result = self.send(&table, rows, token, deadline).await;
        // The table has changed since the crate asked for its columns. The server refuses
        // columns before it reads a row, so nothing is stored twice.
        if let Err(error @ ClickHouseError::Columns(_)) = &result {
            tracing::info!(table, %error, "asking clickhouse for the columns again");
            result = self.send(&table, rows, token, deadline).await;
        }
        result
    }

    /// Send the rows once. After an error that waiting does not fix, the crate forgets the
    /// columns it knows, since the table may have changed.
    async fn send<T>(
        &self,
        table: &str,
        rows: &[T],
        token: Option<&str>,
        deadline: Instant,
    ) -> Result<(), ClickHouseError>
    where
        T: RowOwned + RowWrite,
    {
        let request = self.request();
        let sent = send_rows(&request, table, rows, token, deadline);
        let run = async {
            match timeout_at(deadline, sent).await {
                Ok(result) => result.map_err(|error| match error {
                    Failed::Request(error) => request.error(error, self.write_timeout),
                    Failed::Row(text) => ClickHouseError::Row(text),
                }),
                Err(_) => Err(request.timeout(self.write_timeout)),
            }
        };
        let result = self.run_once(&request, run).await;
        if result.as_ref().is_err_and(|error| !error.is_temporary()) {
            // It waits while another insert asks for columns, which may take as long as this one.
            let _ = timeout_at(deadline, request.client.clear_cached_metadata()).await;
        }
        result
    }
}

enum Failed {
    Request(Error),
    /// A row holds another type than its column. Rows before it may be stored already.
    Row(String),
}

impl From<Error> for Failed {
    fn from(error: Error) -> Self {
        Self::Request(error)
    }
}

async fn send_rows<T>(
    request: &Request<'_>,
    table: &str,
    rows: &[T],
    token: Option<&str>,
    deadline: Instant,
) -> Result<(), Failed>
where
    T: RowOwned + RowWrite,
{
    // The first insert into a table asks the server for its columns.
    let mut insert: Insert<T> = request.client.insert_unescaped(table).await?;
    if let Some(token) = token {
        insert = insert
            .with_setting("insert_deduplication_token", token)
            // Asynchronous inserts, if on by default, ignore tokens.
            .with_setting("async_insert", "0");
    }
    for row in rows {
        insert.write(row).await.map_err(|error| match error {
            Error::SchemaMismatch(text) => Failed::Row(on_one_line(&text)),
            error => Failed::Request(error),
        })?;
    }
    // The crate's own limits also end its background task when a server hangs.
    let left = Some(deadline.saturating_duration_since(Instant::now()));
    Ok(insert.with_timeouts(left, left).end().await?)
}

/// The crate panics for rows without column names.
pub(super) fn check_row_type<T: Row>() -> Result<(), ClickHouseError> {
    if T::COLUMN_NAMES.is_empty() {
        let message = "an inserted row must be a struct with named fields";
        return Err(ClickHouseError::InvalidQuery(message.into()));
    }
    Ok(())
}

/// Quote `table` or `database.table`. The crate puts the name into the query as it is.
pub(super) fn quote(name: &str) -> Result<String, ClickHouseError> {
    let parts: Vec<&str> = name.splitn(2, '.').collect();
    if parts.iter().any(|part| part.trim().is_empty()) {
        let message = "the table must be `table` or `database.table`";
        return Err(ClickHouseError::InvalidQuery(message.into()));
    }
    let quoted = parts.iter().map(|part| {
        let escaped = part.replace('\\', "\\\\").replace('`', "\\`");
        format!("`{escaped}`")
    });
    Ok(quoted.collect::<Vec<_>>().join("."))
}
