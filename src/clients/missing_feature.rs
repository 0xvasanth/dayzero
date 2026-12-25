//! What to say when a provider is not built in.

/// The error text for a provider that the settings name and the build left out.
#[allow(dead_code)] // Not used when every provider is built in.
pub(crate) fn missing_feature(section: &str, feature: &str) -> String {
    format!(
        "the settings choose `{feature}` for `{section}`, but dayzero was built without its \
         feature: add `{feature}`"
    )
}
