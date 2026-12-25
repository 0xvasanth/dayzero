//! Answers that nobody may keep.

use http::{HeaderValue, header};

use crate::server::middleware::Layer;

/// Send `Cache-Control: no-store`, for answers with personal data. A header that the handler
/// has set is kept.
pub fn no_store() -> Layer {
    Layer::from_fn("no_store", |request, next| async move {
        let mut response = next.run(request).await;
        response
            .headers_mut()
            .entry(header::CACHE_CONTROL)
            .or_insert(HeaderValue::from_static("no-store"));
        response
    })
}
