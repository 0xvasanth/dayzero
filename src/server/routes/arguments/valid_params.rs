//! The values in an address that also follow the app's own rules.

use schemars::JsonSchema;
use serde::de::DeserializeOwned;
use validator::Validate;

use crate::Result;
use crate::clients::Clients;
use crate::server::routes::arguments::valid_json::check;
use crate::server::routes::openapi::Operation;
use crate::server::routes::{Argument, Needs, Path, Query, Request};

/// [`Query`], checked with the app's own rules before the handler sees it.
///
/// It works like [`ValidJson`](crate::ValidJson), and takes
/// [`PageParams`](crate::types::PageParams) and [`CursorParams`](crate::types::CursorParams) too.
///
/// ```
/// use dayzero::server::routes::ValidQuery;
/// use schemars::JsonSchema;
/// use validator::Validate;
///
/// #[derive(serde::Deserialize, JsonSchema, Validate)]
/// struct Search {
///     #[validate(length(min = 3))]
///     text: String,
/// }
///
/// async fn search(ValidQuery(search): ValidQuery<Search>) -> String { search.text }
/// ```
#[derive(Debug, Clone, Copy, Default)]
pub struct ValidQuery<T>(pub T);

impl<T: DeserializeOwned + JsonSchema + Validate + Send> Argument<Request> for ValidQuery<T> {
    fn describe(operation: &mut Operation) {
        operation.query::<T>();
    }

    async fn take(request: &mut Request, clients: &Clients) -> Result<Self> {
        let Query(value) = Query::<T>::take(request, clients).await?;
        check(&value)?;
        Ok(Self(value))
    }
}

/// [`Path`], checked with the app's own rules before the handler sees it.
///
/// It works like [`ValidJson`](crate::ValidJson). `T` is a struct with a field for each name in the
/// address.
///
/// ```
/// use dayzero::server::routes::ValidPath;
/// use schemars::JsonSchema;
/// use validator::Validate;
///
/// /// `/projects/{project}/notes/{id}`
/// #[derive(serde::Deserialize, JsonSchema, Validate)]
/// struct NotePath {
///     #[validate(length(max = 20))]
///     project: String,
///     #[validate(range(min = 1))]
///     id: i64,
/// }
///
/// async fn show(ValidPath(path): ValidPath<NotePath>) -> String {
///     format!("note {} of {}", path.id, path.project)
/// }
/// ```
#[derive(Debug, Clone, Copy, Default)]
pub struct ValidPath<T>(pub T);

impl<T: DeserializeOwned + JsonSchema + Validate + Send> Argument<Request> for ValidPath<T> {
    fn needs(needs: &mut Needs) {
        needs.path();
    }

    fn describe(operation: &mut Operation) {
        operation.path::<T>();
    }

    async fn take(request: &mut Request, clients: &Clients) -> Result<Self> {
        let Path(value) = Path::<T>::take(request, clients).await?;
        check(&value)?;
        Ok(Self(value))
    }
}
