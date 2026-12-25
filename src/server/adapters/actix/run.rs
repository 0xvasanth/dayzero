//! Starts Actix's server, and stops it with the same promises as the one for Axum.

use std::convert::Infallible;
use std::io;
use std::rc::Rc;
use std::sync::Arc;

use actix_web::middleware::from_fn;
use actix_web::{App, HttpServer, dev};
use tokio::sync::mpsc;
use tokio::time::{timeout, timeout_at};

use crate::clients::Clients;
use crate::runtime::Shutdown;
use crate::server::adapters::actix::native::{self as groups, Group, Groups};
use crate::server::adapters::actix::service::service;
use crate::server::adapters::actix::{Actix, home};
use crate::server::adapters::connections::{ABORT_WAIT, drained};
use crate::server::adapters::{Server, Serving, native};
use crate::server::routes::{Needs, Service};
use crate::{Error, Result};

impl Server for Actix {
    const NAME: &'static str = "Actix";

    fn needs(&self) -> Needs {
        native::needs(&self.native)
    }

    async fn prepare(mut self, service: &Service, clients: &Clients) -> Result<Self> {
        self.built = Some(self.build(service, clients).await?);
        Ok(self)
    }

    async fn serve(mut self, app: Serving) -> Result<()> {
        let list = match self.built.take() {
            Some(list) => list,
            None => tokio::select! {
                biased;
                list = self.build(&app.service, &app.clients) => list?,
                // The app's own functions build these routes, and may wait for something.
                () = app.shutdown.triggered() => return Ok(()),
            },
        };
        // Every connection keeps a sender, so the channel ends when the last one is gone.
        let (open, closed) = mpsc::channel(1);
        let shutdown = app.shutdown.clone();
        let server = start(app, list, open);
        let server = server.map_err(|error| Error::from_service("server", &error, false))?;
        run(server, closed, &shutdown)
            .await
            .map_err(|error| Error::from_service("server", &error, false))
    }
}

impl Actix {
    async fn build(&self, service: &Service, clients: &Clients) -> Result<Arc<[Group]>> {
        let mut list = Vec::new();
        for (access, configure) in native::build(&self.native, clients).await? {
            list.push(Group {
                around: native::around(service, access)?,
                configure,
            });
        }
        let list = list.into();
        groups::check(&list, service.paths()).await?;
        Ok(list)
    }
}

fn start(
    app: Serving,
    list: Arc<[Group]>,
    open: mpsc::Sender<Infallible>,
) -> io::Result<dev::Server> {
    let header_timeout = app.config.header_timeout();
    // Longer than the grace period, which `run` watches to the millisecond.
    let give_up = app.shutdown.timings().grace_period.as_secs();
    let give_up = give_up.saturating_add(1);
    let routes = app.service;
    let server = HttpServer::new(move || {
        let home = home::set(routes.home());
        let groups = Rc::new(Groups::new(Arc::clone(&list), routes.clone(), home));
        let scopes = groups.scopes();
        let has_groups = !scopes.is_empty();
        App::new()
            .app_data(open.clone())
            .configure(|app| {
                for scope in scopes {
                    app.service(scope);
                }
            })
            .default_service(service(&routes))
            .wrap(from_fn(move |request, next| {
                let groups = Rc::clone(&groups);
                async move {
                    match has_groups {
                        true => groups.layer(request, next).await,
                        false => next.call(request).await,
                    }
                }
            }))
    });
    let server = server
        .disable_signals()
        .shutdown_timeout(give_up)
        .keep_alive(header_timeout)
        .client_request_timeout(header_timeout)
        // A handler stops when its client leaves.
        .h1_allow_half_closed(false)
        .listen(app.listener.into_std()?)?;
    Ok(server.run())
}

/// The stages are those of `connections::serve`.
async fn run(
    mut server: dev::Server,
    mut closed: mpsc::Receiver<Infallible>,
    shutdown: &Shutdown,
) -> io::Result<()> {
    let handle = server.handle();
    let mut result = tokio::select! {
        ended = &mut server => {
            tracing::error!("the server ended by itself, shutting down");
            Some(ended)
        }
        () = drained(shutdown) => None,
    };
    shutdown.trigger();
    if result.is_none() {
        tracing::info!("stopped accepting requests");
        drop(handle.stop(true));
        result = timeout_at(shutdown.grace_deadline(), &mut server)
            .await
            .ok();
    }
    if result.is_none() {
        tracing::warn!(
            grace_period = ?shutdown.timings().grace_period,
            "requests did not finish in time, dropping them"
        );
    }
    // Actix's threads now end, and drop what they still have.
    drop(server);
    if timeout(ABORT_WAIT, closed.recv()).await.is_err() {
        tracing::error!("a request is blocking its thread and could not be dropped");
    }
    result.unwrap_or(Ok(()))
}
