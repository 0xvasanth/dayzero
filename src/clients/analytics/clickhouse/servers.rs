//! Which server is in use, and moving on when it fails.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use ::clickhouse::Client;
use ::clickhouse::error::Error;
use futures::{StreamExt, stream::FuturesUnordered};
use tokio::time::{sleep, timeout};
use uuid::Uuid;

use crate::clients::analytics::clickhouse::ClickHouseError;

pub(super) struct Servers {
    list: Vec<Server>,
    /// Index of the server in use.
    current: AtomicUsize,
    connect_timeout: Duration,
}

pub(super) struct Server {
    /// Host and port.
    pub(super) address: String,
    pub(super) client: Client,
}

/// One request: which server, the client to build it with, and its ID.
pub(super) struct Request<'a> {
    index: usize,
    pub(super) server: &'a Server,
    pub(super) client: Client,
    pub(super) query_id: String,
}

impl Request<'_> {
    pub(super) fn error(&self, error: Error, limit: Duration) -> ClickHouseError {
        ClickHouseError::new(error, &self.server.address, &self.query_id, limit.as_secs())
    }

    pub(super) fn timeout(&self, limit: Duration) -> ClickHouseError {
        self.error(Error::TimedOut, limit)
    }
}

impl Servers {
    /// `urls` must have passed the check of the settings, so there is at least one.
    pub(super) fn new(client: &Client, urls: &[String], connect_timeout: Duration) -> Self {
        let server = |url: &String| Server {
            address: address(url).to_owned(),
            client: client.clone().with_url(url),
        };
        Self {
            list: urls.iter().map(server).collect(),
            current: AtomicUsize::new(0),
            connect_timeout,
        }
    }

    pub(super) fn count(&self) -> usize {
        self.list.len()
    }

    pub(super) fn current(&self) -> usize {
        self.current.load(Ordering::Relaxed)
    }

    pub(super) fn server(&self, index: usize) -> &Server {
        &self.list[index % self.list.len()]
    }

    /// Prepare a request to a server. An index past the last one starts over at the first.
    pub(super) fn request(&self, index: usize) -> Request<'_> {
        let index = index % self.list.len();
        let server = self.server(index);
        let query_id = Uuid::new_v4().to_string();
        Request {
            index,
            server,
            client: server.client.clone().with_setting("query_id", &query_id),
            query_id,
        }
    }

    /// Use the next server from now on, unless another caller has already moved on.
    pub(super) fn leave(&self, request: &Request<'_>) {
        let index = request.index;
        let next = (index + 1) % self.list.len();
        let moved =
            self.current
                .compare_exchange(index, next, Ordering::Relaxed, Ordering::Relaxed);
        if moved.is_ok() && next != index {
            let (from, to) = (&self.server(index).address, &self.server(next).address);
            tracing::warn!(from, to, "switching to another clickhouse server");
        }
    }

    /// Ask every server at once, and use the first one that answers. If none does, a lasting
    /// error is preferred over a temporary one, since waiting does not fix it.
    pub(super) async fn find(&self) -> Result<(), ClickHouseError> {
        let index = self.first_to_answer().await?;
        self.current.store(index, Ordering::Relaxed);
        Ok(())
    }

    /// The index of the first server that answers.
    pub(super) async fn first_to_answer(&self) -> Result<usize, ClickHouseError> {
        let servers = self.list.iter().enumerate();
        let mut answers: FuturesUnordered<_> = servers
            .map(|(index, server)| async move { self.ask(server).await.map(|()| index) })
            .collect();
        let mut worst = ClickHouseError::InvalidConfig("urls must name a server".into());
        let mut first = true;
        while let Some(answer) = answers.next().await {
            match answer {
                Ok(index) => return Ok(index),
                Err(error) if first || !error.is_temporary() => worst = error,
                Err(_) => {}
            }
            first = false;
        }
        Err(worst)
    }

    /// How long [`watch`](Self::watch) takes to notice a server that never answers.
    pub(super) fn time_to_notice(&self) -> Duration {
        self.connect_timeout * 2
    }

    /// Returns once `server` stops answering. Tells a dead server from a slow query.
    pub(super) async fn watch(&self, server: &Server) -> ClickHouseError {
        loop {
            sleep(self.connect_timeout).await;
            let answer = self.ask(server).await;
            if let Err(error @ ClickHouseError::Connection { .. }) = answer {
                return error;
            }
        }
    }

    /// Run `SELECT 1` on one server.
    async fn ask(&self, server: &Server) -> Result<(), ClickHouseError> {
        let limit = self.connect_timeout;
        let ask = server.client.query("SELECT 1").fetch_one::<u8>();
        match timeout(limit, ask).await {
            Ok(Ok(_)) => Ok(()),
            Ok(Err(error)) => Err(ClickHouseError::new(
                error,
                &server.address,
                "",
                limit.as_secs(),
            )),
            Err(_) => Err(ClickHouseError::Connection {
                address: server.address.clone(),
                message: "no answer".into(),
            }),
        }
    }
}

/// The host and port of a URL.
fn address(url: &str) -> &str {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    rest.split('/').next().unwrap_or_default()
}
