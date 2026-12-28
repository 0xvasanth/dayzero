//! JSON that also follows the app's own rules.

use schemars::JsonSchema;
use serde::de::DeserializeOwned;
use validator::Validate;

use crate::clients::Clients;
use crate::server::routes::openapi::Operation;
use crate::server::routes::{Argument, Json, Needs, Request};
use crate::{Error, Result};

/// [`Json`], checked with the app's own rules before the handler sees it.
///
/// Values that break a rule are a 422 that lists every failed field.
///
/// The app writes its rules with the crate `validator`, and needs it in its own `Cargo.toml`:
/// `validator = { version = "0.21", features = ["derive"] }`. The rules are also what the description
/// of the API shows, see [`openapi`](crate::openapi), so the type needs `JsonSchema` as well, from the
/// crate `schemars`.
///
/// ```
/// use dayzero::server::routes::ValidJson;
/// use schemars::JsonSchema;
/// use validator::Validate;
///
/// #[derive(serde::Deserialize, JsonSchema, Validate)]
/// struct SignUp {
///     #[validate(email)]
///     email: String,
/// }
///
/// async fn sign_up(ValidJson(form): ValidJson<SignUp>) -> String { form.email }
/// ```
#[derive(Debug, Clone, Copy, Default)]
pub struct ValidJson<T>(pub T);

impl<T: DeserializeOwned + JsonSchema + Validate + Send> Argument<Request> for ValidJson<T> {
    fn needs(needs: &mut Needs) {
        needs.body::<Self>();
    }

    fn describe(operation: &mut Operation) {
        operation.body::<T>("application/json");
    }

    async fn take(request: &mut Request, clients: &Clients) -> Result<Self> {
        let Json(value) = Json::<T>::take(request, clients).await?;
        check(&value)?;
        Ok(Self(value))
    }
}

/// The one place that knows which library holds the rules.
pub(super) fn check(value: &impl Validate) -> Result<()> {
    value.validate().map_err(Error::from)
}
