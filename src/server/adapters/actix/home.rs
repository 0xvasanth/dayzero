//! Keeps connections on the main runtime, while Actix runs handlers on small ones of its own.

use std::cell::RefCell;
use std::future::poll_fn;
use std::pin::Pin;
use std::rc::Rc;
use std::task::Poll;

use tokio::runtime::Handle;

/// The main runtime. Each thread has a count of its own, because threads that count the same
/// thing for every request slow each other down.
pub(super) type Home = Option<Rc<Handle>>;

thread_local! {
    /// The main runtime of the app whose requests this thread answers.
    static HOME: RefCell<Home> = const { RefCell::new(None) };
}

/// Say which runtime [`inside`] uses on this thread.
pub(super) fn set(home: Option<Handle>) -> Home {
    let home = home.map(Rc::new);
    HOME.with(|known| (*known.borrow_mut()).clone_from(&home));
    home
}

/// Wrap a call to a client of dayzero in a handler that is written directly in Actix.
///
/// Actix runs several small runtimes, and a connection opened in one of them breaks when that
/// one stops. `work` runs on the same thread as before, but what it opens belongs to the
/// runtime that the app's clients were connected on.
///
/// `work` cannot call `actix_web::rt::spawn`, which only works outside of it.
///
/// ```
/// # async fn read_note() -> String { "text".into() }
/// async fn old_handler() -> String {
///     dayzero::actix::inside(read_note()).await
/// }
/// ```
pub async fn inside<F: Future>(work: F) -> F::Output {
    let home = HOME.with(|home| home.borrow().clone());
    Inside::new(work, home).finish().await
}

/// Something that is polled and dropped inside the context of its runtime. Dropping counts: a
/// database connection returns to its pool in a task that it spawns when it is dropped.
pub(super) struct Inside<T> {
    work: Option<Pin<Box<T>>>,
    home: Home,
}

impl<T> Inside<T> {
    pub fn new(work: T, home: Home) -> Self {
        Self {
            work: Some(Box::pin(work)),
            home,
        }
    }

    /// Poll it. It is dropped as soon as `is_done` says so.
    pub fn poll<R>(
        &mut self,
        poll: impl FnOnce(Pin<&mut T>) -> R,
        is_done: impl FnOnce(&R) -> bool,
    ) -> Option<R> {
        let work = self.work.as_mut()?;
        let _home = self.home.as_ref().map(|home| home.enter());
        let result = poll(work.as_mut());
        if is_done(&result) {
            self.work = None;
        }
        Some(result)
    }
}

impl<T: Future> Inside<T> {
    pub async fn finish(mut self) -> T::Output {
        poll_fn(move |cx| {
            let result = self.poll(|work| work.poll(cx), Poll::is_ready);
            result.expect("a future is not polled after it is ready")
        })
        .await
    }
}

impl<T> Drop for Inside<T> {
    fn drop(&mut self) {
        if self.work.is_some() {
            let _home = self.home.as_ref().map(|home| home.enter());
            self.work = None;
        }
    }
}
