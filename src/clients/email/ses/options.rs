//! What only SES can do with an email.

use std::fmt;

use serde_json::Value;

use crate::clients::email::EmailError;
use crate::clients::email::check::{identifier, invalid};

/// What only SES can do with an email. For [`Ses::send_with`](crate::email::Ses::send_with).
#[derive(Clone, Default)]
pub struct SesOptions {
    pub(super) configuration_set: Option<String>,
    pub(super) tags: Vec<(String, String)>,
    pub(super) template: Option<(String, Value)>,
}

impl SesOptions {
    /// No options.
    pub fn new() -> Self {
        Self::default()
    }

    /// Use a configuration set, for example to track deliveries.
    pub fn configuration_set(mut self, name: impl Into<String>) -> Self {
        self.configuration_set = Some(name.into());
        self
    }

    /// Add a tag that SES includes in its delivery events. Both parts allow ASCII
    /// letters, digits, `_`, `-`, `.` and `@`.
    pub fn tag(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.tags.push((name.into(), value.into()));
        self
    }

    /// Take the subject and the body from a template stored in SES. `data` is a JSON object
    /// with a value for each of the template's variables. The message itself then has an
    /// empty subject and no body.
    pub fn template(mut self, name: impl Into<String>, data: Value) -> Self {
        self.template = Some((name.into(), data));
        self
    }

    pub(super) fn check(&self) -> Result<(), EmailError> {
        if let Some(name) = &self.configuration_set {
            identifier("configuration_set", name)?;
        }
        for (name, value) in &self.tags {
            identifier("tag name", name)?;
            identifier("tag value", value)?;
        }
        if let Some((name, data)) = &self.template {
            identifier("template name", name)?;
            if !data.is_object() {
                return Err(invalid("the template data is not a JSON object"));
            }
        }
        Ok(())
    }
}

impl fmt::Debug for SesOptions {
    /// Leaves out the template's data.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SesOptions")
            .field("configuration_set", &self.configuration_set)
            .field("tags", &self.tags)
            .field("template", &self.template.as_ref().map(|(name, _)| name))
            .finish()
    }
}
