//! Scripts for callers that wait less long than the connection does.

use std::time::Duration;

use redis::{FromRedisValue, ScriptInvocation};
use tokio::time::timeout;

use crate::clients::providers::redis::{Redis, RedisError};

impl Redis {
    /// Run a script and wait at most `limit` for its answer. After that it may still run.
    pub(crate) async fn run_script<T>(
        &self,
        operation: &'static str,
        script: ScriptInvocation<'static>,
        limit: Duration,
    ) -> Result<T, RedisError>
    where
        T: FromRedisValue + Send + 'static,
    {
        let mut connection = self.connection();
        // On its own task: the connection replaces itself only once it has seen a command time
        // out, which takes longer than these callers should wait.
        let call = tokio::spawn(async move { script.invoke_async::<T>(&mut connection).await });
        let (message, temporary) = match timeout(limit, call).await {
            Ok(Ok(answer)) => return answer.map_err(RedisError::command(operation)),
            Ok(Err(error)) => (error.to_string(), false),
            Err(_) => (format!("no answer within {limit:?}"), true),
        };
        Err(RedisError::Command {
            operation,
            message,
            temporary,
        })
    }
}

#[cfg(test)]
mod tests {
    use redis::Script;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    use tokio::time::Instant;

    use super::*;

    const LIMIT: Duration = Duration::from_secs(1);

    /// Ask a server for a number that gives this reply to every script, or none at all.
    async fn number_from(reply: &'static str) -> RedisError {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("redis://{}", listener.local_addr().unwrap());
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buffer = [0; 1024];
            while let Ok(length @ 1..) = socket.read(&mut buffer).await {
                let text = String::from_utf8_lossy(&buffer[..length]);
                // Each command starts with its number of parts.
                let commands = text.lines().filter(|line| line.starts_with('*')).count();
                let replies = match text.contains("EVALSHA") {
                    true => reply.to_owned(),
                    false => "+OK\r\n".repeat(commands),
                };
                socket.write_all(replies.as_bytes()).await.unwrap();
            }
        });
        let redis = Redis::from_client(redis::Client::open(url).unwrap());
        redis.connection().open().await.unwrap();
        let script = Box::leak(Box::new(Script::new("return 1"))).prepare_invoke();
        let answer = redis.run_script::<u64>("count", script, LIMIT).await;
        answer.unwrap_err()
    }

    #[tokio::test]
    async fn a_reply_of_another_type_is_not_quoted() {
        let error = number_from("$7\r\nhunter2\r\n").await;
        let text = format!("{error} {error:?}");
        assert!(text.contains("unexpected type"), "{text}");
        assert!(!text.contains("hunter2"), "{text}");
        assert!(!error.is_temporary(), "{text}");
    }

    #[tokio::test]
    async fn what_may_work_later_is_temporary() {
        for refused in [
            "-READONLY You can't write against a read only replica.\r\n",
            // While a cluster chooses a new primary.
            "-CLUSTERDOWN The cluster is down\r\n",
        ] {
            assert!(number_from(refused).await.is_temporary(), "{refused}");
        }

        let started = Instant::now();
        let error = number_from("").await;
        assert!(error.is_temporary(), "{error:?}");
        assert_eq!(error.to_string(), "redis count failed: no answer within 1s");
        // The connection itself waits for 5 seconds.
        assert!(started.elapsed() < Duration::from_secs(4), "{error}");
    }
}
