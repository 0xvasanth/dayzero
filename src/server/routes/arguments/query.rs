//! The part of the address after the `?`.

use serde::de::DeserializeOwned;

use crate::clients::Clients;
use crate::error::ErrorCode;
use crate::server::routes::{Argument, Request};
use crate::{Error, Result};

/// The part of the address after the `?`, read into a struct. A list gets every value of a
/// repeated key. A value that does not fit is a 422.
///
/// ```
/// use dayzero::Query;
///
/// /// `?tag=new&tag=red&page=2`
/// #[derive(serde::Deserialize)]
/// struct Search {
///     #[serde(default)]
///     tag: Vec<String>,
///     page: Option<u32>,
/// }
///
/// async fn search(Query(search): Query<Search>) -> String {
///     format!("{} on page {}", search.tag.join(" and "), search.page.unwrap_or(1))
/// }
/// ```
#[derive(Debug, Clone, Copy, Default)]
pub struct Query<T>(pub T);

impl<T: DeserializeOwned + Send> Argument<Request> for Query<T> {
    async fn take(request: &mut Request, _: &Clients) -> Result<Self> {
        let query = request.uri().query().unwrap_or_default();
        serde_html_form::from_str(query)
            .map(Self)
            .map_err(|error| Error::new(ErrorCode::ValidationError, error.to_string()))
    }
}
