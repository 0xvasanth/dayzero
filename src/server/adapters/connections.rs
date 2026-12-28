//! Accepts connections and answers their requests, until the app stops.

use std::convert::Infallible;
use std::io;
use std::net::SocketAddr;
use std::pin::pin;
use std::time::Duration;

use bytes::Bytes;
use http::{Request, Response};
use hyper::body::Incoming;
use hyper::server::conn::http1;
use hyper::upgrade::OnUpgrade;
use hyper_util::rt::{TokioIo, TokioTimer};
use hyper_util::service::TowerToHyperService;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;
use tokio::task::{JoinError, JoinSet};
use tokio::time::{sleep, timeout, timeout_at};
use tower::{Service, ServiceExt};

use crate::runtime::Shutdown;
use crate::server::adapters::request_body::RequestBody;
use crate::server::routes::{Body, BoxError, Io, Peer, Upgrade, is_websocket};

/// Pause after a failed accept, such as when out of file descriptors.
const ACCEPT_RETRY: Duration = Duration::from_millis(200);
/// How long to wait for aborted requests to be dropped. They normally go at once; only a
/// handler that is blocking its thread does not.
const ABORT_WAIT: Duration = Duration::from_secs(1);

/// Answer requests with `service` until shutdown is triggered, then finish the open ones.
///
/// 1. For the drain delay, requests are still accepted, so that a load balancer has time
///    to see readiness turn off.
/// 2. The listener is closed. Idle connections are closed, and requests in flight get the
///    grace period to finish. What is left is then dropped, including its handler.
///
/// An error is returned only if the listener can no longer accept. It triggers shutdown and
/// skips step 1. Failures that can pass, such as running out of file descriptors, are logged
/// and retried.
///
/// A connection is closed when it goes `header_timeout` without completing the headers of
/// its next request, which includes the idle time before it. This stops clients that connect
/// and send nothing. It never applies while a request is being handled.
///
/// Only HTTP/1.1 is served. Terminate HTTP/2 in front of the app. Dropping the returned
/// future drops all requests.
pub(super) async fn serve<S, B>(
    mut listener: impl Accept,
    service: S,
    shutdown: &Shutdown,
    header_timeout: Duration,
) -> io::Result<()>
where
    S: Service<Request<Body>, Response = Response<B>, Error = Infallible>,
    S: Clone + Send + 'static,
    S::Future: Send,
    B: http_body::Body<Data = Bytes, Error: Into<BoxError>> + Send + 'static,
{
    let mut http = http1::Builder::new();
    http.timer(TokioTimer::new())
        .header_read_timeout(header_timeout);
    let closing = watch::Sender::new(false);
    let mut connections = JoinSet::new();
    let mut stop = pin!(drained(shutdown));
    let result = loop {
        tokio::select! {
            biased;
            () = &mut stop => break Ok(()),
            Some(ended) = connections.join_next() => log_panic(ended),
            accepted = accept(&mut listener) => match accepted {
                Ok((stream, peer)) => {
                    let closing = closing.subscribe();
                    let connection = connection(http.clone(), stream, peer, service.clone(), closing);
                    connections.spawn(connection);
                }
                Err(error) => {
                    tracing::error!(%error, "listener failed, shutting down");
                    break Err(error);
                }
            },
        }
    };
    shutdown.trigger();
    drop(listener);
    closing.send_replace(true);
    finish(connections, shutdown).await;
    result
}

/// Wait for shutdown and then for the drain delay, in which requests are still accepted.
async fn drained(shutdown: &Shutdown) {
    shutdown.triggered().await;
    sleep(shutdown.timings().drain_delay).await;
}

/// Offer the connection to a handler of dayzero that opens a WebSocket. One that is written directly
/// in a framework still finds it where Hyper has put it. Whoever asks first gets it.
fn offer_connection<B>(mut request: Request<B>) -> Request<B> {
    if is_websocket(request.headers()) {
        let native = request.extensions().get::<OnUpgrade>().cloned();
        let io = hyper::upgrade::on(&mut request);
        if let Some(native) = native {
            request.extensions_mut().insert(native);
        }
        request.extensions_mut().insert(Upgrade::new(async move {
            let io = io.await.map_err(io::Error::other)?;
            Ok(Box::new(TokioIo::new(io)) as Io)
        }));
    }
    request
}

/// Wait for the requests in flight, and drop what is left at the end of the grace period.
async fn finish(mut connections: JoinSet<()>, shutdown: &Shutdown) {
    tracing::info!(
        connections = connections.len(),
        "stopped accepting requests"
    );
    let all = async {
        while let Some(ended) = connections.join_next().await {
            log_panic(ended);
        }
    };
    // Shared with the background tasks, which `run_cleanup` waits for.
    if timeout_at(shutdown.grace_deadline(), all).await.is_ok() {
        return;
    }
    tracing::warn!(
        connections = connections.len(),
        grace_period = ?shutdown.timings().grace_period,
        "requests did not finish in time, dropping them"
    );
    if timeout(ABORT_WAIT, connections.shutdown()).await.is_err() {
        tracing::error!("a request is blocking its thread and could not be dropped");
    }
}

/// Where connections come from. A trait so that tests can make accepting fail.
pub(super) trait Accept {
    fn accept(&mut self) -> impl Future<Output = io::Result<(TcpStream, SocketAddr)>> + Send;
}

impl Accept for TcpListener {
    async fn accept(&mut self) -> io::Result<(TcpStream, SocketAddr)> {
        TcpListener::accept(self).await
    }
}

/// Accept the next connection, retrying errors that can pass.
async fn accept(listener: &mut impl Accept) -> io::Result<(TcpStream, SocketAddr)> {
    use io::ErrorKind::{ConnectionAborted, ConnectionRefused, ConnectionReset, InvalidInput};
    loop {
        match listener.accept().await {
            Ok(accepted) => return Ok(accepted),
            Err(error) => match error.kind() {
                // The client went away before it was accepted.
                ConnectionAborted | ConnectionRefused | ConnectionReset => {}
                // The socket is not listening, and never will be again.
                InvalidInput => return Err(error),
                _ => {
                    tracing::error!(%error, "could not accept a connection, retrying");
                    sleep(ACCEPT_RETRY).await;
                }
            },
        }
    }
}

/// Serve one connection. Its requests run inside this future, so dropping it drops them.
async fn connection<S, B>(
    http: http1::Builder,
    stream: TcpStream,
    peer: SocketAddr,
    service: S,
    mut closing: watch::Receiver<bool>,
) where
    S: Service<Request<Body>, Response = Response<B>, Error = Infallible>,
    S: Clone + Send + 'static,
    S::Future: Send,
    B: http_body::Body<Data = Bytes, Error: Into<BoxError>> + Send + 'static,
{
    let service = service.map_request(move |mut request: Request<Incoming>| {
        request.extensions_mut().insert(Peer(peer));
        offer_connection(RequestBody::of(request)).map(Body::new)
    });
    let mut connection = pin!(
        http.serve_connection(TokioIo::new(stream), TowerToHyperService::new(service))
            .with_upgrades()
    );
    let closing = async move {
        let _ = closing.wait_for(|closing| *closing).await;
    };
    let result = tokio::select! {
        result = connection.as_mut() => result,
        () = closing => {
            // Closes the connection now if it is idle, otherwise after the current response.
            connection.as_mut().graceful_shutdown();
            connection.await
        }
    };
    if let Err(error) = result {
        // Usually a client that disconnected or sent something malformed.
        tracing::debug!(%error, %peer, "connection ended with an error");
    }
}

fn log_panic(ended: Result<(), JoinError>) {
    if let Err(error) = ended {
        tracing::error!(%error, "connection task failed");
    }
}

#[cfg(test)]
mod tests {
    use std::{
        collections::VecDeque,
        sync::{Arc, Mutex},
    };

    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        sync::Notify,
    };

    use crate::clients::Clients;
    use crate::runtime::ShutdownTimings;
    use crate::server::routes::{Access, Routes};

    use super::*;

    const LIMIT: Duration = Duration::from_secs(10);

    /// Fails with each queued error in turn, with `None` standing for a real accept.
    struct Flaky {
        listener: TcpListener,
        script: VecDeque<Option<io::ErrorKind>>,
        /// Holds back the errors after the real accept until a request is running.
        started: Arc<Notify>,
    }

    impl Accept for Flaky {
        async fn accept(&mut self) -> io::Result<(TcpStream, SocketAddr)> {
            match self
                .script
                .front()
                .copied()
                .expect("accept called after a fatal error")
            {
                None => {
                    let accepted = self.listener.accept().await;
                    self.script.pop_front();
                    accepted
                }
                Some(kind) => {
                    if kind == io::ErrorKind::InvalidInput {
                        self.started.notified().await;
                    }
                    self.script.pop_front();
                    Err(kind.into())
                }
            }
        }
    }

    #[tokio::test]
    async fn passing_errors_are_retried_and_a_fatal_one_still_finishes_requests() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let started = Arc::new(Notify::new());
        let events = Arc::new(Mutex::new(Vec::new()));
        let shutdown = Shutdown::new(ShutdownTimings {
            // Would exceed the limit below if it were not skipped.
            drain_delay: Duration::from_secs(60),
            ..Default::default()
        });
        let (log, running, trigger) = (Arc::clone(&events), Arc::clone(&started), shutdown.clone());
        let handler = move || {
            let running = running.clone();
            let trigger = trigger.clone();
            let log = log.clone();
            async move {
                running.notify_one();
                // Set by the server error, so the request is still in flight after it.
                trigger.triggered().await;
                log.lock().unwrap().push("request");
                "done"
            }
        };
        let service = Routes::new("/")
            .get("/", handler, Access::Public)
            .connect(&Clients::default())
            .unwrap();
        let script = [
            Some(io::ErrorKind::ConnectionAborted),
            Some(io::ErrorKind::Other),
            None,
            Some(io::ErrorKind::InvalidInput),
        ];
        let flaky = Flaky {
            listener,
            script: script.into(),
            started,
        };
        let server = async move { serve(flaky, service, &shutdown, LIMIT).await };
        let server = tokio::spawn(server);

        let mut client = TcpStream::connect(addr).await.unwrap();
        client
            .write_all(b"GET / HTTP/1.1\r\nhost: test\r\n\r\n")
            .await
            .unwrap();
        let error = timeout(LIMIT, server).await.unwrap().unwrap().unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        let mut response = String::new();
        client.read_to_string(&mut response).await.unwrap();
        assert!(response.ends_with("done"), "{response}");
        assert_eq!(*events.lock().unwrap(), ["request"]);
    }
}
