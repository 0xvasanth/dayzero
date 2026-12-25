//! Who may call a route.

use std::fmt;

use http::{HeaderValue, StatusCode, header};

use crate::clients::Clients;
use crate::server::middleware::Next;
use crate::server::routes::arguments::who_is_calling;
use crate::server::routes::{IntoResponse, Request, Response};
use crate::{Error, Result};

/// Who may call a route.
///
/// Every route says it, so nobody makes one public by forgetting something. Who is calling
/// is decided by the app's own function, see `App::caller`.
///
/// ```
/// use dayzero::Access;
///
/// assert_eq!(Access::needs("notes:write").to_string(), "needs notes:write");
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Access {
    /// Anyone, also without signing in.
    Public,
    /// Everyone who is signed in.
    SignedIn,
    /// Callers with this permission. Write it as [`Access::needs`].
    #[doc(hidden)]
    Needs(&'static str),
}

impl Access {
    /// Callers with this permission, such as `notes:write`.
    pub const fn needs(permission: &'static str) -> Self {
        Self::Needs(permission)
    }

    /// Let only requests through to `next` whose caller may do this.
    pub(crate) fn guard(self, next: Next, clients: &Clients) -> Next {
        if self == Self::Public {
            return next;
        }
        let clients = clients.clone();
        Next::new(move |mut request| {
            let (next, clients) = (next.clone(), clients.clone());
            async move {
                match self.check(&mut request, &clients).await {
                    Ok(()) => next.run(request).await,
                    Err(error) => refuse(error),
                }
            }
        })
    }

    async fn check(self, request: &mut Request, clients: &Clients) -> Result<()> {
        let caller = who_is_calling(request, clients).await?;
        match (self, caller) {
            (Self::Public, _) | (Self::SignedIn, Some(_)) => Ok(()),
            (Self::Needs(permission), Some(caller)) if caller.may(permission) => Ok(()),
            (_, Some(_)) => Err(Error::forbidden("You may not do this")),
            (_, None) => Err(Error::unauthorized("Authentication is required")),
        }
    }
}

/// HTTP asks for a hint how to sign in beside every 401.
fn refuse(error: Error) -> Response {
    let mut response = error.into_response();
    if response.status() == StatusCode::UNAUTHORIZED {
        let headers = response.headers_mut();
        headers
            .entry(header::WWW_AUTHENTICATE)
            .or_insert(HeaderValue::from_static("Bearer"));
    }
    response
}

impl fmt::Display for Access {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Public => f.write_str("public"),
            Self::SignedIn => f.write_str("signed in"),
            Self::Needs(permission) => write!(f, "needs {permission}"),
        }
    }
}
