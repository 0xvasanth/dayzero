//! Paths that mean the same to every provider.

use crate::clients::cdn::CdnError;

/// The longest path that every provider takes.
const MAX_PATH_LENGTH: usize = 4000;

pub(super) fn check(path: &str) -> Result<(), CdnError> {
    let file = path.strip_suffix("/*").unwrap_or(path);
    let problem = if !path.starts_with('/') {
        "must start with /"
    } else if file.contains('*') {
        "may have a * only at the end, after a /"
    } else if path.contains(['?', '#']) {
        "must not have a query"
    } else {
        return check_text(path);
    };
    Err(invalid(path, problem))
}

/// What holds for every path, also for those that only one provider understands.
pub(super) fn check_text(path: &str) -> Result<(), CdnError> {
    if path.len() > MAX_PATH_LENGTH {
        return Err(invalid(path, "is longer than 4000 characters"));
    }
    if !path.chars().all(|c| c.is_ascii_graphic()) {
        let problem = "has a space or other character that must be percent-encoded";
        return Err(invalid(path, problem));
    }
    Ok(())
}

pub(super) fn invalid(path: &str, problem: &str) -> CdnError {
    CdnError::InvalidInput(format!("the path {path:?} {problem}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_paths_that_mean_the_same_everywhere_are_taken() {
        let longest = format!("/{}", "a".repeat(3999));
        for good in ["/", "/*", "/a.html", "/a/*", "/%C3%A9", &longest] {
            assert!(check(good).is_ok(), "{good}");
        }
        let too_long = format!("{longest}a");
        for bad in [
            "", "a", "*", "/a b", "/é", "/a\n", "/a/*/b", "/a*", "/a**", "/a?b", "/a#b", "/*/*",
            "/a?/*", &too_long,
        ] {
            assert!(check(bad).is_err(), "{bad:?}");
        }
    }
}
