//! Routes that are ready to answer requests, on any server.

use std::convert::Infallible;
use std::sync::{Arc, OnceLock};
use std::task::{Context, Poll};

use bytes::Bytes;
use futures::future::BoxFuture;
use http::{HeaderValue, Method, StatusCode, header};
use http_body::Body as _;
use tokio::runtime::Handle;

use crate::clients::Clients;
use crate::error::ErrorCode;
use crate::server::middleware::{Layer, Next};
use crate::server::routes::params::Params;
use crate::server::routes::{Access, Body, BoxError, IntoResponse, Request, Response};
use crate::{Error, Result};

/// Routes that are connected to their clients, and answer requests on any server.
///
/// It is a Tower service over the types of the `http` crate, and cheap to clone.
#[derive(Clone)]
pub struct Service {
    next: Next,
    /// The routes without the layers of the whole app.
    routes: Next,
    #[cfg_attr(not(feature = "actix"), allow(dead_code))]
    table: Arc<matchit::Router<Place>>,
    paths: Arc<[String]>,
    #[cfg_attr(not(any(feature = "actix", feature = "axum")), allow(dead_code))]
    around: Around,
    home: Option<Handle>,
}

/// Puts the layers of the whole app around something.
type Around = Arc<dyn Fn(Access, Next) -> Result<Next> + Send + Sync>;

/// The address of the route that answers, as it was registered: `/notes/{id}`.
///
/// Every request carries it. It is empty until the route is found, so a layer reads it after
/// the rest has run.
#[derive(Debug, Clone, Default)]
pub struct MatchedRoute(Arc<OnceLock<Arc<str>>>);

impl MatchedRoute {
    /// The address, or `None` if no route has it.
    pub fn path(&self) -> Option<&str> {
        self.0.get().map(AsRef::as_ref)
    }

    /// Say which address was found, for what answers before the routes are searched. Only the
    /// first call counts.
    pub(crate) fn set(&self, path: &str) {
        let _ = self.0.set(path.into());
    }
}

/// The handlers at one address, one per method.
pub(super) struct Place {
    pub path: Arc<str>,
    pub methods: Vec<(Method, Next)>,
}

impl Service {
    /// The layers `outer` run around everything, also for addresses and methods that no route
    /// has. The last one runs first.
    pub(super) fn new(
        table: matchit::Router<Place>,
        paths: Vec<String>,
        outer: &[Layer],
        clients: &Clients,
    ) -> Result<Self> {
        let (outer, clients) = (outer.to_vec(), clients.clone());
        let around: Around = Arc::new(move |access, next| {
            let next = access.guard(next, &clients);
            outer
                .iter()
                .try_fold(next, |next, l| l.wrap(next, &clients))
        });
        let table = Arc::new(table);
        let places = Arc::clone(&table);
        let find = Next::new(move |request| find(&places, request));
        Ok(Self {
            next: around(Access::Public, find.clone())?,
            routes: find,
            table,
            paths: paths.into(),
            around,
            home: Handle::try_current().ok(),
        })
    }

    /// The same layers and an access rule around routes that are written directly in a web
    /// framework.
    #[cfg_attr(not(any(feature = "actix", feature = "axum")), allow(dead_code))]
    pub(crate) fn around(&self, access: Access, native: Next) -> Result<Next> {
        (self.around)(access, native)
    }

    /// The same routes without the layers of the whole app, for a request that already came
    /// through them.
    #[cfg_attr(not(feature = "actix"), allow(dead_code))]
    pub(crate) fn without_layers(&self) -> Self {
        Self {
            next: self.routes.clone(),
            ..self.clone()
        }
    }

    /// The runtime that the routes were connected on, where the clients have their connections.
    #[cfg_attr(not(feature = "actix"), allow(dead_code))]
    pub(crate) fn home(&self) -> Option<Handle> {
        self.home.clone()
    }

    /// Whether a route has this path, with whatever method.
    #[cfg_attr(not(feature = "actix"), allow(dead_code))]
    pub(crate) fn has(&self, path: &str) -> bool {
        self.table.at(path).is_ok()
    }

    /// Every address that has a route, for servers that want to know them.
    pub fn paths(&self) -> &[String] {
        &self.paths
    }

    /// Answer one request.
    pub async fn handle(&self, mut request: Request) -> Response {
        let is_head = request.method() == Method::HEAD;
        request.extensions_mut().insert(MatchedRoute::default());
        let response = with_length(self.next.clone().run(request).await);
        match is_head {
            true => response.map(|_| Body::default()),
            false => response,
        }
    }
}

fn find(table: &matchit::Router<Place>, mut request: Request) -> BoxFuture<'static, Response> {
    let refuse = |response: Response| -> BoxFuture<'static, Response> {
        Box::pin(std::future::ready(response))
    };
    let Ok(found) = table.at(request.uri().path()) else {
        let error = Error::new(ErrorCode::NotFound, "There is nothing at this address");
        return refuse(error.into_response());
    };
    if let Some(MatchedRoute(path)) = request.extensions().get::<MatchedRoute>() {
        let _ = path.set(Arc::clone(&found.value.path));
    }
    let params = match Params::decode(&found.params) {
        Ok(params) => params,
        Err(error) => return refuse(error.into_response()),
    };
    match endpoint(&found.value.methods, request.method()) {
        Some(endpoint) => {
            request.extensions_mut().insert(params);
            endpoint.run(request)
        }
        None => refuse(wrong_method(&found.value.methods)),
    }
}

/// A `GET` route answers `HEAD` too.
fn endpoint(methods: &[(Method, Next)], wanted: &Method) -> Option<Next> {
    let find = |wanted: &Method| methods.iter().find(|(method, _)| method == wanted);
    let found = find(wanted).or_else(|| match *wanted {
        Method::HEAD => find(&Method::GET),
        _ => None,
    });
    found.map(|(_, endpoint)| endpoint.clone())
}

fn wrong_method(methods: &[(Method, Next)]) -> Response {
    let mut allow: Vec<_> = methods.iter().map(|(method, _)| method.as_str()).collect();
    if allow.contains(&"GET") && !allow.contains(&"HEAD") {
        allow.push("HEAD");
    }
    let code = ErrorCode::Custom("METHOD_NOT_ALLOWED".into());
    let error = Error::new(code, "This address does not support the method");
    let status = StatusCode::METHOD_NOT_ALLOWED.as_u16();
    let mut response = error.with_status(status).into_response();
    // Methods are tokens, which are always valid in a header.
    if let Ok(allow) = HeaderValue::from_str(&allow.join(",")) {
        response.headers_mut().insert(header::ALLOW, allow);
    }
    response
}

/// Some servers lose a body's length when they wrap it, so it is written down here.
fn with_length(mut response: Response) -> Response {
    let status = response.status();
    let none = status.is_informational()
        || status == StatusCode::NO_CONTENT
        || status == StatusCode::NOT_MODIFIED;
    if let (false, Some(length)) = (none, response.body().size_hint().exact()) {
        let headers = response.headers_mut();
        headers
            .entry(header::CONTENT_LENGTH)
            .or_insert(length.into());
    }
    response
}

impl<B> tower::Service<http::Request<B>> for Service
where
    B: http_body::Body<Data = Bytes> + Send + 'static,
    B::Error: Into<BoxError>,
{
    type Response = Response;
    type Error = Infallible;
    type Future = BoxFuture<'static, Result<Response, Infallible>>;

    fn poll_ready(&mut self, _: &mut Context<'_>) -> Poll<Result<(), Infallible>> {
        Poll::Ready(Ok(()))
    }

    fn call(&mut self, request: http::Request<B>) -> Self::Future {
        let service = self.clone();
        Box::pin(async move { Ok(service.handle(request.map(Body::new)).await) })
    }
}
