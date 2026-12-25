//! Finds out which native routes answer a request.

use std::future::ready;
use std::sync::Arc;

use actix_web::body::BoxBody;
use actix_web::dev::{Service as _, ServiceRequest, ServiceResponse};
use actix_web::guard::{Guard, fn_guard};
use actix_web::middleware::Next as ActixNext;
use actix_web::{App, HttpMessage, HttpRequest, HttpResponse, Scope, test, web};
use tokio::runtime::Handle;
use tokio::sync::OnceCell;

use crate::server::adapters::actix::home::Home;
use crate::server::adapters::actix::service::service;
use crate::server::adapters::actix::{Configure, around};
use crate::server::middleware::Next;
use crate::server::routes::Service;
use crate::{Error, Result};

/// The native routes of one call of `Actix::with`.
pub(super) struct Group {
    pub around: Next,
    pub configure: Configure,
}

/// The groups on one of Actix's threads.
pub(super) struct Groups {
    list: Arc<[Group]>,
    /// The addresses of each group. Actix hands them out only with a request.
    addresses: OnceCell<Vec<HttpRequest>>,
    home: Home,
}

/// The number of the group that answers a request.
struct Chosen(usize);

impl Groups {
    pub fn new(list: Arc<[Group]>, home: Home) -> Self {
        Self {
            list,
            addresses: OnceCell::new(),
            home,
        }
    }

    /// The routes of every group. Each answers only the requests it was chosen for.
    pub fn scopes(&self, app: &Service) -> Vec<Scope> {
        let scope = |(at, group): (usize, &Group)| {
            let configure = Arc::clone(&group.configure);
            web::scope("")
                .guard(is_chosen(at))
                .configure(move |app| configure(app))
                // Another method, for example. The request has been through the layers already.
                .default_service(service(&app.without_layers()))
        };
        self.list.iter().enumerate().map(scope).collect()
    }

    /// Put the layers of the app and the access rule around a request for a native route.
    pub async fn layer(
        &self,
        request: ServiceRequest,
        next: ActixNext<BoxBody>,
    ) -> Result<ServiceResponse, actix_web::Error> {
        let addresses = || async {
            let mut all = Vec::new();
            for group in &*self.list {
                all.push(addresses(&group.configure).await?);
            }
            Ok::<_, actix_web::Error>(all)
        };
        let addresses = self.addresses.get_or_try_init(addresses).await?;
        let path = request.match_info().as_str();
        let mut found = addresses.iter().enumerate();
        let found = found.find_map(|(at, known)| {
            let pattern = known.resource_map().match_pattern(path)?;
            Some((at, pattern))
        });
        let Some((at, pattern)) = found else {
            return next.call(request).await;
        };
        request.extensions_mut().insert(Chosen(at));
        let around = &self.list[at].around;
        around::run(around, &pattern, &self.home, request, next).await
    }
}

fn is_chosen(at: usize) -> impl Guard {
    fn_guard(move |request| {
        let chosen = request.req_data();
        chosen.get::<Chosen>().is_some_and(|chosen| chosen.0 == at)
    })
}

/// A request to an app with only these routes, which knows their addresses. No handler runs.
async fn addresses(configure: &Configure) -> Result<HttpRequest, actix_web::Error> {
    let configure = Arc::clone(configure);
    let app = App::new()
        .configure(move |app| configure(app))
        .wrap_fn(|request, _| ready(Ok(request.into_response(HttpResponse::Ok().finish()))));
    let app = test::init_service(app).await;
    let request = test::TestRequest::default().to_request();
    let (request, _) = app.call(request).await?.into_parts();
    Ok(request)
}

/// Refuse to start if a native route has the same address as one of dayzero's.
pub(super) async fn check(groups: &Arc<[Group]>, own: &[String]) -> Result<()> {
    let (groups, own) = (Arc::clone(groups), own.to_vec());
    // What Actix hands out stays on its thread, so this needs one for itself.
    let find = move || {
        Handle::current().block_on(async {
            let mut same = Vec::new();
            for group in &*groups {
                let known = addresses(&group.configure).await;
                let known = known.map_err(|error| error.to_string())?;
                let pattern = |path: &String| known.resource_map().match_pattern(path);
                let is_same = |path: &&String| {
                    pattern(path).is_some_and(|native| shape(&native) == shape(path))
                };
                same.extend(own.iter().filter(is_same).cloned());
            }
            Ok(same)
        })
    };
    let same = tokio::task::spawn_blocking(find).await;
    let same: Result<Vec<_>, String> = same.unwrap_or_else(|error| Err(error.to_string()));
    let same = same.map_err(|error| Error::start(format!("the native routes: {error}")))?;
    if same.is_empty() {
        return Ok(());
    }
    let same = same.join("`, `");
    Err(Error::start(format!(
        "two routes have the same address: a native one and one of the app have `{same}`"
    )))
}

/// The address without the names of its parameters, which do not make it another one.
fn shape(path: &str) -> String {
    let part = |part: &str| match part.starts_with('{') {
        true => "{}".to_owned(),
        false => part.to_owned(),
    };
    path.split('/').map(part).collect::<Vec<_>>().join("/")
}
