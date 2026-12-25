//! What a layer put into the request.

use std::any::type_name;

use crate::clients::Clients;
use crate::error::ErrorCode;
use crate::server::routes::{Argument, Request};
use crate::{Error, Result};

/// A value that a layer put into the request, with `request.extensions_mut().insert(value)`.
///
/// If no layer did, that is a mistake in the code: it is logged, and the caller gets a 500.
#[derive(Debug, Clone, Copy, Default)]
pub struct Extension<T>(pub T);

impl<T: Clone + Send + Sync + 'static> Argument<Request> for Extension<T> {
    async fn take(request: &mut Request, _: &Clients) -> Result<Self> {
        let value = request.extensions().get().cloned();
        value.map(Self).ok_or_else(|| {
            let wanted = type_name::<T>();
            tracing::error!(wanted, "no layer of the route puts this into the request");
            Error::new(ErrorCode::InternalServerError, "Something went wrong")
        })
    }
}
