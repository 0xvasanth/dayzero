//! A handler together with its description.

use std::marker::PhantomData;
use std::sync::Arc;

use serde_json::Value;

use crate::Result;
use crate::clients::Clients;
use crate::server::routes::openapi::{DescribeAnswer, Operation};
use crate::server::routes::{Handler, Needs, Request};

/// A handler that says what it answers. [`doc`] makes one.
#[must_use = "hand it to `Routes::get` or one of the others"]
pub struct Doc<H, Args> {
    handler: H,
    operation: Operation,
    args: PhantomData<fn(Args)>,
}

/// Describe the answer of `handler` by the type that it returns.
///
/// Its checked arguments are described without this as well. See the [module](self::super) for an
/// example.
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

impl<H, Args> Doc<H, Args> {
    /// One line that says what the route does.
    pub fn summary(mut self, text: impl Into<String>) -> Self {
        self.operation.summary = Some(text.into());
        self
    }

    /// The name of a file in the form that the handler reads with [`Upload`](crate::Upload).
    pub fn file(mut self, field: impl Into<String>) -> Self {
        let files = self.operation.form.get_or_insert_default();
        files.push(field.into());
        self
    }

    /// Change the finished operation, for everything of OpenAPI that has no method here.
    ///
    /// Nothing checks what it says, so a test should compare it with a real answer.
    ///
    /// ```
    /// use dayzero::openapi::doc;
    /// use dayzero::prelude::*;
    ///
    /// async fn list() -> String { "all notes".into() }
    ///
    /// let old = doc(list).edit(|operation| operation["deprecated"] = true.into());
    /// let routes = Routes::new("/notes").get("/", old, Access::Public);
    /// let file = routes.openapi("Notes", "1.0.0");
    /// assert_eq!(file["paths"]["/notes"]["get"]["deprecated"], true);
    /// ```
    pub fn edit(mut self, change: impl Fn(&mut Value) + Send + Sync + 'static) -> Self {
        self.operation.edits.push(Arc::new(change));
        self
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
