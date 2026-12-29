//! Running the routes on Axum.

use std::net::SocketAddr;

use axum::Router;
use axum::extract::{ConnectInfo, MatchedPath};
use axum::middleware::from_fn;
use axum::routing::{MethodFilter, on_service};
use tower::ServiceExt;

use crate::app::{App, Start};
use crate::runtime::panic;
use crate::server::adapters::Mounted;
use crate::server::adapters::native::{self, Native};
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

/// Its name, for the log.
pub(crate) const NAME: &str = "Axum";

/// The routes of an app that are written directly in Axum.
#[derive(Clone, Default)]
pub(crate) struct NativeRoutes(Vec<Native<Router>>);

impl NativeRoutes {
    /// What they ask for, for the start check.
    pub fn needs(&self) -> Needs {
        native::needs(&self.0)
    }
}

impl App {
    /// Add routes written directly in [Axum](https://docs.rs/axum), with one access rule for all
    /// of them. It is for routes that an app already has. New ones belong into
    /// [`routes`](Self::routes), which names no framework.
    ///
    /// `routes` runs at start and can ask for clients like the functions of
    /// [`provide`](Self::provide). The command `check` runs it too, without the migrations and
    /// [`on_start`](Self::on_start), so what reads a table belongs into the handlers.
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
    /// use dayzero::{Access, App, Result};
    ///
    /// async fn old_routes() -> Result<Router> {
    ///     Ok(Router::new().route("/old", get(|| async { "still here" })))
    /// }
    ///
    /// let app = App::new("notes").axum_routes(old_routes, Access::Public);
    /// ```
    pub fn axum_routes<Args: 'static>(
        mut self,
        routes: impl Handler<Start, Args, Output = Result<Router>>,
        access: Access,
    ) -> Self {
        self.native.0.push(Native::new(routes, access));
        self
    }
}

impl Service {
    /// Add routes written directly in Axum, as [`App::axum_routes`] does. Only
    /// [`serve`](Self::serve) answers them.
    pub fn axum_routes<Args: 'static>(
        mut self,
        routes: impl Handler<Start, Args, Output = Result<Router>>,
        access: Access,
    ) -> Self {
        self.native.0.push(Native::new(routes, access));
        self
    }
}

/// Put the routes into Axum, together with those written directly in it. This finds what is wrong
/// with them, so an app does it before it runs the first job.
pub(crate) async fn mount(mut own: Service) -> Result<Mounted> {
    // Axum copies the service for every request, which needs neither of them.
    let NativeRoutes(native) = std::mem::take(&mut own.native);
    let clients = std::mem::take(&mut own.clients);
    let mut router = Router::new();
    for (access, routes) in native::build(&native, &clients).await? {
        router = merge(router, layered(routes, &own, access)?).await?;
    }
    if !native.is_empty() {
        // Axum then finds addresses that both have, and prefers the more exact one.
        let every = on_service(EVERY_METHOD, own.clone()).fallback_service(own.clone());
        let paths = own.paths().iter();
        let paths = paths.fold(Router::new(), |all, path| all.route(path, every.clone()));
        router = merge(router, paths).await?;
    }
    let router = router.fallback_service(own);
    Ok(Mounted::new(ServiceExt::<Request>::map_response(
        router,
        |answer: axum::response::Response| answer.map(Body::new),
    )))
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
        let path = path.as_ref().map(MatchedPath::as_str);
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
