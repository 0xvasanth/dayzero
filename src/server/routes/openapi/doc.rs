//! A handler together with its description.

use std::marker::PhantomData;

use crate::Result;
use crate::clients::Clients;
use crate::server::routes::openapi::{DescribeAnswer, Operation};
use crate::server::routes::{Handler, Needs, Request};

/// A handler that says what it answers. [`doc`](fn@doc) makes one.
#[must_use = "hand it to `Routes::get` or one of the others"]
pub struct Doc<H, Args> {
    handler: H,
    pub(super) operation: Operation,
    args: PhantomData<fn(Args)>,
}

/// Describe the answer of `handler` by the type that it returns.
///
/// Its checked arguments are described without this as well. See the [module](self::super) for an
/// example, and [`doc!`](macro@super::doc) for what the comment above the handler says.
pub fn doc<H, Args>(handler: H) -> Doc<H, Args>
where
    H: Handler<Request, Args, Output: DescribeAnswer>,
{
    let mut operation = handler.operation();
    operation.answer = Some(H::Output::describe());
    Doc {
        handler,
        operation,
        args: PhantomData,
    }
}

impl<H: Clone, Args> Clone for Doc<H, Args> {
    fn clone(&self) -> Self {
        Self {
            handler: self.handler.clone(),
            operation: self.operation.clone(),
            args: PhantomData,
        }
    }
}

/// The arguments of a [`Doc`], which keep it apart from a function.
pub struct Documented<Args>(PhantomData<fn(Args)>);

impl<H, Args> Handler<Request, Documented<Args>> for Doc<H, Args>
where
    H: Handler<Request, Args>,
    Args: 'static,
{
    type Output = H::Output;

    fn needs() -> Needs {
        H::needs()
    }

    fn operation(&self) -> Operation {
        self.operation.clone()
    }

    async fn call(self, from: &mut Request, clients: &Clients) -> Result<Self::Output> {
        self.handler.call(from, clients).await
    }
}
