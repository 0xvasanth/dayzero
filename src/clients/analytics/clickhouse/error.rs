//! What can go wrong, without quoting any value.

use ::clickhouse::error::Error;

/// Codes that another try can fix, on this server or the next.
const RETRYABLE: [u32; 13] = [
    198, // DNS_ERROR
    202, // TOO_MANY_SIMULTANEOUS_QUERIES
    203, // NO_FREE_CONNECTION
    209, // SOCKET_TIMEOUT
    210, // NETWORK_ERROR
    225, // NO_ZOOKEEPER
    236, // ABORTED
    279, // ALL_CONNECTION_TRIES_FAILED
    285, // TOO_FEW_LIVE_REPLICAS
    369, // ALL_REPLICAS_ARE_STALE
    439, // CANNOT_SCHEDULE_TASK
    745, // SERVER_OVERLOADED
    999, // KEEPER_EXCEPTION
];

/// Codes that may pass later, but where trying again at once only adds load.
const TEMPORARY: [u32; 6] = [
    159, // TIMEOUT_EXCEEDED
    160, // TOO_SLOW
    241, // MEMORY_LIMIT_EXCEEDED
    242, // TABLE_IS_READ_ONLY
    252, // TOO_MANY_PARTS
    319, // UNKNOWN_STATUS_OF_INSERT
];

/// Errors from [`ClickHouse`](crate::clickhouse::ClickHouse). They
/// never hold bound values or rows, nor the server's own message, which may quote them.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum ClickHouseError {
    /// The settings cannot be used.
    #[error("invalid clickhouse settings: {0}")]
    InvalidConfig(String),
    /// The server could not be reached, or the connection broke.
    #[error("clickhouse connection to {address} failed: {message}")]
    Connection {
        /// Host and port.
        address: String,
        /// What went wrong.
        message: String,
    },
    /// The time limit ran out. An insert or statement may still take effect.
    #[error("clickhouse at {address} did not finish within {seconds} s, query id {query_id}")]
    Timeout {
        /// Host and port.
        address: String,
        /// The limit.
        seconds: u64,
        /// Finds the query in `system.query_log`.
        query_id: String,
    },
    /// ClickHouse refused or stopped the query.
    #[error("clickhouse error {name} ({code}), query id {query_id}")]
    Server {
        /// ClickHouse's error code, such as `60`.
        code: u32,
        /// Its name, such as `UNKNOWN_TABLE`.
        name: String,
        /// Finds the full message in `system.query_log`.
        query_id: String,
    },
    /// The answer did not come from ClickHouse, but for example from a proxy.
    #[error("unexpected answer from {address}, which may not be clickhouse")]
    UnexpectedAnswer {
        /// Host and port.
        address: String,
        /// Whether it was a 502, 503 or 504.
        temporary: bool,
    },
    /// A query that must return a row returned none.
    #[error("the clickhouse query returned no rows")]
    RowNotFound,
    /// The query or table name cannot be sent, for example because a `?` has no value.
    #[error("invalid clickhouse query: {0}")]
    InvalidQuery(String),
    /// The table or the result has other columns than the row type.
    #[error("the clickhouse columns do not fit the row type: {0}")]
    Columns(String),
    /// A row does not fit its type. The row type probably does not match the columns.
    #[error("a clickhouse row does not match its type: {0}")]
    Row(String),
    /// The [`Inserter`](crate::clickhouse::Inserter) is closed, or had to stop
    /// before these rows were stored.
    #[error("the clickhouse inserter is closed")]
    Closed,
}

impl ClickHouseError {
    /// Whether trying again later may work. For an insert, see
    /// [avoiding duplicates](crate::clickhouse#avoiding-duplicates) first.
    pub fn is_temporary(&self) -> bool {
        match self {
            Self::Connection { .. } | Self::Timeout { .. } => true,
            Self::Server { code, .. } => RETRYABLE.contains(code) || TEMPORARY.contains(code),
            Self::UnexpectedAnswer { temporary, .. } => *temporary,
            _ => false,
        }
    }

    /// Whether a read should be tried on the next server at once.
    pub(super) fn is_retryable(&self) -> bool {
        match self {
            Self::Connection { .. } => true,
            Self::Server { code, .. } => RETRYABLE.contains(code),
            Self::UnexpectedAnswer { temporary, .. } => *temporary,
            _ => false,
        }
    }

    pub(super) fn new(error: Error, address: &str, query_id: &str, seconds: u64) -> Self {
        let address = address.to_owned();
        match error {
            Error::BadResponse(ref message) if let Some(reason) = refused_columns(message) => {
                Self::Columns(reason.to_owned())
            }
            Error::BadResponse(message) => match parse(&message) {
                Some((code, name)) => Self::Server {
                    code,
                    name: name.to_owned(),
                    query_id: query_id.to_owned(),
                },
                None => {
                    let gateway = ["502 Bad Gateway", "503 Service", "504 Gateway"];
                    let temporary = gateway.iter().any(|text| message.contains(text));
                    Self::UnexpectedAnswer { address, temporary }
                }
            },
            Error::Network(error) => Self::Connection {
                address,
                message: root_cause(&*error),
            },
            Error::TimedOut => Self::Timeout {
                address,
                seconds,
                query_id: query_id.to_owned(),
            },
            Error::RowNotFound => Self::RowNotFound,
            Error::InvalidParams(error) => Self::InvalidQuery(error.to_string()),
            Error::SchemaMismatch(text) => Self::Columns(on_one_line(&text)),
            Error::InvalidColumnsHeader(error) => {
                let words: Vec<_> = error
                    .to_string()
                    .split_whitespace()
                    .map(str::to_owned)
                    .collect();
                Self::Columns(format!(
                    "the clickhouse crate cannot read a type: {}",
                    words.join(" ")
                ))
            }
            // The text may come from the row type's own code and quote a value.
            Error::Custom(_) => Self::Row("unexpected value".into()),
            Error::Decompression(_) => Self::Connection {
                address,
                message: "the answer is damaged".into(),
            },
            other => Self::Row(other.to_string()),
        }
    }
}

impl From<ClickHouseError> for crate::Error {
    fn from(error: ClickHouseError) -> Self {
        Self::from_service("clickhouse", &error, error.is_temporary())
    }
}

/// Why the server refused the columns that an insert announced, before it read any row. The
/// text names a column and its types, and never holds a value.
fn refused_columns(message: &str) -> Option<&str> {
    let (_, reason) = message.split_once("Code: 117. DB::Exception: ")?;
    let (reason, _) = reason.split_once(": (while reading header)")?;
    reason.starts_with("Type of '").then_some(reason)
}

/// The library explains a mismatch in a list over many lines, followed by all columns.
pub(super) fn on_one_line(text: &str) -> String {
    let text = text.split("\n####").next().unwrap_or_default();
    text.replace(
        "the following non-default columns are missing",
        "these columns have no DEFAULT and are missing",
    )
    .replace(":\n- ", ": ")
    .replace("\n- ", ", ")
}

/// The innermost cause, such as `Connection refused`. The outer ones only say that a
/// request failed.
fn root_cause(error: &(dyn std::error::Error + 'static)) -> String {
    let mut cause = error;
    while let Some(source) = cause.source() {
        cause = source;
    }
    cause.to_string()
}

/// The code and name in `Code: 60. DB::Exception: <message>. (UNKNOWN_TABLE) (version ...)`.
/// The name is searched from the end, since the message can hold any text.
fn parse(message: &str) -> Option<(u32, &str)> {
    let (code, _) = message.strip_prefix("Code: ")?.split_once('.')?;
    let code = code.parse().ok()?;
    let is_name = |name: &&str| {
        let part_of_name = |b: u8| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_';
        !name.is_empty() && name.bytes().all(part_of_name)
    };
    let name = message
        .rsplit_once(") (version ")
        .and_then(|(start, _)| start.rsplit_once('('))
        .map(|(_, name)| name)
        .filter(is_name);
    Some((code, name.unwrap_or("UNKNOWN")))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn from_text(message: &str) -> ClickHouseError {
        ClickHouseError::new(Error::BadResponse(message.into()), "ch:8123", "q1", 30)
    }

    #[test]
    fn only_the_code_and_name_are_kept() {
        for (message, code, name) in [
            (
                "Code: 60. DB::Exception: Table a.hunter2 does not exist. (UNKNOWN_TABLE) \
                 (version 25.8.33.6 (official build))",
                60,
                "UNKNOWN_TABLE",
            ),
            (
                "Code: 6. DB::Exception: Cannot parse '(FAKE) (version 1)'. \
                 (CANNOT_PARSE_TEXT) (version 25.8 (official build))",
                6,
                "CANNOT_PARSE_TEXT",
            ),
            (
                "Code: 7. DB::Exception: (hunter2) (version x)",
                7,
                "UNKNOWN",
            ),
            ("Code: 8. DB::Exception: cut off", 8, "UNKNOWN"),
        ] {
            let error = from_text(message);
            let expected = format!("clickhouse error {name} ({code}), query id q1");
            assert_eq!(error.to_string(), expected);
            assert!(!format!("{error:?}").contains("hunter2"));
        }
    }

    #[test]
    fn codes_decide_what_is_retried() {
        let server = |code| ClickHouseError::Server {
            code,
            name: String::new(),
            query_id: String::new(),
        };
        for (code, retryable, temporary) in [
            (202, true, true),
            (210, true, true),
            // Another try would add to the load.
            (241, false, true),
            (252, false, true),
            (159, false, true),
            // Syntax, unknown table, access.
            (62, false, false),
            (60, false, false),
            (497, false, false),
        ] {
            let error = server(code);
            assert_eq!(error.is_retryable(), retryable, "{code}");
            assert_eq!(error.is_temporary(), temporary, "{code}");
        }
    }

    #[test]
    fn answers_from_proxies_are_told_apart() {
        for (text, temporary) in [
            ("<html><h1>502 Bad Gateway</h1></html>", true),
            ("503 Service Unavailable", true),
            ("<html>Log in, hunter2</html>", false),
            ("", false),
        ] {
            let error = from_text(text);
            assert_eq!(error.is_retryable(), temporary, "{text}");
            assert!(matches!(error, ClickHouseError::UnexpectedAnswer { .. }));
            assert!(!format!("{error:?} {error}").contains("hunter2"));
        }
    }

    /// Rows are sent again after this error, so it must only stand for columns that were
    /// refused before any row was read.
    #[test]
    fn refused_columns_are_told_apart_from_refused_rows() {
        let end = "(INCORRECT_DATA) (version 25.8.33.6 (official build))";
        let columns = "Type of 'size' must be UInt64, not UInt32";
        let refused = format!(
            "Code: 117. DB::Exception: {columns}: (while reading header): While executing X. {end}"
        );
        assert_eq!(
            from_text(&refused),
            ClickHouseError::Columns(columns.into())
        );
        for row in [
            "Cannot parse 'hunter2: (while reading header)': (at row 5)",
            "Type of 'hunter2' must be: (at row 5)",
        ] {
            let error = from_text(&format!("Code: 117. DB::Exception: {row}. {end}"));
            assert!(matches!(error, ClickHouseError::Server { code: 117, .. }));
            assert!(!format!("{error:?}").contains("hunter2"));
        }
    }
}
