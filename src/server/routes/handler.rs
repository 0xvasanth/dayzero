//! Handlers: async functions whose arguments say what they need.

use std::marker::PhantomData;
use std::sync::Arc;

use futures::future::BoxFuture;

use crate::Result;
use crate::clients::Clients;
use crate::server::routes::{Argument, Needs};

/// An async function that asks for up to ten [`Argument`]s.
///
/// The same trait covers routes, jobs and the functions that run at start. They differ in
/// `S`, which is what starts the handler, and in what the function returns. `Args` only
/// keeps the implementations apart.
#[diagnostic::on_unimplemented(
    message = "this function cannot be a handler here",
    label = "not a handler",
    note = "a handler is an `async fn` with up to ten arguments, given by its name without `()`",
    note = "each argument has to implement `Argument<{S}>`: `Json<T>`, `Form<T>`, `Query<T>` and `Path<T>` do if `T` is `Deserialize`, and `State<T>` if `T` is `Clone`",
    note = "`Json`, `Path` and other parts of a request work only in routes, and `Job` only in jobs",
    note = "it must not hold something across an `.await` that is tied to one thread, such as an `Rc` or the guard of a `std::sync::Mutex`",
    note = "to see what is wrong with one argument, write `let _ = <TheArgument as dayzero::Argument<dayzero::Request>>::take;` for a route"
)]
pub trait Handler<S, Args>: Clone + Send + Sync + 'static {
    /// What the function returns.
    type Output: Send;

    /// Everything its arguments need.
    fn needs() -> Needs;

    /// What the description of the API says about it.
    #[doc(hidden)]
    #[cfg(feature = "openapi")]
    fn operation(&self) -> crate::server::routes::openapi::Operation {
        Default::default()
    }

    /// Read the arguments in order, then call the function. The first argument that cannot
    /// be read ends the call.
    fn call(
        self,
        from: &mut S,
        clients: &Clients,
    ) -> impl Future<Output = Result<Self::Output>> + Send;
}

/// A handler that no longer shows its arguments: it is started by `S` and ends with `T`.
pub(crate) type Call<S, T> = Arc<dyn Calls<S, T>>;

pub(crate) trait Calls<S, T>: Send + Sync {
    fn call<'a>(&self, from: &'a mut S, clients: &'a Clients) -> BoxFuture<'a, Result<T>>;
}

struct Erased<H, O, T, Args> {
    handler: H,
    finish: fn(O) -> Result<T>,
    args: PhantomData<fn(Args)>,
}

/// Hide the arguments of `handler`. `finish` turns what it returns into the result.
pub(crate) fn erase<S, T, H, Args>(handler: H, finish: fn(H::Output) -> Result<T>) -> Call<S, T>
where
    H: Handler<S, Args, Output: 'static>,
    S: Send + 'static,
    T: 'static,
    Args: 'static,
{
    Arc::new(Erased {
        handler,
        finish,
        args: PhantomData,
    })
}

impl<S, T, H, Args> Calls<S, T> for Erased<H, H::Output, T, Args>
where
    H: Handler<S, Args, Output: 'static>,
    S: Send,
    T: 'static,
{
    fn call<'a>(&self, from: &'a mut S, clients: &'a Clients) -> BoxFuture<'a, Result<T>> {
        let (handler, finish) = (self.handler.clone(), self.finish);
        Box::pin(async move { finish(handler.call(from, clients).await?) })
    }
}

macro_rules! handler {
    ($($arg:ident)*) => {
        #[allow(non_snake_case, unused_mut, unused_variables)]
        impl<S, F, Fut, $($arg),*> Handler<S, ($($arg,)*)> for F
        where
            S: Send,
            F: Fn($($arg),*) -> Fut + Clone + Send + Sync + 'static,
            Fut: Future<Output: Send> + Send,
            $($arg: Argument<S>,)*
        {
            type Output = Fut::Output;

            fn needs() -> Needs {
                let mut needs = Needs::default();
                $($arg::needs(&mut needs);)*
                needs
            }

            #[cfg(feature = "openapi")]
            fn operation(&self) -> crate::server::routes::openapi::Operation {
                let mut operation = Default::default();
                $($arg::describe(&mut operation);)*
                operation
            }

            async fn call(self, from: &mut S, clients: &Clients) -> Result<Fut::Output> {
                $(let $arg = $arg::take(from, clients).await?;)*
                Ok(self($($arg),*).await)
            }
        }
    };
}

handler!();
handler!(A);
handler!(A B);
handler!(A B C);
handler!(A B C D);
handler!(A B C D E);
handler!(A B C D E G);
handler!(A B C D E G H);
handler!(A B C D E G H I);
handler!(A B C D E G H I J);
handler!(A B C D E G H I J K);
