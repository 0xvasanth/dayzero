//! A web form that also follows the app's own rules.

use schemars::JsonSchema;
use serde::de::DeserializeOwned;
use validator::Validate;

use crate::Result;
use crate::clients::Clients;
use crate::server::routes::arguments::form::FORM;
use crate::server::routes::arguments::valid_json::check;
use crate::server::routes::openapi::Operation;
use crate::server::routes::{Argument, Form, Needs, Request};

/// [`Form`], checked with the app's own rules before the handler sees it.
///
/// It works like [`ValidJson`](crate::ValidJson).
///
/// ```
/// use dayzero::server::routes::ValidForm;
/// use schemars::JsonSchema;
/// use validator::Validate;
///
/// #[derive(serde::Deserialize, JsonSchema, Validate)]
/// struct SignUp {
///     #[validate(email)]
///     email: String,
/// }
///
/// async fn sign_up(ValidForm(form): ValidForm<SignUp>) -> String { form.email }
/// ```
#[derive(Debug, Clone, Copy, Default)]
pub struct ValidForm<T>(pub T);

impl<T: DeserializeOwned + JsonSchema + Validate + Send> Argument<Request> for ValidForm<T> {
    fn needs(needs: &mut Needs) {
        needs.body::<Self>();
    }

    fn describe(operation: &mut Operation) {
        operation.body::<T>(FORM);
    }

    async fn take(request: &mut Request, clients: &Clients) -> Result<Self> {
        let Form(value) = Form::<T>::take(request, clients).await?;
        check(&value)?;
        Ok(Self(value))
    }
}
