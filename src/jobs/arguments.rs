//! What starts a job, and how its handler asks for it.

use crate::Result;
use crate::clients::Clients;
use crate::error::ErrorCode;
use crate::server::routes::Argument;

/// What starts a job: its content, and the facts about this try.
///
/// The handler of a job for `T` is a `Handler<Message<T>, ...>`, so a handler that expects
/// another content does not compile.
pub struct Message<T> {
    content: Option<T>,
    attempt: u32,
}

impl<T> Message<T> {
    pub(crate) fn new(content: T, attempt: u32) -> Self {
        Self {
            content: Some(content),
            attempt,
        }
    }
}

/// The content of the job, as it was sent.
#[derive(Debug, Clone, Copy, Default)]
pub struct Job<T>(pub T);

impl<T: Send> Argument<Message<T>> for Job<T> {
    async fn take(message: &mut Message<T>, _: &Clients) -> Result<Self> {
        let content = message.content.take();
        content.map(Self).ok_or_else(|| {
            tracing::error!("a job asks for its content more than once");
            crate::Error::new(ErrorCode::InternalServerError, "Something went wrong")
        })
    }
}

/// Which try of the job this is, counted from 1.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Attempt(pub u32);

impl<T: Send> Argument<Message<T>> for Attempt {
    async fn take(message: &mut Message<T>, _: &Clients) -> Result<Self> {
        Ok(Self(message.attempt))
    }
}
