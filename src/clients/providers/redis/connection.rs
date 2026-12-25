//! One connection to Redis for all clones, which is opened again when it breaks.

use std::{
    io,
    sync::Arc,
    time::{Duration, Instant},
};

use futures::FutureExt;
use redis::{
    AsyncConnectionConfig, Client, Cmd, Pipeline, RedisFuture, RedisResult, ServerError,
    ServerErrorKind, Value,
    aio::{ConnectionLike, MultiplexedConnection},
};
use tokio::sync::Mutex;

/// Limit on one attempt to connect and log in.
pub(super) const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
/// Limit on waiting for the reply to a command.
pub(super) const RESPONSE_TIMEOUT: Duration = Duration::from_secs(5);

/// A Redis connection shared by all clones, for use with the `redis` crate.
///
/// After any I/O error or timeout, the next command opens a new connection. The same happens
/// after the server refused a write because it is now a replica. A command fails if Redis takes
/// over 3 seconds to connect or 5 seconds to reply, so blocking commands need a shorter limit of
/// their own. They also hold up every other user of the connection.
// The `redis` crate's own `ConnectionManager` keeps a connection that times out, so after
// a silent network failure it would never recover. That is still so in version 1.8. The limits
// are ours for the same reason: those of the crate, 1 second to connect and half a second to
// reply, would end calls that a busy server still answers.
#[derive(Clone)]
pub struct RedisConnection(Arc<Shared>);

struct Shared {
    client: Client,
    connect_timeout: Duration,
    response_timeout: Duration,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    connection: Option<MultiplexedConnection>,
    /// Counts connections, so that a late error cannot discard a newer one.
    generation: u64,
    failure: Option<Failure>,
}

/// The last failed attempt, for callers that were waiting on it. Without this, each of
/// them would make its own attempt in turn.
struct Failure {
    at: Instant,
    kind: io::ErrorKind,
    text: String,
}

impl RedisConnection {
    pub(super) fn new(client: Client) -> Self {
        Self::with_limits(client, CONNECT_TIMEOUT, RESPONSE_TIMEOUT)
    }

    pub(super) fn with_limits(client: Client, connect: Duration, response: Duration) -> Self {
        Self(Arc::new(Shared {
            client,
            connect_timeout: connect,
            response_timeout: response,
            state: Mutex::default(),
        }))
    }

    /// Connect if there is no connection.
    pub(super) async fn open(&self) -> RedisResult<()> {
        self.current().await.map(|_| ())
    }

    async fn current(&self) -> RedisResult<(u64, MultiplexedConnection)> {
        let asked = Instant::now();
        let mut state = self.0.state.lock().await;
        if let Some(connection) = &state.connection {
            return Ok((state.generation, connection.clone()));
        }
        if let Some(failure) = state.failure.as_ref().filter(|failure| failure.at >= asked) {
            return Err(io::Error::new(failure.kind, failure.text.clone()).into());
        }

        let config = AsyncConnectionConfig::new()
            .set_connection_timeout(Some(self.0.connect_timeout))
            .set_response_timeout(Some(self.0.response_timeout));
        match self
            .0
            .client
            .get_multiplexed_async_connection_with_config(&config)
            .await
        {
            Ok(connection) => {
                if state.generation > 0 {
                    tracing::info!("redis reconnected");
                }
                state.generation += 1;
                state.failure = None;
                state.connection = Some(connection.clone());
                Ok((state.generation, connection))
            }
            Err(error) => {
                if error.is_io_error() {
                    let kind = if error.is_timeout() {
                        io::ErrorKind::TimedOut
                    } else if error.is_connection_refusal() {
                        io::ErrorKind::ConnectionRefused
                    } else {
                        io::ErrorKind::Other
                    };
                    let text = error.to_string();
                    state.failure = Some(Failure {
                        at: Instant::now(),
                        kind,
                        text,
                    });
                }
                Err(error)
            }
        }
    }

    /// Drop the connection, unless a newer one has already replaced it.
    async fn discard(&self, generation: u64) {
        let mut state = self.0.state.lock().await;
        if state.generation == generation {
            state.connection = None;
        }
    }
}

/// Whether the connection is of no more use after this error.
fn is_lost(error: &redis::RedisError) -> bool {
    // A transaction is an error of its own, which holds those of its commands.
    let refusals = error.clone().into_server_errors();
    error.is_io_error()
        || error.is_unrecoverable_error()
        || refusals.is_some_and(|all| all.iter().any(|(_, refusal)| is_demoted(refusal)))
}

/// Whether a write was refused. For the `redis` crate, a refusal is a reply like any other until
/// the reply is turned into the type that the caller wants.
fn refuses_writes(reply: &Value) -> bool {
    match reply {
        Value::ServerError(refusal) => is_demoted(refusal),
        // What the commands of a transaction gave.
        Value::Array(replies) => replies.iter().any(refuses_writes),
        _ => false,
    }
}

/// After a failover the old server stays reachable and refuses every write. Connecting again
/// finds the new one.
fn is_demoted(refusal: &ServerError) -> bool {
    refusal.kind() == Some(ServerErrorKind::ReadOnly)
        // `EXEC` has a code of its own, and so has a script before Redis 7. Their text names it.
        || refusal.details().is_some_and(|text| text.contains("READONLY "))
}

impl ConnectionLike for RedisConnection {
    fn req_packed_command<'a>(&'a mut self, command: &'a Cmd) -> RedisFuture<'a, Value> {
        async move {
            let (generation, mut connection) = self.current().await?;
            let result = connection.req_packed_command(command).await;
            if result.as_ref().map_or_else(is_lost, refuses_writes) {
                self.discard(generation).await;
            }
            result
        }
        .boxed()
    }

    fn req_packed_commands<'a>(
        &'a mut self,
        pipeline: &'a Pipeline,
        offset: usize,
        count: usize,
    ) -> RedisFuture<'a, Vec<Value>> {
        async move {
            let (generation, mut connection) = self.current().await?;
            let result = connection
                .req_packed_commands(pipeline, offset, count)
                .await;
            let refused = |replies: &Vec<Value>| replies.iter().any(refuses_writes);
            if result.as_ref().map_or_else(is_lost, refused) {
                self.discard(generation).await;
            }
            result
        }
        .boxed()
    }

    fn get_db(&self) -> i64 {
        self.0.client.get_connection_info().redis_settings().db()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU32, Ordering};

    use futures::future::join_all;
    use redis::{AsyncCommands, Script, pipe};
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
    use tokio::net::{TcpListener, TcpStream};

    use super::*;

    /// Without this, each of them would wait for its own time limit in turn.
    #[tokio::test]
    async fn callers_that_wait_for_a_silent_server_share_one_attempt() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("redis://{}", listener.local_addr().unwrap());
        let attempts = Arc::new(AtomicU32::new(0));
        let accepted = Arc::clone(&attempts);
        tokio::spawn(async move {
            let mut held = Vec::new();
            while let Ok((stream, _)) = listener.accept().await {
                accepted.fetch_add(1, Ordering::SeqCst);
                held.push(stream);
            }
        });
        let limit = Duration::from_millis(300);
        let client = Client::open(url).unwrap();
        let connection = RedisConnection::with_limits(client, limit, limit);

        for round in 1..=2 {
            for result in join_all((0..20).map(|_| connection.open())).await {
                assert!(result.unwrap_err().is_io_error());
            }
            assert_eq!(attempts.load(Ordering::SeqCst), round);
        }
    }

    /// Redis itself answered with these texts, in version 7.4.
    const READ_ONLY: &str = "-READONLY You can't write against a read only replica.\r\n";
    const ABORTED: &str = "-EXECABORT Transaction discarded because of previous errors.\r\n";
    const ABORTED_LATE: &str = "-EXECABORT Transaction discarded because of: \
        READONLY You can't write against a read only replica.\r\n";
    const WRONG_TYPE: &str =
        "-WRONGTYPE Operation against a key holding the wrong kind of value\r\n";

    /// A server that has become a replica and closes nothing. Whoever connects again reaches the
    /// new primary. Also returns how many connections there were.
    async fn after_a_failover() -> (RedisConnection, Arc<AtomicU32>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("redis://{}", listener.local_addr().unwrap());
        let connections = Arc::new(AtomicU32::new(0));
        let accepted = Arc::clone(&connections);
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let is_primary = accepted.fetch_add(1, Ordering::SeqCst) > 0;
                tokio::spawn(serve(stream, is_primary));
            }
        });
        let connection = RedisConnection::new(Client::open(url).unwrap());
        (connection, connections)
    }

    async fn serve(stream: TcpStream, is_primary: bool) {
        let mut stream = BufReader::new(stream);
        // The replies that `EXEC` will give, or its refusal.
        let mut transaction: Option<(Vec<&str>, Option<&str>)> = None;
        while let Some(command) = next_command(&mut stream).await {
            let reply = match command.as_str() {
                "SET" | "EVALSHA" if !is_primary => READ_ONLY,
                "INCRBY" => WRONG_TYPE,
                _ => "+OK\r\n",
            };
            let reply = match (command.as_str(), &mut transaction) {
                ("MULTI", _) => {
                    transaction = Some((Vec::new(), None));
                    reply.to_owned()
                }
                ("EXEC", _) => match transaction.take().unwrap() {
                    (_, Some(refusal)) => refusal.to_owned(),
                    (replies, None) => format!("*{}\r\n{}", replies.len(), replies.concat()),
                },
                // Redis does not know yet what a script will do.
                ("SET", Some((_, refusal))) if !is_primary => {
                    *refusal = Some(ABORTED);
                    reply.to_owned()
                }
                // As if the server became a replica right after it.
                ("DEL", Some((_, refusal))) if !is_primary => {
                    *refusal = Some(ABORTED_LATE);
                    "+QUEUED\r\n".to_owned()
                }
                (_, Some((replies, _))) => {
                    replies.push(reply);
                    "+QUEUED\r\n".to_owned()
                }
                (_, None) => reply.to_owned(),
            };
            stream.write_all(reply.as_bytes()).await.unwrap();
        }
    }

    /// The name of the next command, or `None` at the end.
    async fn next_command(stream: &mut BufReader<TcpStream>) -> Option<String> {
        let mut name = None;
        for _ in 0..next_number(stream).await? {
            let mut part = vec![0; next_number(stream).await? + 2];
            stream.read_exact(&mut part).await.ok()?;
            name = name.or(String::from_utf8(part).ok());
        }
        name.map(|name| name.trim_end().to_owned())
    }

    /// The number in a line such as `*3` or `$5`.
    async fn next_number(stream: &mut BufReader<TcpStream>) -> Option<usize> {
        let mut line = String::new();
        stream.read_line(&mut line).await.ok()?;
        line.get(1..)?.trim_end().parse().ok()
    }

    async fn write(way: &str, connection: &mut RedisConnection) -> RedisResult<()> {
        let script = Script::new("return redis.call('SET', KEYS[1], 1)");
        match way {
            "command" => connection.set("a", 1).await,
            "script" => script.key("a").invoke_async(connection).await,
            "pipeline" => pipe().get("a").set("a", 1).query_async(connection).await,
            "transaction" => {
                let mut pipe = pipe();
                pipe.atomic().get("a").set("a", 1);
                pipe.query_async(connection).await
            }
            "transaction from before" => pipe().atomic().del("a").query_async(connection).await,
            "script in a transaction" => {
                let mut pipe = pipe();
                pipe.atomic().get("a").invoke_script(&script.key("a"));
                pipe.query_async(connection).await
            }
            _ => unreachable!("{way}"),
        }
    }

    #[tokio::test]
    async fn the_command_after_a_refused_write_reaches_the_new_primary() {
        let mut stuck = Vec::new();
        for way in [
            "command",
            "script",
            "pipeline",
            "transaction",
            "transaction from before",
            "script in a transaction",
        ] {
            let (mut connection, connections) = after_a_failover().await;
            write(way, &mut connection).await.unwrap_err();
            let second = write(way, &mut connection).await;
            if second.is_err() || connections.load(Ordering::SeqCst) != 2 {
                stuck.push((way, second));
            }
        }
        assert!(stuck.is_empty(), "{stuck:?}");
    }

    /// Before version 7, Redis put what stopped a script into a text of its own.
    #[test]
    fn a_script_that_an_older_server_refused_is_recognised() {
        let refuses = |reply: &str| {
            let reply = redis::parse_redis_value(reply.as_bytes()).unwrap();
            refuses_writes(&reply)
        };
        let script = "-ERR Error running script (call to f_1): @user_script:1: ";
        assert!(refuses(&format!("{script}{READ_ONLY}")));
        assert!(!refuses(&format!("{script}{WRONG_TYPE}")));
    }

    /// Only the first refusal may drop the connection: the others come from the old one.
    #[tokio::test]
    async fn writes_that_are_refused_together_share_one_new_connection() {
        let (connection, connections) = after_a_failover().await;
        let writes = (0..20).map(|_| async {
            let mut connection = connection.clone();
            let _ = write("command", &mut connection).await;
            write("command", &mut connection).await
        });
        for second in join_all(writes).await {
            second.unwrap();
        }
        assert_eq!(connections.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn reads_and_other_refusals_keep_the_connection() {
        let (mut connection, connections) = after_a_failover().await;
        for _ in 0..3 {
            connection.get::<_, ()>("a").await.unwrap();
            connection.incr::<_, _, ()>("a", 1).await.unwrap_err();
            for atomic in [false, true] {
                let mut pipe = pipe();
                if atomic {
                    pipe.atomic();
                }
                pipe.get("a").incr("a", 1);
                pipe.query_async::<()>(&mut connection).await.unwrap_err();
            }
        }
        assert_eq!(connections.load(Ordering::SeqCst), 1);
    }
}
