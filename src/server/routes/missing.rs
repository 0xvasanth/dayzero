//! What somebody asks for and does not get, in the words of the start check.

use crate::config::Environment;
use crate::server::routes::argument::{Need, Needs, StandIn};

/// The sections that `Clients::connect` leaves to the app.
const OPENED_BY_THE_APP: [&str; 3] = ["database", "gcp", "redis"];
/// Whether this build has the client that every stand-in so far replaces.
const HAS_REDIS: bool = cfg!(feature = "redis");

/// What `who` needs and does not get. `caller` says whether the app knows who is calling, and
/// `has` whether a client will be there.
pub(crate) fn missing(
    who: &str,
    needs: &Needs,
    caller: bool,
    has: impl Fn(&Need) -> bool,
) -> Vec<String> {
    let mut mistakes = Vec::new();
    if needs.caller && !caller {
        mistakes.push(format!(
            "{who} has to know who is calling, but the app does not say it: add `App::caller`"
        ));
    }
    for need in needs.list.iter().filter(|need| !has(need)) {
        let what = &need.what;
        mistakes.push(match (need.section, need.name) {
            (Some(section), "") => {
                format!("{who} needs `{what}`, but the settings have no section `{section}`")
            }
            (Some(section @ ("storage" | "database")), name) => {
                format!("{who} needs `{what}`, but the settings have no `{section}.named.{name}`")
            }
            // The other sections have no room for a second client.
            (Some(_), name) => format!(
                "{who} needs `{what}` with the name `{name}`, which the settings cannot give: add it with `App::provide`"
            ),
            (None, _) => format!(
                "{who} asks for `{what}`, which the app does not add: use `App::provide` or `App::settings`"
            ),
        });
    }
    mistakes
}

/// Where `who` uses something in this process, because the client is not there.
pub(crate) fn stand_ins<'a>(
    who: &'a str,
    needs: &'a Needs,
    has: impl Fn(&Need) -> bool + 'a,
) -> impl Iterator<Item = String> + 'a {
    let used = needs.stand_ins.iter().filter(move |one| !has(&one.need));
    used.map(move |StandIn { need, instead }| {
        let (what, section) = (&need.what, need.section.unwrap_or_default());
        let add = remedy(section, section != "redis" || HAS_REDIS);
        format!("{who} has no `{what}` and uses {instead}: {add}")
    })
}

/// A build without the client has nothing that reads its section.
fn remedy(section: &str, is_built_in: bool) -> String {
    match is_built_in {
        true => format!("add the section `{section}`"),
        false => format!("turn on the feature `{section}`, and add the section `{section}`"),
    }
}

pub(crate) fn refused_in_production(stand_in: String) -> String {
    format!("{stand_in}. Production does not accept that")
}

/// Why the rules of production apply, for somebody who misspelt the name.
pub(crate) fn has_the_rules_of_production(environment: &Environment) -> String {
    let name = environment.name();
    format!("The environment is `{name}`: only `development` and `test` have other rules")
}

/// Where a client is missing that `Clients::connect` never opens, the settings may be right.
pub(crate) fn left_to_the_app(
    askers: &[(String, Needs)],
    has: impl Fn(&Need) -> bool,
) -> Option<String> {
    let is_left_out = |need: &Need| {
        let is_opened_by_the_app = need.section.is_some_and(|s| OPENED_BY_THE_APP.contains(&s));
        is_opened_by_the_app && !has(need)
    };
    let mut needs = askers.iter().flat_map(|(_, needs)| {
        let stand_ins = needs.stand_ins.iter().filter(|_| HAS_REDIS);
        needs.list.iter().chain(stand_ins.map(|one| &one.need))
    });
    needs.any(is_left_out).then(|| {
        "`Clients::connect` opens neither a database nor `Redis` or `Gcp` itself: call their own \
         `connect`, and add them with `Clients::insert`, or with `Clients::insert_named` if they \
         have a name"
            .to_owned()
    })
}

/// A body can be read once, and what runs before the handler would leave nothing for it.
pub(crate) fn takes_the_body(who: &str, needs: &Needs) -> Option<String> {
    let reader = needs.body.first()?;
    Some(format!(
        "{who} reads the body with `{reader}`, and leaves nothing for the route"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The section alone would change nothing in a build without the feature.
    #[test]
    fn a_stand_in_is_replaced_by_a_section_that_this_build_can_read() {
        assert_eq!(remedy("redis", true), "add the section `redis`");
        let expected = "turn on the feature `redis`, and add the section `redis`";
        assert_eq!(remedy("redis", false), expected);
    }
}
