//! Matching findings against allowed lists.

/// Whether `text` is allowed: some entry matches it, and no entry starting with `!`
/// matches it or something above it.
pub(super) fn is_allowed(text: &str, allowed: &[&str], crate_name: &str) -> bool {
    let type_name = type_name(crate_name);
    let mut found = false;
    for entry in allowed {
        let entry = entry.replace("{Crate}", &type_name);
        match entry.strip_prefix('!') {
            Some(denied) => {
                if matches(text, denied) || matches(text, &format!("{denied}::**")) {
                    return false;
                }
            }
            None => found |= matches(text, &entry),
        }
    }
    found
}

/// `shop-cart` is `ShopCart`.
fn type_name(crate_name: &str) -> String {
    crate_name
        .split(['_', '-'])
        .flat_map(|word| {
            let mut chars = word.chars();
            chars
                .next()
                .into_iter()
                .flat_map(char::to_uppercase)
                .chain(chars)
        })
        .collect()
}

fn matches(text: &str, pattern: &str) -> bool {
    if let Some(module) = pattern.strip_suffix("::**") {
        // The rest must be plain names, so that a glob import still stands out.
        let below = |at: usize| {
            matches_names(&text[..at], module) && text[at + 2..].split("::").all(is_name)
        };
        return matches_names(text, module) || text.match_indices("::").any(|(at, _)| below(at));
    }
    matches_names(text, pattern)
}

/// Compare with `*` standing for part or all of one name.
fn matches_names(text: &str, pattern: &str) -> bool {
    let Some((before, after)) = pattern.split_once('*') else {
        return text == pattern;
    };
    let Some(rest) = text.strip_prefix(before) else {
        return false;
    };
    let name = rest.find(|c| !is_name_char(c)).unwrap_or(rest.len());
    (0..=name)
        .filter(|end| rest.is_char_boundary(*end))
        .any(|end| matches_names(&rest[end..], after))
}

fn is_name_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

fn is_name(text: &str) -> bool {
    !text.is_empty() && text.chars().all(is_name_char)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_star_is_one_name_and_two_are_everything_below() {
        let cases = [
            ("pub use crate::types::A", "pub use crate::types::*", true),
            (
                "pub use crate::types::A::B",
                "pub use crate::types::*",
                false,
            ),
            (
                "pub use crate::types::<glob>",
                "pub use crate::types::*",
                false,
            ),
            (
                "pub use crate::types::A as B",
                "pub use crate::types::*",
                false,
            ),
            ("pub mod api (inline)", "pub mod *", false),
            ("pub trait ShopApi", "pub trait *Api", true),
            ("pub trait ShopApi2", "pub trait *Api", false),
            ("api", "api::**", true),
            ("api::a::B", "api::**", true),
            ("api::<glob>", "api::**", false),
            ("api::<glob>", "api::<glob>", true),
            ("api2::a", "api::**", false),
            ("other::api::a", "api::**", false),
            ("a::b::c", "*::b::**", true),
        ];
        for (text, pattern, expected) in cases {
            assert_eq!(
                is_allowed(text, &[pattern], "x"),
                expected,
                "{text} {pattern}"
            );
        }
    }

    #[test]
    fn an_exclamation_mark_takes_away_in_any_order() {
        let allowed = ["!api::{Crate}Service", "api::**"];
        assert!(is_allowed("api::ShopCartApi", &allowed, "shop-cart"));
        assert!(is_allowed("api::ShopCartServices", &allowed, "shop-cart"));
        assert!(is_allowed("api::ShopService", &allowed, "shop-cart"));
        assert!(!is_allowed("api::ShopCartService", &allowed, "shop-cart"));
        assert!(!is_allowed(
            "api::ShopCartService::new",
            &allowed,
            "shop_cart"
        ));
        assert!(
            !is_allowed("api::X", &["!api::Y"], "x"),
            "nothing allows it"
        );
    }
}
