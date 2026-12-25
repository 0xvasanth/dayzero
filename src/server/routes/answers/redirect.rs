//! Sending the client to another address.

use http::{StatusCode, header};

use crate::server::routes::{IntoResponse, Response};

/// Sends the client to another address.
///
/// ```
/// use dayzero::server::routes::Redirect;
///
/// async fn after_sign_in() -> Redirect {
///     Redirect::to("/notes")
/// }
/// ```
///
/// Do not send a caller to an address from the request without checking it. Someone could use
/// a link to your app to lead people to theirs.
#[derive(Debug, Clone, PartialEq, Eq)]
#[must_use = "return it from the handler"]
pub struct Redirect {
    status: StatusCode,
    address: String,
}

impl Redirect {
    /// The client asks for `address` with `GET`, also after a form (303).
    pub fn to(address: impl Into<String>) -> Self {
        Self::new(StatusCode::SEE_OTHER, address)
    }

    /// The client repeats the same request at `address`, this time only (307).
    pub fn temporary(address: impl Into<String>) -> Self {
        Self::new(StatusCode::TEMPORARY_REDIRECT, address)
    }

    /// The address has moved. Browsers remember it, so it is hard to take back (308).
    pub fn permanent(address: impl Into<String>) -> Self {
        Self::new(StatusCode::PERMANENT_REDIRECT, address)
    }

    fn new(status: StatusCode, address: impl Into<String>) -> Self {
        let address = address.into();
        Self { status, address }
    }
}

impl IntoResponse for Redirect {
    fn into_response(self) -> Response {
        (self.status, [(header::LOCATION, self.address)], ()).into_response()
    }
}
