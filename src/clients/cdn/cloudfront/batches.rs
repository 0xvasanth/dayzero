//! Which paths go into which invalidation.

use std::collections::BTreeSet;

use aws_sdk_cloudfront::types::{InvalidationBatch, Paths};

use crate::clients::cdn::{CdnError, path};

/// The most paths CloudFront works on at once for a distribution.
const MAX_PATHS: usize = 3000;
/// The most paths ending in `*` that CloudFront works on at once.
const MAX_WILDCARDS: usize = 15;

/// Split paths into invalidations that CloudFront accepts. The same paths always give the
/// same batches, whatever their order, so that a repeated call matches the first.
pub(super) fn batches<P: AsRef<str>>(
    reference: &str,
    paths: &[P],
) -> Result<Vec<InvalidationBatch>, CdnError> {
    if reference.trim().is_empty() || reference.contains(char::is_control) {
        return Err(CdnError::InvalidInput(
            "the reference is empty or has a control character".into(),
        ));
    }
    let paths = paths
        .iter()
        .map(|path| checked_path(path.as_ref()))
        .collect::<Result<BTreeSet<_>, _>>()?;
    if paths.is_empty() {
        return Err(CdnError::InvalidInput("there are no paths".into()));
    }

    let mut groups: Vec<Vec<String>> = vec![Vec::new()];
    let mut wildcards = 0;
    for path in paths {
        let is_wildcard = path.ends_with('*');
        let is_full = groups.last().is_none_or(|group| group.len() == MAX_PATHS)
            || (is_wildcard && wildcards == MAX_WILDCARDS);
        if is_full {
            groups.push(Vec::new());
            wildcards = 0;
        }
        wildcards += usize::from(is_wildcard);
        if let Some(group) = groups.last_mut() {
            group.push(path.to_string());
        }
    }
    let build = |(index, group): (usize, Vec<String>)| {
        let paths = Paths::builder()
            .quantity(i32::try_from(group.len()).unwrap_or(i32::MAX))
            .set_items(Some(group))
            .build()?;
        InvalidationBatch::builder()
            .caller_reference(format!("{reference}-{}", index + 1))
            .paths(paths)
            .build()
    };
    groups
        .into_iter()
        .enumerate()
        .map(build)
        .collect::<Result<_, _>>()
        .map_err(|error| CdnError::InvalidInput(error.to_string()))
}

pub(super) fn checked_id(what: &str, id: &str) -> Result<(), CdnError> {
    if id.is_empty() || !id.chars().all(|c| c.is_ascii_alphanumeric()) {
        return Err(CdnError::InvalidInput(format!(
            "the {what} must be ASCII letters and digits"
        )));
    }
    Ok(())
}

/// CloudFront's own rules, which allow more than [`Cdn::forget`](crate::cdn::Cdn::forget): a
/// query, and a `*` after any character.
fn checked_path(path: &str) -> Result<&str, CdnError> {
    if !path.starts_with('/') {
        return Err(path::invalid(path, "must start with /"));
    }
    if path.find('*').is_some_and(|at| at + 1 != path.len()) {
        let problem = "has a * before its end, where it does not match anything";
        return Err(path::invalid(path, problem));
    }
    path::check_text(path)?;
    Ok(path)
}
