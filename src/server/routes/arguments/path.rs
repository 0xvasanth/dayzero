//! The values in the address of a route.

use serde::de::DeserializeOwned;

use crate::clients::Clients;
use crate::error::ErrorCode;
use crate::server::routes::param_error::ParamError;
use crate::server::routes::params::Params;
use crate::server::routes::{Argument, Needs, Request};
use crate::{Error, Result};

/// The values in the address, such as `{id}`.
///
/// `Path<i64>` for one value, `Path<(String, i64)>` for several in their order, or a struct
/// with a field for each name. A value that does not fit is a 422. A type that never fits the
/// address is a mistake in the code: it is logged, and is a 500.
#[derive(Debug, Clone, Copy, Default)]
pub struct Path<T>(pub T);

impl<T: DeserializeOwned + Send> Argument<Request> for Path<T> {
    fn needs(needs: &mut Needs) {
        needs.path();
    }

    async fn take(request: &mut Request, _: &Clients) -> Result<Self> {
        let params = request.extensions().get::<Params>().cloned();
        params
            .unwrap_or_default()
            .read()
            .map(Self)
            .map_err(|error| match error {
                ParamError::Value(text) => Error::new(ErrorCode::ValidationError, text),
                ParamError::Mistake(error) => {
                    tracing::error!(error, "a `Path` does not fit the address of its route");
                    Error::new(ErrorCode::InternalServerError, "Something went wrong")
                }
            })
    }
}
