//! Several clients of the same kind, such as two buckets or two databases.

use std::fmt;
use std::marker::PhantomData;
use std::ops::{Deref, DerefMut};

/// The name of one of several clients of the same kind, written on a type of the app's own.
///
/// ```
/// use dayzero::Name;
///
/// /// The database that reports read from, `database.named.reports` in the settings.
/// pub struct Reports;
///
/// impl Name for Reports {
///     const NAME: &'static str = "reports";
/// }
/// ```
pub trait Name: Send + Sync + 'static {
    /// The key under `named` in the section of the settings. It has only small letters, digits
    /// and `_`, such as `my_reports`. The settings refuse any other name, because no variable
    /// could reach its section, and in production a password has to come from one.
    const NAME: &'static str;
}

/// The client that stands directly in its section and needs no name.
#[derive(Debug, Clone, Copy)]
pub struct Main;

impl Name for Main {
    const NAME: &'static str = "";
}

/// A client with a name, for clients whose own type cannot carry one.
///
/// `Named<Reports, DbConn>` is the database `reports`, and is used like a `DbConn`.
pub struct Named<N, C> {
    client: C,
    name: PhantomData<fn(N)>,
}

impl<N: Name, C> Named<N, C> {
    /// Give `client` the name `N`.
    pub fn new(client: C) -> Self {
        Self {
            client,
            name: PhantomData,
        }
    }

    /// The client without its name.
    pub fn into_inner(self) -> C {
        self.client
    }
}

impl<N, C: Clone> Clone for Named<N, C> {
    fn clone(&self) -> Self {
        Self {
            client: self.client.clone(),
            name: PhantomData,
        }
    }
}

impl<N, C> Deref for Named<N, C> {
    type Target = C;

    fn deref(&self) -> &C {
        &self.client
    }
}

impl<N, C> DerefMut for Named<N, C> {
    fn deref_mut(&mut self) -> &mut C {
        &mut self.client
    }
}

impl<N: Name, C: fmt::Debug> fmt::Debug for Named<N, C> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {:?}", N::NAME, self.client)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Reports;

    impl Name for Reports {
        const NAME: &'static str = "reports";
    }

    #[test]
    fn a_named_client_is_used_like_the_client_itself() {
        let mut client: Named<Reports, String> = Named::new("pool".to_owned());
        client.push_str(" of 5");
        assert_eq!(client.len(), 9);
        assert_eq!(format!("{client:?}"), r#"reports: "pool of 5""#);
        assert_eq!(client.clone().into_inner(), "pool of 5");
    }
}
