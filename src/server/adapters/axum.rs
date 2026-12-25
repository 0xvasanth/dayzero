//! Running the routes on Axum.

use std::net::SocketAddr;

use axum::Router;
use axum::extract::{ConnectInfo, MatchedPath};
use axum::middleware::from_fn;
use axum::routing::{MethodFilter, on_service};
use tower::ServiceExt;

use crate::app::Start;
use crate::clients::Clients;
use crate::runtime::panic;
use crate::server::adapters::connections::{self, offer_connection};
use crate::server::adapters::native::{self, Native};
use crate::server::adapters::{Server, Serving};
use crate::server::middleware::Next;
use crate::server::routes::{Access, Body, Handler, Needs, Peer, Request, Service};
use crate::{Error, Result};

const EVERY_METHOD: MethodFilter = MethodFilter::CONNECT
    .or(MethodFilter::DELETE)
    .or(MethodFilter::GET)
    .or(MethodFilter::HEAD)
    .or(MethodFilter::OPTIONS)
    .or(MethodFilter::PATCH)
    .or(MethodFilter::POST)
    .or(MethodFilter::PUT)
    .or(MethodFilter::TRACE);

/// Run the app on [Axum](https://docs.rs/axum).
///
/// ```no_run
/// use dayzero::{App, Axum};
///
/// fn main() -> dayzero::Result<()> {
///     App::new("notes").server(Axum).run()
/// }
/// ```
///
/// Routes written directly in Axum run beside those of the app, see [`with`](Self::with).
#[must_use = "hand it to `App::server`"]
pub struct Axum {
    native: Vec<Native<Router>>,
    /// All routes, once they are built.
    built: Option<Router>,
}

/// Axum, for `App::server(Axum)`.
#[allow(non_upper_case_globals)]
pub const Axum: Axum = Axum {
    native: Vec::new(),
    built: None,
};

impl Axum {
    /// Add routes written directly in Axum, with one access rule for all of them.
    ///
    /// `routes` runs at start and can ask for clients like the functions of `App::provide`. The
    /// command `check` runs it too, without the migrations and `App::on_start`, so what reads a
    /// table belongs into the handlers.
    ///
    /// The layers of the app run around these routes too. A handler reads who is calling with
    /// `Extension<Caller>` if `access` is not public, and the id of the request with
    /// `Extension<RequestId>`.
    ///
    /// The app does not start if one of its own routes has the same address. A fallback of the
    /// router is ignored, because dayzero answers what no route has.
    ///
    /// ```
    /// use axum::{Router, routing::get};
    /// use dayzero::{Access, App, Axum, Result};
    ///
    /// async fn old_routes() -> Result<Router> {
    ///     Ok(Router::new().route("/old", get(|| async { "still here" })))
    /// }
    ///
    /// let app = App::new("notes").server(Axum.with(old_routes, Access::Public));
    /// ```
    pub fn with<Args: 'static>(
        mut self,
        routes: impl Handler<Start, Args, Output = Result<Router>>,
        access: Access,
    ) -> Self {
        self.native
            .push(Native::new(routes, access, |router| router));
        self
    }

    async fn build(&self, own: &Service, clients: &Clients) -> Result<Router> {
        let service = own.clone();
        let service = service.map_request(|request| offer_connection(request).map(Body::new));
        let mut router = Router::new();
        for (access, routes) in native::build(&self.native, clients).await? {
            router = merge(router, layered(routes, own, access)?).await?;
        }
        if !self.native.is_empty() {
            // Axum then finds addresses that both have, and prefers the more exact one.
            let every = on_service(EVERY_METHOD, service.clone()).fallback_service(service.clone());
            let own = own.paths().iter();
            let own = own.fold(Router::new(), |own, path| own.route(path, every.clone()));
            router = merge(router, own).await?;
        }
        Ok(router.fallback_service(service))
    }
}

impl Server for Axum {
    const NAME: &'static str = "Axum";

    fn needs(&self) -> Needs {
        native::needs(&self.native)
    }

    async fn prepare(mut self, service: &Service, clients: &Clients) -> Result<Self> {
        self.built = Some(self.build(service, clients).await?);
        Ok(self)
    }

    async fn serve(mut self, app: Serving) -> Result<()> {
        let router = match self.built.take() {
            Some(router) => router,
            None => tokio::select! {
                biased;
                router = self.build(&app.service, &app.clients) => router?,
                // The app's own functions build these routes, and may wait for something.
                () = app.shutdown.triggered() => return Ok(()),
            },
        };
        let timeout = app.config.header_timeout();
        connections::serve(app.listener, router, &app.shutdown, timeout)
            .await
            .map_err(|error| Error::from_service("server", &error, false))
    }
}

/// Axum panics when both have the same address, and its message names it.
async fn merge(one: Router, other: Router) -> Result<Router> {
    let merged = panic::catch(async { one.merge(other) }).await;
    merged.map_err(|error| Error::start(format!("two routes have the same address: {error}")))
}

/// Put the layers of the app and the access rule around native routes.
fn layered(routes: Router, service: &Service, access: Access) -> Result<Router> {
    let around = native::around(service, access)?;
    let layer = move |mut request: axum::extract::Request, next: axum::middleware::Next| {
        if let Some(&Peer(peer)) = request.extensions().get() {
            request
                .extensions_mut()
                .insert(ConnectInfo::<SocketAddr>(peer));
        }
        let path = request.extensions().get::<MatchedPath>().cloned();
        let path = path.as_ref().map_or("", MatchedPath::as_str);
        let route = Next::new(move |request: Request| {
            let next = next.clone();
            async move {
                let request = request.map(axum::body::Body::new);
                next.run(request).await.map(Body::new)
            }
        });
        let answer = native::run(&around, request.map(Body::new), path, route);
        async move { answer.await.map(axum::body::Body::new) }
    };
    Ok(routes.reset_fallback().layer(from_fn(layer)))
}
