//! How large a body may be.

use crate::server::middleware::Layer;
use crate::server::routes::{BodyLimit, Request};

/// Limit how many bytes an argument reads from the body of a request. A larger body is a 413.
///
/// The innermost limit wins, so a group of routes can allow more or less than the setting
/// `server.body_limit_bytes`. It covers the arguments that collect the body, such as `Json`, and
/// each file of an `Upload` that has no limit of its own, but not `Body`, which hands everything
/// on as it arrives.
///
/// A client that is still sending when it is refused gets about a second to finish. After that it
/// is cut off, and may miss the answer.
///
/// ```
/// use bytes::Bytes;
/// use dayzero::{Access, Routes, server::middleware::body_limit};
///
/// let routes = Routes::new("/notes")
///     .post("/import", async |file: Bytes| file.len().to_string(), Access::SignedIn)
///     .layer(body_limit(50 << 20));
/// # assert_eq!(routes.table()[0].layers, ["body_limit(52428800)"]);
/// ```
pub fn body_limit(bytes: usize) -> Layer {
    let name = format!("body_limit({bytes})");
    Layer::from_fn(name, move |mut request: Request, next| {
        request.extensions_mut().insert(BodyLimit(bytes));
        next.run(request)
    })
}
