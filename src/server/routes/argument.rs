//! What a handler may ask for, and how the app learns about it before it starts.

use std::any::{TypeId, type_name};

use crate::Result;
use crate::clients::Clients;

/// Something a handler can ask for by naming it as an argument.
///
/// `S` is what starts the handler: a [`Request`](crate::Request), a job's
/// [`Message`](crate::jobs::Message), or the [`Start`](crate::Start) of the app. Clients can
/// be asked for everywhere, and `Json` only where there is a request.
///
/// An app can add arguments of its own:
///
/// ```
/// use dayzero::{Argument, Clients, Error, Request, Result};
///
/// /// The language the caller prefers.
/// struct Language(String);
///
/// impl Argument<Request> for Language {
///     async fn take(request: &mut Request, _: &Clients) -> Result<Self> {
///         let wanted = request.headers().get("accept-language");
///         let wanted = wanted.and_then(|value| value.to_str().ok());
///         Ok(Self(wanted.unwrap_or("en").to_owned()))
///     }
/// }
///
/// async fn greet(Language(language): Language) -> String {
///     format!("hello in {language}")
/// }
/// ```
#[diagnostic::on_unimplemented(
    message = "`{Self}` cannot be an argument here",
    label = "a handler that is started by `{S}` cannot ask for this",
    note = "requests offer `Json`, `Path`, `Query` and more, jobs offer `Job`; clients such as `Storage`, and `State<T>`, work in every handler",
    note = "a value of your own needs `State<T>`, and the content of a request `Json<T>` with `#[derive(serde::Deserialize)]`"
)]
pub trait Argument<S>: Sized + Send {
    /// Say what has to be set up for this argument, so that the app can check it at start.
    fn needs(needs: &mut Needs) {
        let _ = needs;
    }

    /// Say what the description of the API shows. Only an argument that checks what it reads does.
    #[doc(hidden)]
    #[cfg(feature = "openapi")]
    fn describe(operation: &mut crate::server::routes::openapi::Operation) {
        let _ = operation;
    }

    /// Read it from what started the handler, or take it from the app's clients.
    fn take(from: &mut S, clients: &Clients) -> impl Future<Output = Result<Self>> + Send;
}

/// What the arguments of a handler need from the request, the settings and the app.
#[derive(Debug, Clone, Default)]
pub struct Needs {
    pub(crate) list: Vec<Need>,
    /// Whether it asks who is calling.
    pub(crate) caller: bool,
    /// Whether it reads values from the address.
    pub(crate) path: bool,
    /// The arguments that read the body. A body can be read once.
    pub(crate) body: Vec<String>,
    /// Clients that something in this process stands in for. Production has to have them.
    pub(crate) stand_ins: Vec<StandIn>,
    /// Clients that are used when the settings have them, and that nobody misses otherwise.
    pub(crate) if_there: Vec<Need>,
}

/// A client that an app can do without, but not in production.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct StandIn {
    pub(crate) need: Need,
    /// What takes its place, as in "requests that are safe to repeat, kept in this process".
    pub(crate) instead: &'static str,
}

/// One client, or one value that the app adds itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Need {
    /// As the handler names it, such as `Storage`.
    pub(crate) what: String,
    /// The type as the handler writes it, such as `Storage<Avatars>`. The app can add this one
    /// itself.
    pub(crate) own: TypeId,
    /// The type that the settings set up, such as `Storage`. Mostly the same one.
    pub(crate) kind: TypeId,
    /// The name of one of several clients of this kind, empty for the main one.
    pub(crate) name: &'static str,
    /// The section of the settings that sets it up. `None` if only the app can add it.
    pub(crate) section: Option<&'static str>,
}

impl Needs {
    /// A client of the type `C`, which `section` of the settings sets up.
    pub fn client<C: 'static>(&mut self, section: &'static str) {
        self.named::<C>(section, "");
    }

    /// The client `name` of several of the type `C`.
    pub fn named<C: 'static>(&mut self, section: &'static str, name: &'static str) {
        self.wrapped::<C, C>(section, name);
    }

    /// The same for an argument `Own` that carries the name in its type and holds a `C`.
    pub(crate) fn wrapped<Own: 'static, C: 'static>(
        &mut self,
        section: &'static str,
        name: &'static str,
    ) {
        self.add::<Own, C>(short::<C>(), name, Some(section));
    }

    /// A value that the app adds itself, with `App::provide` or `App::settings`.
    pub fn state<T: 'static>(&mut self) {
        self.add::<T, T>(format!("State<{}>", short::<T>()), "", None);
    }

    /// Who is calling.
    pub fn caller(&mut self) {
        self.caller = true;
    }

    /// The values in the route's address, such as `{id}`.
    pub fn path(&mut self) {
        self.path = true;
    }

    /// The body of the request, which only one argument of a handler can read.
    pub fn body<T>(&mut self) {
        self.body.push(short::<T>());
    }

    fn add<Own: 'static, C: 'static>(
        &mut self,
        what: String,
        name: &'static str,
        section: Option<&'static str>,
    ) {
        let need = Need {
            what,
            own: TypeId::of::<Own>(),
            kind: TypeId::of::<C>(),
            name,
            section,
        };
        push_new(&mut self.list, need);
    }

    /// A client of the type `C`, which `instead` replaces while the settings do not have it. The
    /// app says at start that production does not accept that.
    pub(crate) fn or_stand_in<C: 'static>(&mut self, section: &'static str, instead: &'static str) {
        let need = Need::of::<C>(section);
        push_new(&mut self.stand_ins, StandIn { need, instead });
    }

    /// A client of the type `C` that is better than none. The app connects it if `section` of the
    /// settings describes it, and starts without it otherwise.
    pub(crate) fn if_there<C: 'static>(&mut self, section: &'static str) {
        push_new(&mut self.if_there, Need::of::<C>(section));
    }

    /// Add the clients that `other` needs, such as a layer around the handler.
    pub(crate) fn extend(&mut self, other: &Needs) {
        self.caller |= other.caller;
        for need in &other.list {
            push_new(&mut self.list, need.clone());
        }
        for stand_in in &other.stand_ins {
            push_new(&mut self.stand_ins, stand_in.clone());
        }
        for need in &other.if_there {
            push_new(&mut self.if_there, need.clone());
        }
    }
}

impl Need {
    /// The client of the type `C` that `section` of the settings sets up.
    fn of<C: 'static>(section: &'static str) -> Self {
        Self {
            what: short::<C>(),
            own: TypeId::of::<C>(),
            kind: TypeId::of::<C>(),
            name: "",
            section: Some(section),
        }
    }
}

fn push_new<T: PartialEq>(list: &mut Vec<T>, item: T) {
    if !list.contains(&item) {
        list.push(item);
    }
}

/// What [`short`] makes of a closure: it has no name, so messages give its place instead.
pub(crate) const CLOSURE: &str = "{{closure}}";

/// The type's name without the modules it is in: `Storage`, not `dayzero::clients::...`.
pub(crate) fn short<T: ?Sized>() -> String {
    let full = type_name::<T>();
    // Around a closure, the types of its function would stay: `routes<Notes>{{closure}}`.
    if full.ends_with(CLOSURE) {
        return CLOSURE.to_owned();
    }
    let mut out = String::with_capacity(full.len());
    let mut word = String::new();
    for c in full.chars() {
        // Braces are part of a name: a closure is called `{{closure}}`.
        if c.is_alphanumeric() || "_{}".contains(c) {
            word.push(c);
        } else if c == ':' {
            word.clear();
        } else {
            out.push_str(&word);
            word.clear();
            out.push(c);
        }
    }
    out + &word
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn type_names_lose_their_modules_at_every_level() {
        assert_eq!(short::<String>(), "String");
        assert_eq!(
            short::<std::collections::HashMap<String, Option<std::time::Duration>>>(),
            "HashMap<String, Option<Duration>>"
        );
        fn name<F>(_: F) -> String {
            short::<F>()
        }
        fn inner<T>(_: T) -> String {
            fn function() {}
            name(function)
        }
        assert_eq!(inner(|| ()), "function");
        assert_eq!(name(async |_: u8| ()), CLOSURE);
        // Its function can be generic, or belong to a type.
        fn generic<T>(_: T) -> String {
            name(|| ())
        }
        assert_eq!(generic(1), CLOSURE);
        trait Notes {
            fn routes(&self) -> String {
                name(|| ())
            }
        }
        impl Notes for u8 {}
        assert_eq!(1.routes(), CLOSURE);
    }

    #[test]
    fn the_same_need_counts_once() {
        let mut needs = Needs::default();
        needs.client::<String>("storage");
        needs.client::<String>("storage");
        needs.named::<String>("storage", "avatars");
        needs.state::<u8>();
        assert_eq!(needs.list.len(), 3);
        assert_eq!(needs.list[2].what, "State<u8>");
        let mut all = needs.clone();
        needs.caller();
        all.extend(&needs);
        assert!(all.caller);
        assert_eq!(all.list.len(), 3);
    }
}
