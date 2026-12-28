//! A web form without files.

use serde::de::DeserializeOwned;

use crate::clients::Clients;
use crate::error::ErrorCode;
use crate::server::routes::arguments::body;
use crate::server::routes::{Argument, Needs, Request};
use crate::{Error, Result};

pub(super) const FORM: &str = "application/x-www-form-urlencoded";

/// The body of the request, read as a web form without files. For one with files there is
/// [`Upload`](crate::server::routes::Upload).
///
/// A list gets every value of a repeated field. A form that does not fit `T` is a 422,
/// another content type is a 415, and a body over the limit is a 413.
#[derive(Debug, Clone, Copy, Default)]
pub struct Form<T>(pub T);

impl<T: DeserializeOwned + Send> Argument<Request> for Form<T> {
    fn needs(needs: &mut Needs) {
        needs.body::<Self>();
    }

    async fn take(request: &mut Request, _: &Clients) -> Result<Self> {
        if body::media_type(request.headers()) != FORM {
            return Err(body::unexpected_type(FORM));
        }
        let text = body::read(request).await?;
        serde_html_form::from_bytes(&text)
            .map(Self)
            .map_err(|error| Error::new(ErrorCode::ValidationError, error.to_string()))
    }
}
