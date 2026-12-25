//! Who is calling, as the app's own function says it.

use std::sync::Arc;

use http::{HeaderMap, header};

use crate::auth::after_bearer;
use crate::clients::Clients;
use crate::context::Caller;
use crate::server::routes::handler::{Call, erase};
use crate::server::routes::{Argument, Handler, Needs, Request};
use crate::{Error, Result};

/// The app's own function, which turns a request into a [`Caller`] or into nobody.
#[derive(Clone)]
pub(crate) struct WhoIsCalling {
    call: Call<Request, Option<Caller>>,
    /// Shared, because every request with a caller clones it.
    pub(crate) needs: Arc<Needs>,
}

/// What it said about this request, so that it runs at most once.
#[derive(Clone)]
struct Known(Option<Caller>);

impl WhoIsCalling {
    pub(crate) fn new<H, Args>(function: H) -> Self
    where
        H: Handler<Request, Args, Output = Result<Option<Caller>>>,
        Args: 'static,
    {
        Self {
            call: erase(function, |caller: Result<Option<Caller>>| caller),
            needs: Arc::new(H::needs()),
        }
    }
}

impl Clients {
    /// Say how the app finds out who is calling. For an app that keeps its own `main`; others
    /// use `App::caller`.
    pub fn caller<Args: 'static>(
        &mut self,
        function: impl Handler<Request, Args, Output = Result<Option<Caller>>>,
    ) {
        self.insert(WhoIsCalling::new(function));
    }
}

/// Who is calling. `None` is nobody, and an error is one of the app's own function.
pub(crate) async fn who_is_calling(
    request: &mut Request,
    clients: &Clients,
) -> Result<Option<Caller>> {
    if let Some(Known(caller)) = request.extensions().get() {
        return Ok(caller.clone());
    }
    let who = clients.get::<WhoIsCalling>()?;
    let caller = who.call.call(request, clients).await?;
    if let Some(caller) = &caller {
        // The span of the request log has a place for it.
        tracing::Span::current().record("caller", caller.id());
    }
    request.extensions_mut().insert(Known(caller.clone()));
    Ok(caller)
}

/// Who is calling. Nobody is a 401.
impl Argument<Request> for Caller {
    fn needs(needs: &mut Needs) {
        needs.caller();
    }

    async fn take(request: &mut Request, clients: &Clients) -> Result<Self> {
        let caller = who_is_calling(request, clients).await?;
        caller.ok_or_else(|| Error::unauthorized("Authentication is required"))
    }
}

/// Who is calling, for a public route that also serves callers who are signed in.
impl Argument<Request> for Option<Caller> {
    fn needs(needs: &mut Needs) {
        needs.caller();
    }

    async fn take(request: &mut Request, clients: &Clients) -> Result<Self> {
        who_is_calling(request, clients).await
    }
}

/// The token in `Authorization: Bearer ...`, not checked yet.
///
/// The app's own function asks for it to find out who is calling. `None` when the request has
/// none, or has more than one, because then it is not clear who is calling.
#[derive(Clone, Default)]
pub struct Token(pub Option<String>);

impl Argument<Request> for Token {
    async fn take(request: &mut Request, _: &Clients) -> Result<Self> {
        Ok(Self(only_token(request.headers()).map(str::to_owned)))
    }
}

fn only_token(headers: &HeaderMap) -> Option<&str> {
    let mut values = headers.get_all(header::AUTHORIZATION).iter();
    let value = values.next().filter(|_| values.next().is_none())?;
    after_bearer(value.to_str().ok()?)
}

/// Not the token itself, which would end up in logs.
impl std::fmt::Debug for Token {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let text = self.0.as_ref().map(|_| "[hidden]");
        f.debug_tuple("Token").field(&text).finish()
    }
}
