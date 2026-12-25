//! Routes written directly in a web framework, next to those of dayzero.

use futures::future::BoxFuture;

use crate::app::Start;
use crate::clients::Clients;
use crate::context::Caller;
use crate::error::ErrorCode;
use crate::server::middleware::Next;
use crate::server::routes::{
    Access, Argument, CLOSURE, Call, Handler, IntoResponse, MatchedRoute, Need, Needs, Request,
    Response, Service, erase, missing, short,
};
use crate::{Error, Result};

/// The function of an app that makes native routes of the kind `T`, and who may call them.
pub(super) struct Native<T> {
    name: String,
    access: Access,
    needs: Needs,
    build: Call<Start, T>,
}

/// What a request carries through the layers: the native route that answers it.
#[derive(Clone)]
struct Route(Next);

impl<T: 'static> Native<T> {
    /// `finish` turns what the function returns into `T`.
    pub fn new<H, Args>(function: H, access: Access, finish: fn(H::Output) -> Result<T>) -> Self
    where
        H: Handler<Start, Args, Output: 'static>,
        Args: 'static,
    {
        let mut needs = H::needs();
        needs.caller |= access != Access::Public;
        Self {
            name: short::<H>(),
            access,
            needs,
            build: erase(function, finish),
        }
    }
}

/// What all the functions need, for the start check.
pub(super) fn needs<T>(list: &[Native<T>]) -> Needs {
    let mut needs = Needs::default();
    list.iter().for_each(|native| needs.extend(&native.needs));
    needs
}

/// Call the functions, one after the other.
pub(super) async fn build<T: 'static>(
    list: &[Native<T>],
    clients: &Clients,
) -> Result<Vec<(Access, T)>> {
    let mut built = Vec::new();
    for (at, native) in list.iter().enumerate() {
        let who = match native.name.as_str() {
            CLOSURE => format!("the native routes of function {}", at + 1),
            name => format!("the native routes `{name}`"),
        };
        // The service checks who is calling with its own clients, and `App` has checked both.
        let has = |need: &Need| clients.has(need.own, need.kind, need.name);
        let mistakes = missing(&who, &native.needs, true, has);
        if !mistakes.is_empty() {
            return Err(Error::start(mistakes.join("\n")));
        }
        let routes = native.build.call(&mut Start::default(), clients).await;
        let routes = routes.map_err(|error| error.into_start(&who))?;
        built.push((native.access, routes));
    }
    Ok(built)
}

/// The layers of the whole app and the access rule. They end in the route that [`run`] adds.
pub(super) fn around(service: &Service, access: Access) -> Result<Next> {
    service.around(access, Next::new(move |request| end(request, access)))
}

/// Answer with `route`, which is registered at `path`, inside the layers of `around`. The path is
/// `None` as long as nobody knows it.
pub(super) fn run(
    around: &Next,
    mut request: Request,
    path: Option<&str>,
    route: Next,
) -> BoxFuture<'static, Response> {
    let matched = MatchedRoute::default();
    if let Some(path) = path {
        matched.set(path);
    }
    request.extensions_mut().insert(matched);
    request.extensions_mut().insert(Route(route));
    around.clone().run(request)
}

async fn end(mut request: Request, access: Access) -> Response {
    let Some(Route(route)) = request.extensions_mut().remove() else {
        tracing::error!("a layer replaced the request, so its native route is not known");
        let error = Error::new(ErrorCode::InternalServerError, "Something went wrong");
        return error.into_response();
    };
    if access != Access::Public {
        // The access rule has just asked who is calling, so this only reads its answer.
        let caller = Caller::take(&mut request, &Clients::default()).await;
        if let Ok(caller) = caller {
            request.extensions_mut().insert(caller);
        }
    }
    route.run(request).await
}
