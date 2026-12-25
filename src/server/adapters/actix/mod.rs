//! Running the routes on Actix.

mod answer;
mod around;
mod home;
mod native;
mod request;
mod run;
mod service;

pub use home::inside;
pub use service::service;

use std::sync::{Arc, Mutex, PoisonError};

use actix_web::web::ServiceConfig;

use crate::Result;
use crate::app::Start;
use crate::server::adapters::actix::native::Group;
use crate::server::adapters::native::Native;
use crate::server::routes::{Access, Handler};

/// Adds the routes of an app to one of Actix's threads.
type Configure = Arc<dyn Fn(&mut ServiceConfig) + Send + Sync>;

/// Run the app on [Actix](https://actix.rs).
///
/// ```no_run
/// use dayzero::{Actix, App};
///
/// fn main() -> dayzero::Result<()> {
///     App::new("notes").server(Actix).run()
/// }
/// ```
///
/// Routes written directly in Actix run beside those of the app, see [`with`](Self::with).
#[must_use = "hand it to `App::server`"]
pub struct Actix {
    native: Vec<Native<Configure>>,
    /// The native routes, once they are built.
    built: Option<Arc<[Group]>>,
}

/// Actix, for `App::server(Actix)`.
#[allow(non_upper_case_globals)]
pub const Actix: Actix = Actix {
    native: Vec::new(),
    built: None,
};

impl Actix {
    /// Add routes written directly in Actix, with one access rule for all of them.
    ///
    /// `routes` runs at start and can ask for clients like the functions of `App::provide`. The
    /// command `check` runs it too, without the migrations and `App::on_start`, so what reads a
    /// table belongs into the handlers.
    ///
    /// What it returns runs more than once on each of Actix's threads. The layers of the app run
    /// around these routes too. A handler reads who is calling with `ReqData<Caller>` if
    /// `access` is not public, and the id of the request with `ReqData<RequestId>`. When it
    /// uses a client of dayzero, it wraps the call in [`inside`].
    ///
    /// The app does not start if one of its own routes has the same address. These routes are
    /// asked first, and dayzero answers what none of them has. Put all methods of one address
    /// into the same function: when two calls of `with` have the same address, only the first
    /// one answers it.
    ///
    /// Scopes with the same prefix, of which a guard chooses one, belong into the same function
    /// too. As in Actix, a scope answers for everything below its prefix. The rule `access` then
    /// also goes for addresses there that nobody has: they are a 401 and not a 404 for a caller who
    /// is not signed in. The addresses of dayzero's routes and of other calls of `with` are not
    /// affected. They come first, also before a route that has the same address in a later scope,
    /// because dayzero sees only the routes of the first one. If a route in a later scope does not
    /// answer, for example after a panic, the metrics count the request as `unmatched`.
    ///
    /// The rule `access` goes by the address alone. A route of dayzero with an address that also
    /// fits one of these, such as `POST /old/new` beside a native `GET /old/{id}`, is called only
    /// if both rules allow it.
    ///
    /// A layer around these routes can hand a request on to them only once. If it does so again,
    /// it gets a 500.
    ///
    /// A stop of the app drops a call whose client has left, also one that
    /// [`idempotency`](crate::server::middleware::idempotency) keeps going. A repeat then does its
    /// work again.
    ///
    /// ```
    /// use actix_web::web::{ServiceConfig, get};
    /// use dayzero::{Access, Actix, App, Result};
    ///
    /// async fn old_routes() -> Result<impl Fn(&mut ServiceConfig) + Clone + Send + 'static> {
    ///     Ok(|app: &mut ServiceConfig| {
    ///         app.route("/old", get().to(async || "still here"));
    ///     })
    /// }
    ///
    /// let app = App::new("notes").server(Actix.with(old_routes, Access::Public));
    /// ```
    pub fn with<Args, F>(
        mut self,
        routes: impl Handler<Start, Args, Output = Result<F>>,
        access: Access,
    ) -> Self
    where
        Args: 'static,
        F: Fn(&mut ServiceConfig) + Clone + Send + 'static,
    {
        self.native.push(Native::new(routes, access, |routes| {
            let routes = Mutex::new(routes?);
            Ok(Arc::new(move |app: &mut ServiceConfig| {
                let routes = routes
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .clone();
                routes(app);
            }))
        }));
        self
    }
}
