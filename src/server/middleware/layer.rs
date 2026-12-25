//! A layer around handlers, from this library, from Tower, or written by the app.

use std::fmt;
use std::marker::PhantomData;
use std::sync::Arc;

use bytes::Bytes;
use tower::{Service, ServiceExt};

use crate::clients::Clients;
use crate::server::middleware::Next;
use crate::server::routes::{
    Argument, Body, BoxError, CLOSURE, IntoResponse, Needs, Request, Response, short,
};
use crate::{Error, Result};

type Wrap = Arc<dyn Fn(Next, &Clients) -> Result<Next> + Send + Sync>;

/// Something that runs around handlers, with a name for the list of routes.
///
/// `App::layer` puts it around the whole app and `Routes::layer` around one group. Both also
/// take the layers of Tower and `tower-http` as they are, and a function of the app's own:
/// an `async fn` that asks for clients like a handler does, and then for the [`Request`] and
/// for [`Next`].
///
/// ```
/// use dayzero::{Access, Request, Response, Routes, server::middleware::Next};
///
/// async fn no_robots(request: Request, next: Next) -> Response {
///     let mut response = next.run(request).await;
///     response.headers_mut().insert("x-robots-tag", "noindex".parse().unwrap());
///     response
/// }
///
/// let routes = Routes::new("/notes")
///     .get("/", async || "all notes", Access::Public)
///     .layer(no_robots);
/// assert_eq!(routes.table()[0].to_string(), "GET /notes public [no_robots]");
/// ```
#[derive(Clone)]
pub struct Layer {
    name: Arc<str>,
    needs: Needs,
    wrap: Wrap,
}

impl Layer {
    /// A layer of this library. `wrap` runs once for each route, when the clients are there.
    pub(crate) fn new(
        name: impl Into<String>,
        needs: Needs,
        wrap: impl Fn(Next, &Clients) -> Result<Next> + Send + Sync + 'static,
    ) -> Self {
        Self {
            name: name.into().into(),
            needs,
            wrap: Arc::new(wrap),
        }
    }

    /// A layer of this library that needs no client.
    pub(crate) fn from_fn<F, Fut>(name: impl Into<String>, run: F) -> Self
    where
        F: Fn(Request, Next) -> Fut + Clone + Send + Sync + 'static,
        Fut: Future<Output = Response> + Send + 'static,
    {
        Self::new(name, Needs::default(), move |next, _| {
            let run = run.clone();
            Ok(Next::new(move |request| run(request, next.clone())))
        })
    }

    /// The name, as in the list of routes.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// As it is called in messages: `layer no_robots`, and `layer 2` for a closure that is the
    /// second one in its list, where `at` is 1.
    pub(crate) fn label(&self, at: usize) -> String {
        match self.name() {
            CLOSURE => format!("layer {}", at + 1),
            name => format!("layer {name}"),
        }
    }

    pub(crate) fn needs(&self) -> &Needs {
        &self.needs
    }

    pub(crate) fn wrap(&self, next: Next, clients: &Clients) -> Result<Next> {
        (self.wrap)(next, clients)
    }
}

impl fmt::Debug for Layer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Layer").field(&self.name).finish()
    }
}

/// What can be a layer: a [`Layer`], one of Tower's, or a function.
///
/// `Kind` only keeps the implementations apart.
#[diagnostic::on_unimplemented(
    message = "`{Self}` cannot be a layer",
    note = "a layer is one of this library's or of Tower's, or an `async fn` whose last two arguments are `Request` and `Next`"
)]
pub trait IntoLayer<Kind> {
    /// Make it a [`Layer`].
    fn into_layer(self) -> Layer;
}

/// Marks a [`Layer`] itself.
pub struct Own;

impl IntoLayer<Own> for Layer {
    fn into_layer(self) -> Layer {
        self
    }
}

/// Marks a layer of Tower whose answers have the body `B`.
pub struct Tower<B>(PhantomData<B>);

impl<L, B> IntoLayer<Tower<B>> for L
where
    L: tower::Layer<Next> + Send + Sync + 'static,
    L::Service: Service<Request, Response = http::Response<B>> + Clone + Send + Sync + 'static,
    <L::Service as Service<Request>>::Error: Into<BoxError>,
    <L::Service as Service<Request>>::Future: Send + 'static,
    B: http_body::Body<Data = Bytes> + Send + 'static,
    B::Error: Into<BoxError>,
{
    fn into_layer(self) -> Layer {
        let name = short::<L>();
        let name = name.split('<').next().unwrap_or_default().to_owned();
        Layer::new(name.clone(), Needs::default(), move |next, _| {
            let (service, name) = (self.layer(next), name.clone());
            Ok(Next::new(move |request| {
                let (service, name) = (service.clone(), name.clone());
                async move {
                    match service.oneshot(request).await {
                        Ok(response) => response.map(Body::new),
                        Err(error) => failed(&name, error.into()),
                    }
                }
            }))
        })
    }
}

/// Marks a function with these arguments before `Request` and `Next`.
pub struct Function<Args>(PhantomData<Args>);

macro_rules! function {
    ($($arg:ident)*) => {
        #[allow(non_snake_case, unused_mut, unused_variables)]
        impl<F, Fut, $($arg),*> IntoLayer<Function<($($arg,)*)>> for F
        where
            F: Fn($($arg,)* Request, Next) -> Fut + Clone + Send + Sync + 'static,
            Fut: Future<Output: IntoResponse> + Send,
            $($arg: Argument<Request>,)*
        {
            fn into_layer(self) -> Layer {
                let mut needs = Needs::default();
                $($arg::needs(&mut needs);)*
                Layer::new(short::<F>(), needs, move |next, clients| {
                    let (function, clients) = (self.clone(), clients.clone());
                    Ok(Next::new(move |mut request| {
                        let (function, next) = (function.clone(), next.clone());
                        let clients = clients.clone();
                        async move {
                            $(let $arg = match $arg::take(&mut request, &clients).await {
                                Ok(value) => value,
                                Err(error) => return error.into_response(),
                            };)*
                            function($($arg,)* request, next).await.into_response()
                        }
                    }))
                })
            }
        }
    };
}

function!();
function!(A);
function!(A B);
function!(A B C);
function!(A B C D);
function!(A B C D E);
function!(A B C D E G);

/// A layer of Tower that fails, rather than answering.
fn failed(layer: &str, error: BoxError) -> Response {
    Error::from_service(layer, &*error, false).into_response()
}
