//! What an app holds until it starts, once the types it was built from no longer matter.

use std::any::TypeId;

use futures::future::BoxFuture;

use crate::Result;
use crate::app::Start;
use crate::clients::Clients;
use crate::runtime::HealthCheck;
use crate::server::adapters::{Server, Serving};
use crate::server::routes::{CLOSURE, Call, Handler, Needs, Service, erase, short};

/// Runs a framework whose routes are built.
pub(super) type Serve = Box<dyn FnOnce(Serving) -> BoxFuture<'static, Result<()>> + Send>;

type Prepare = Box<dyn FnOnce(Service, Clients) -> BoxFuture<'static, Result<Serve>> + Send + Sync>;

/// The web framework.
pub(super) struct ChosenServer {
    pub name: &'static str,
    pub needs: Needs,
    prepare: Prepare,
}

impl ChosenServer {
    pub fn new<S: Server>(server: S) -> Self {
        Self {
            name: S::NAME,
            needs: server.needs(),
            prepare: Box::new(|service, clients| {
                Box::pin(async move {
                    let server = server.prepare(&service, &clients).await?;
                    let serve: Serve = Box::new(|app| Box::pin(server.serve(app)));
                    Ok(serve)
                })
            }),
        }
    }

    /// Build the routes that are written in it.
    pub async fn prepare(self, service: &Service, clients: &Clients) -> Result<Serve> {
        let prepared = (self.prepare)(service.clone(), clients.clone()).await;
        prepared.map_err(|error| error.into_start(self.name))
    }
}

/// Something the app adds itself, and the function that builds it at start.
pub(super) struct Provided {
    pub what: String,
    pub kind: TypeId,
    pub needs: Needs,
    pub build: Call<Start, Add>,
    /// A test brings it ready made, and goes on using it when the app has stopped.
    pub handed_over: bool,
}

/// Puts what was built among the clients.
pub(super) type Add = Box<dyn FnOnce(&mut Clients) + Send>;

impl Provided {
    pub fn new<T, Args, H>(build: H) -> Self
    where
        T: Clone + Send + Sync + 'static,
        Args: 'static,
        H: Handler<Start, Args, Output = Result<T>>,
    {
        Self {
            what: short::<T>(),
            kind: TypeId::of::<T>(),
            needs: H::needs(),
            build: erase(build, |built: Result<T>| {
                let value = built?;
                Ok(Box::new(|clients: &mut Clients| clients.insert(value)) as Add)
            }),
            handed_over: false,
        }
    }

    /// The function, as it is called in messages.
    pub fn function(&self) -> String {
        format!(
            "the function that builds `{}`, given to `App::provide`,",
            self.what
        )
    }
}

/// A function of the app that asks for clients and gives nothing back.
#[derive(Clone)]
pub(super) struct Step {
    /// As it is called in messages.
    pub what: String,
    pub needs: Needs,
    run: Call<Start, ()>,
}

impl Step {
    /// `given_to` is the method of `App` that took the function, and `place` finds a function
    /// that has no name.
    pub fn new<Args, H>(given_to: &str, place: String, function: H) -> Self
    where
        Args: 'static,
        H: Handler<Start, Args, Output = Result<()>>,
    {
        let name = match &*short::<H>() {
            CLOSURE => place,
            name => format!("`{name}`"),
        };
        Self {
            what: format!("{name}, given to `App::{given_to}`,"),
            needs: H::needs(),
            run: erase(function, |done: Result<()>| done),
        }
    }

    pub async fn run(&self, clients: &Clients) -> Result<()> {
        self.run.call(&mut Start::default(), clients).await
    }

    /// Run it again and again, as a check of the service `name`.
    pub fn into_check(self, name: &str, clients: &Clients) -> HealthCheck {
        let clients = clients.clone();
        HealthCheck::new(name, move || {
            let (step, clients) = (self.clone(), clients.clone());
            async move { step.run(&clients).await.map_err(|error| error.reason()) }
        })
    }
}
