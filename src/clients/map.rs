//! The clients of one running app, found by their type.

use std::any::{Any, TypeId, type_name};
use std::fmt;
use std::sync::Arc;

use crate::error::ErrorCode;
use crate::{Error, Result};

/// Every client and value that the handlers of an app can ask for.
///
/// `App` fills it at start. An app that keeps its own `main` fills it itself:
///
/// ```
/// use dayzero::Clients;
///
/// #[derive(Clone)]
/// struct Greeting(&'static str);
///
/// let mut clients = Clients::default();
/// clients.insert(Greeting("hello"));
/// assert_eq!(clients.get::<Greeting>()?.0, "hello");
/// # Ok::<(), dayzero::Error>(())
/// ```
///
/// It is cheap to clone. A clone does not see what is inserted into the original later.
#[derive(Clone, Default)]
pub struct Clients {
    /// An app has a few dozen at most, so looking through a list is as fast as hashing.
    list: Arc<Vec<Client>>,
}

#[derive(Clone)]
struct Client {
    kind: TypeId,
    name: String,
    type_name: &'static str,
    value: Arc<dyn Any + Send + Sync>,
}

impl Clients {
    /// Add a client or a value of your own. It replaces the one of the same type.
    pub fn insert<C: Clone + Send + Sync + 'static>(&mut self, client: C) {
        self.insert_named("", client);
    }

    /// Add one of several clients of the same type.
    pub fn insert_named<C: Clone + Send + Sync + 'static>(&mut self, name: &str, client: C) {
        let client = Client {
            kind: TypeId::of::<C>(),
            name: name.to_owned(),
            type_name: type_name::<C>(),
            value: Arc::new(client),
        };
        let list = Arc::make_mut(&mut self.list);
        match list.iter_mut().find(|known| known.is(client.kind, name)) {
            Some(known) => *known = client,
            None => list.push(client),
        }
    }

    /// The client of the type `C`.
    pub fn get<C: Clone + Send + Sync + 'static>(&self) -> Result<C> {
        self.named("")
    }

    /// The client `name` of several of the type `C`.
    pub fn named<C: Clone + Send + Sync + 'static>(&self, name: &str) -> Result<C> {
        let client = self.try_named(name);
        client.ok_or_else(|| missing(type_name::<C>(), name))
    }

    /// The client of the type `C`, if there is one.
    pub fn try_get<C: Clone + Send + Sync + 'static>(&self) -> Option<C> {
        self.try_named("")
    }

    /// Every client of the type `C`, with a name or without.
    #[cfg(any(feature = "seaorm", feature = "kafka"))]
    pub(crate) fn all<C: Clone + 'static>(&self) -> Vec<C> {
        let values = self.list.iter().map(|client| &client.value);
        values
            .filter_map(|value| value.downcast_ref().cloned())
            .collect()
    }

    fn try_named<C: Clone + Send + Sync + 'static>(&self, name: &str) -> Option<C> {
        let client = self.find(TypeId::of::<C>(), name)?;
        client.value.downcast_ref().cloned()
    }

    /// Whether an argument gets what it needs. `own` is the type that the handler names, and
    /// `kind` and `name` are what the settings set up for it.
    pub(crate) fn has(&self, own: TypeId, kind: TypeId, name: &str) -> bool {
        self.find(own, "").is_some() || self.find(kind, name).is_some()
    }

    /// The client that carries its name in its own type: the `Own` that the app added itself, or
    /// else the `C` that the settings call `name`.
    pub(crate) fn wrapped<Own, C>(&self, name: &str, wrap: fn(C) -> Own) -> Result<Own>
    where
        Own: Clone + Send + Sync + 'static,
        C: Clone + Send + Sync + 'static,
    {
        match self.try_get::<Own>() {
            Some(own) => Ok(own),
            None => self.named(name).map(wrap),
        }
    }

    fn find(&self, kind: TypeId, name: &str) -> Option<&Client> {
        self.list.iter().find(|client| client.is(kind, name))
    }
}

impl Client {
    fn is(&self, kind: TypeId, name: &str) -> bool {
        self.kind == kind && self.name == name
    }
}

/// `App` and `Routes::connect` check this at start, so a request does not get here.
fn missing(client: &str, name: &str) -> Error {
    tracing::error!(
        client,
        name,
        "a handler asks for a client that is not set up"
    );
    Error::new(ErrorCode::InternalServerError, "Something went wrong")
}

impl fmt::Debug for Clients {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let name = |client: &Client| match client.name.as_str() {
            "" => client.type_name.to_owned(),
            name => format!("{} `{name}`", client.type_name),
        };
        f.debug_set().entries(self.list.iter().map(name)).finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clients_are_found_by_type_and_name() {
        let mut clients = Clients::default();
        clients.insert(1_u8);
        clients.insert_named("second", 2_u8);
        clients.insert("text");
        assert_eq!(clients.get::<u8>().unwrap(), 1);
        assert_eq!(clients.named::<u8>("second").unwrap(), 2);
        assert_eq!(clients.get::<&str>().unwrap(), "text");
        assert_eq!(clients.named::<u8>("third").unwrap_err().status, 500);
        assert_eq!(clients.get::<u16>().unwrap_err().status, 500);
        assert_eq!(clients.try_get::<u16>(), None);
        #[cfg(any(feature = "seaorm", feature = "kafka"))]
        assert_eq!(clients.all::<u8>(), [1, 2]);
    }

    #[test]
    fn a_client_whose_type_has_a_name_comes_from_the_app_or_else_from_the_settings() {
        #[derive(Clone, Debug, PartialEq)]
        struct Second(u8);

        let has =
            |clients: &Clients| clients.has(TypeId::of::<Second>(), TypeId::of::<u8>(), "second");
        let mut clients = Clients::default();
        clients.insert(1_u8);
        assert!(!has(&clients), "the main one is another client");
        assert!(clients.wrapped("second", Second).is_err());
        clients.insert_named("second", 2_u8);
        assert!(has(&clients));
        assert_eq!(clients.wrapped("second", Second).unwrap(), Second(2));
        clients.insert(Second(3));
        assert_eq!(clients.wrapped("second", Second).unwrap(), Second(3));
    }

    #[test]
    fn a_second_client_of_the_same_type_replaces_the_first_but_not_in_older_clones() {
        let mut clients = Clients::default();
        clients.insert(1_u8);
        let before = clients.clone();
        clients.insert(2_u8);
        assert_eq!(clients.get::<u8>().unwrap(), 2);
        assert_eq!(before.get::<u8>().unwrap(), 1);
    }
}
