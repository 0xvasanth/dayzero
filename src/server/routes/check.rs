//! Mistakes in a list of routes that are found before the first request.

use std::collections::HashMap;

use http::Method;

use crate::clients::Clients;
use crate::config::Config;
use crate::server::middleware::{Layer, inside_the_standard_layers};
use crate::server::routes::Access;
use crate::server::routes::argument::{Need, Needs};
use crate::server::routes::arguments::WhoIsCalling;
use crate::server::routes::missing::{
    has_the_rules_of_production, left_to_the_app, missing, refused_in_production, stand_ins,
    takes_the_body,
};
use crate::server::routes::service::{Place, Service};
use crate::server::routes::table::{Route, Routes};
use crate::{Error, Result};

impl Routes {
    /// Hand the clients to the routes. This is the start check of an app that keeps its own
    /// `main`: it fails if a route asks for something that is not in `clients`, and names
    /// everything that is missing at once.
    ///
    /// With a [`Config`] of production among them, it also fails if a layer would use something in
    /// this process instead of a client that is missing, as `App` does. Every environment counts
    /// as production but `development` and `test`, also when none is named.
    pub fn connect(&self, clients: &Clients) -> Result<Service> {
        self.connect_with(clients, &[])
    }

    /// The same, with layers around the whole app, which also run for addresses that no route
    /// has. The last one runs first, and all of them run inside the standard ones, such as the
    /// request id, the log and the time limit.
    pub fn connect_with(&self, clients: &Clients, outer: &[Layer]) -> Result<Service> {
        let has = |need: &Need| clients.has(need.own, need.kind, need.name);
        let who_is_calling = clients.try_get::<WhoIsCalling>();
        let config = clients.try_get::<Config>();
        let environment = config.as_ref().map(|config| &config.environment);
        let mut askers = self.needs();
        let layers = outer.iter().enumerate();
        askers.extend(layers.map(|(at, layer)| (layer.label(at), layer.needs().clone())));

        let mut mistakes = self.mistakes();
        for (who, needs) in &askers {
            mistakes.extend(missing(who, needs, who_is_calling.is_some(), has));
        }
        if let Some(environment) = environment.filter(|one| one.is_production()) {
            let stand_ins = askers
                .iter()
                .flat_map(|(who, needs)| stand_ins(who, needs, has));
            let before = mistakes.len();
            mistakes.extend(stand_ins.map(refused_in_production));
            if mistakes.len() > before {
                mistakes.push(has_the_rules_of_production(environment));
            }
        }
        for (at, layer) in outer.iter().enumerate() {
            mistakes.extend(takes_the_body(&layer.label(at), layer.needs()));
        }
        if let Some(function) = who_is_calling {
            let who = "the function of `App::caller`".to_owned();
            mistakes.extend(missing(&who, &function.needs, false, has));
            mistakes.extend(takes_the_body(&who, &function.needs));
            askers.push((who, (*function.needs).clone()));
        }
        if !mistakes.is_empty() {
            mistakes.extend(left_to_the_app(&askers, has));
            return Err(Error::start(mistakes.join("\n")));
        }
        let server = config.map(|config| config.server).unwrap_or_default();
        self.build(
            clients,
            &inside_the_standard_layers(outer.to_vec(), &server),
        )
    }

    /// The same without any check, for `App`, which has made its own.
    pub(crate) fn build(&self, clients: &Clients, outer: &[Layer]) -> Result<Service> {
        let mut places: Vec<Place> = Vec::new();
        for route in &self.list {
            let endpoint = (route.method.clone(), route.connect(clients)?);
            match places.iter_mut().find(|place| *place.path == *route.path) {
                Some(place) => place.methods.push(endpoint),
                None => places.push(Place {
                    path: route.path.as_str().into(),
                    methods: vec![endpoint],
                }),
            }
        }
        let paths = places.iter().map(|place| place.path.to_string()).collect();
        let mut table = matchit::Router::new();
        for place in places {
            let path = place.path.to_string();
            let inserted = table.insert(path, place);
            inserted.map_err(|error| Error::start(error.to_string()))?;
        }
        Service::new(table, paths, outer, clients)
    }

    /// What is wrong with the list itself, whatever the settings are.
    pub(crate) fn mistakes(&self) -> Vec<String> {
        let mut mistakes = Vec::new();
        let mut known = HashMap::<&str, Vec<&Method>>::new();
        let mut paths = matchit::Router::new();
        for route in &self.list {
            let methods = known.entry(&route.path).or_default();
            if methods.contains(&&route.method) {
                mistakes.push(format!("{} is in the list twice", route.label()));
            }
            mistakes.extend(match methods.is_empty() {
                true => address(route, &mut paths),
                false => None,
            });
            methods.push(&route.method);
            mistakes.extend(arguments(route));
            for (at, layer) in route.layers.iter().enumerate() {
                let who = format!("{}: {}", route.label(), layer.label(at));
                mistakes.extend(takes_the_body(&who, layer.needs()));
            }
        }
        mistakes
    }

    /// What each route and its layers ask for.
    pub(crate) fn needs(&self) -> Vec<(String, Needs)> {
        let routes = self.list.iter().map(|route| {
            let mut needs = route.needs.clone();
            route.layers.iter().for_each(|l| needs.extend(l.needs()));
            needs.caller |= route.access != Access::Public;
            (route.label(), needs)
        });
        routes.collect()
    }
}

fn address(route: &Route, paths: &mut matchit::Router<()>) -> Option<String> {
    let (label, path) = (route.label(), &route.path);
    // Old ways to write a parameter, which would match literally.
    let old = path.split('/').any(|part| part.starts_with([':', '*']));
    if route.no_slash || !path.starts_with('/') || old {
        return Some(format!(
            "{label}: an address starts with `/`, and writes parameters as `{{name}}`"
        ));
    }
    let never_arrives = |c: &char| !c.is_ascii_graphic() || "?#".contains(*c);
    if let Some(c) = path.chars().find(never_arrives) {
        return Some(format!(
            "{label}: `{c}` never arrives like this in an address, so write it percent-encoded"
        ));
    }
    let error = paths.insert(path.as_str(), ()).err()?;
    Some(match error {
        matchit::InsertError::Conflict { with } if unnamed(&with) == unnamed(path) => format!(
            "{label} and {with} match the same requests: the names of parameters make no difference"
        ),
        matchit::InsertError::Conflict { with } => {
            format!("{label} and {with} match the same requests")
        }
        matchit::InsertError::InvalidParamSegment => {
            format!("{label}: a parameter fills everything between two `/`")
        }
        matchit::InsertError::InvalidCatchAll => {
            format!("{label}: a parameter such as `{{*rest}}` can only stand at the end")
        }
        _ => format!("{label}: a parameter is written as `{{name}}`"),
    })
}

/// The address with `{}` for each `{name}`.
fn unnamed(path: &str) -> String {
    let part = |part: &str| match part {
        part if part.starts_with("{*") => "{*}".to_owned(),
        part if part.starts_with('{') && !part.starts_with("{{") => "{}".to_owned(),
        part => part.to_owned(),
    };
    path.split('/').map(part).collect::<Vec<_>>().join("/")
}

fn arguments(route: &Route) -> Vec<String> {
    let (label, needs) = (route.label(), &route.needs);
    let mut mistakes = Vec::new();
    if needs.body.len() > 1 {
        let readers = needs.body.join("` and `");
        mistakes.push(format!(
            "{label} reads the body more than once, with `{readers}`"
        ));
    }
    if needs.path && !route.path.contains("/{") {
        mistakes.push(format!(
            "{label} asks for `Path`, but its address has no parameter such as `{{id}}`"
        ));
    }
    if let Some(name) = repeated_name(&route.path) {
        mistakes.push(format!(
            "{label} has the parameter `{{{name}}}` more than once: give each its own name"
        ));
    }
    mistakes
}

/// The first parameter whose name an earlier one has too, as groups inside each other may.
fn repeated_name(path: &str) -> Option<&str> {
    let mut known = Vec::new();
    path.split('/').find_map(|part| {
        let name = part.strip_prefix('{')?.strip_suffix('}')?;
        if name.starts_with('{') {
            return None;
        }
        let name = name.strip_prefix('*').unwrap_or(name);
        if known.contains(&name) {
            return Some(name);
        }
        known.push(name);
        None
    })
}
