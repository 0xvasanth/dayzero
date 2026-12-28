//! The list of routes an app hands over.

use std::fmt;

use http::Method;

use crate::Result;
use crate::clients::Clients;
use crate::server::middleware::{IntoLayer, Layer, Next};
use crate::server::routes::answers::end_at_stop;
use crate::server::routes::handler::{Call, erase};
use crate::server::routes::{Access, Handler, IntoResponse, Needs, Request, Response};

/// Routes below one address, each with its handler and with who may call it.
///
/// ```
/// use dayzero::prelude::*;
///
/// async fn list() -> &'static str { "all notes" }
/// async fn show(Path(id): Path<i64>) -> String { format!("note {id}") }
///
/// let notes = Routes::new("/notes")
///     .get("/", list, Access::Public)
///     .get("/{id}", show, Access::needs("notes:read"));
/// let routes = Routes::new("/v1").nest(notes);
///
/// // Kept in a test, this list shows every new or changed route in review.
/// let table: Vec<_> = routes.table().iter().map(ToString::to_string).collect();
/// assert_eq!(table, [
///     "GET /v1/notes public",
///     "GET /v1/notes/{id} needs notes:read",
/// ]);
/// ```
///
/// Who may call a route is checked first. The layers of a group run after that, so only for
/// callers who may, and layers of the whole app run for everybody.
#[derive(Clone, Default)]
#[must_use = "hand the routes to `App::routes`"]
pub struct Routes {
    base: String,
    pub(super) list: Vec<Route>,
}

/// One method at one address.
#[derive(Clone)]
pub(super) struct Route {
    pub method: Method,
    pub path: String,
    /// Whether a part of the address was written without the `/` in front. Joined with the
    /// rest, it would silently become another address.
    pub no_slash: bool,
    pub access: Access,
    pub handler: Call<Request, Response>,
    pub needs: Needs,
    /// Innermost first.
    pub layers: Vec<Layer>,
    /// What the description of the API says about it.
    #[cfg(feature = "openapi")]
    pub operation: super::openapi::Operation,
}

/// One line of [`Routes::table`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct RouteInfo {
    /// The method. A `GET` route also answers `HEAD`.
    pub method: Method,
    /// The address as registered, such as `/notes/{id}`.
    pub path: String,
    /// Who may call it.
    pub access: Access,
    /// The names of its layers, innermost first.
    pub layers: Vec<String>,
}

macro_rules! methods {
    ($($name:ident $method:ident),*) => {$(
        #[doc = concat!("Answer `", stringify!($method), "` at `path`.")]
        pub fn $name<Args: 'static>(
            self,
            path: &str,
            handler: impl Handler<Request, Args, Output: IntoResponse + 'static>,
            access: Access,
        ) -> Self {
            self.on(Method::$method, path, handler, access)
        }
    )*};
}

impl Routes {
    /// Routes below `base`, such as `/notes`. Inside, `/` is the address of the group itself.
    pub fn new(base: impl Into<String>) -> Self {
        Self {
            base: base.into(),
            list: Vec::new(),
        }
    }

    methods!(get GET, post POST, put PUT, patch PATCH, delete DELETE);

    /// Answer `method` at `path`.
    pub fn on<Args, H>(mut self, method: Method, path: &str, handler: H, access: Access) -> Self
    where
        H: Handler<Request, Args, Output: IntoResponse + 'static>,
        Args: 'static,
    {
        self.list.push(Route {
            method,
            path: join(&self.base, path),
            no_slash: lacks_slash(&self.base) || lacks_slash(path),
            access,
            needs: H::needs(),
            #[cfg(feature = "openapi")]
            operation: handler.operation(),
            handler: erase(handler, |answer: H::Output| Ok(answer.into_response())),
            layers: Vec::new(),
        });
        self
    }

    /// Add the routes of another list, below the address of this one.
    ///
    /// The other list can hold nested ones itself, to any depth. Each route keeps its access and
    /// its layers, and its handler reads the parameters of every group around it, the outermost
    /// first. So each parameter needs its own name.
    ///
    /// ```
    /// use dayzero::prelude::*;
    ///
    /// async fn show(Path((project, id)): Path<(String, i64)>) -> String {
    ///     format!("note {id} of {project}")
    /// }
    ///
    /// let notes = Routes::new("/notes").get("/{id}", show, Access::SignedIn);
    /// let projects = Routes::new("/projects/{project}").nest(notes);
    /// let routes = Routes::new("/v1").nest(projects);
    ///
    /// let route = routes.table()[0].to_string();
    /// assert_eq!(route, "GET /v1/projects/{project}/notes/{id} signed in");
    /// ```
    ///
    /// A [`layer`](Self::layer) of this list runs around the nested routes only if it is added
    /// after them.
    pub fn nest(mut self, other: Routes) -> Self {
        let base = &self.base;
        let moved = other.list.into_iter().map(|route| Route {
            path: join(base, &route.path),
            no_slash: route.no_slash || lacks_slash(base),
            ..route
        });
        self.list.extend(moved);
        self
    }

    /// Put a layer around every route added so far. The one added last runs first.
    pub fn layer<Kind>(mut self, layer: impl IntoLayer<Kind>) -> Self {
        let layer = layer.into_layer();
        for route in &mut self.list {
            route.layers.push(layer.clone());
        }
        self
    }

    /// Only the routes whose handler asks for `State<T>`.
    #[cfg(feature = "metrics")]
    pub(crate) fn asking_for<T: 'static>(mut self) -> Self {
        let wanted = std::any::TypeId::of::<T>();
        self.list
            .retain(|route| route.needs.list.iter().any(|need| need.own == wanted));
        self
    }

    /// Every route, in the order they were added.
    pub fn table(&self) -> Vec<RouteInfo> {
        self.list.iter().map(Route::info).collect()
    }
}

impl Route {
    fn info(&self) -> RouteInfo {
        RouteInfo {
            method: self.method.clone(),
            path: self.path.clone(),
            access: self.access,
            layers: self.layers.iter().map(|l| l.name().to_owned()).collect(),
        }
    }

    /// As it is called in messages: `route GET /notes/{id}`.
    pub fn label(&self) -> String {
        format!("route {} {}", self.method, self.path)
    }

    /// The handler inside its layers, with the access check around all of them.
    pub fn connect(&self, clients: &Clients) -> Result<Next> {
        let (handler, inner) = (self.handler.clone(), clients.clone());
        let handler = Next::new(move |mut request| {
            let (handler, clients) = (handler.clone(), inner.clone());
            async move {
                let answer = handler.call(&mut request, &clients).await.into_response();
                end_at_stop(answer, &clients)
            }
        });
        let next = self
            .layers
            .iter()
            .try_fold(handler, |next, layer| layer.wrap(next, clients))?;
        Ok(self.access.guard(next, clients))
    }
}

/// `/notes` and `/` are `/notes`, and an empty address is `/`.
fn join(base: &str, path: &str) -> String {
    let base = base.strip_suffix('/').unwrap_or(base);
    match (base, path) {
        ("", "") => "/".to_owned(),
        ("", path) => path.to_owned(),
        (base, "/") => base.to_owned(),
        (base, path) => format!("{base}{path}"),
    }
}

fn lacks_slash(part: &str) -> bool {
    !part.is_empty() && !part.starts_with('/')
}

impl fmt::Display for RouteInfo {
    /// Prints as `GET /notes/{id} needs notes:read [no_store]`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} {} {}", self.method, self.path, self.access)?;
        if !self.layers.is_empty() {
            write!(f, " [{}]", self.layers.join(", "))?;
        }
        Ok(())
    }
}

impl fmt::Debug for Routes {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let table = self.table();
        f.debug_list()
            .entries(table.iter().map(ToString::to_string))
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_join_without_double_or_trailing_slashes() {
        for (base, path, joined) in [
            ("", "/", "/"),
            ("/", "/", "/"),
            ("", "/notes", "/notes"),
            ("/notes", "/", "/notes"),
            ("/notes", "/{id}", "/notes/{id}"),
            ("/notes/", "/{id}", "/notes/{id}"),
            ("/v1", "/notes", "/v1/notes"),
        ] {
            assert_eq!(join(base, path), joined, "{base} and {path}");
        }
    }
}
