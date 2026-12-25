//! The id that ties together everything done for one request, also in jobs and other services.

use std::fmt;

/// Header that carries the request ID in and out of a service.
pub const REQUEST_ID_HEADER: &str = "x-request-id";

tokio::task_local! {
    static CURRENT: RequestId;
}

/// The id of one request. It is the same in every log line, job and call to another service that
/// belongs to the request.
///
/// ```
/// use dayzero::context::RequestId;
///
/// # #[tokio::main(flavor = "current_thread")]
/// # async fn main() {
/// let id = RequestId("req-1".into());
/// id.clone().scope(async move {
///     assert_eq!(RequestId::current(), Some(id.clone()));
///
///     // A task of its own does not know the request, so take the id along.
///     tokio::spawn(id.scope(async {
///         assert_eq!(RequestId::current().unwrap().0, "req-1");
///     }))
///     .await
///     .unwrap();
/// })
/// .await;
/// # }
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestId(pub String);

impl RequestId {
    /// The id of the request or job that this code runs for.
    ///
    /// `None` outside of one, and in a task started with `tokio::spawn`, which does not know
    /// who started it. Run such a task inside [`scope`](Self::scope), or start it with
    /// [`Shutdown::spawn`](crate::runtime::Shutdown::spawn), which takes the id along.
    pub fn current() -> Option<Self> {
        CURRENT.try_with(Clone::clone).ok()
    }

    /// Run `work` for this id. Every HTTP call made in it passes the id on.
    pub fn scope<F: Future>(self, work: F) -> impl Future<Output = F::Output> {
        CURRENT.scope(self, work)
    }
}

impl fmt::Display for RequestId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(text: &str) -> RequestId {
        RequestId(text.into())
    }

    #[tokio::test]
    async fn the_inner_id_holds_until_its_work_ends() {
        assert_eq!(RequestId::current(), None);
        let work = async {
            let inner = id("inner").scope(async {
                tokio::task::yield_now().await;
                RequestId::current()
            });
            assert_eq!(inner.await, Some(id("inner")));
            assert_eq!(RequestId::current(), Some(id("outer")));
        };
        id("outer").scope(work).await;
        assert_eq!(RequestId::current(), None);
    }

    #[tokio::test]
    async fn two_requests_on_one_thread_do_not_mix() {
        let request = |name: &'static str| {
            id(name).scope(async move {
                for _ in 0..3 {
                    assert_eq!(RequestId::current(), Some(id(name)));
                    tokio::task::yield_now().await;
                }
            })
        };
        tokio::join!(request("a"), request("b"));
    }
}
