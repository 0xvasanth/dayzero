//! The settings sections that belong to the app.

use std::any::{Any, TypeId};
use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;

/// The app's own sections, found by their type.
#[derive(Clone, Default)]
pub struct OwnSections(HashMap<TypeId, (&'static str, Arc<dyn Any + Send + Sync>)>);

impl OwnSections {
    /// The section that was read into a `T`.
    pub fn get<T: 'static>(&self) -> Option<&T> {
        self.0
            .get(&TypeId::of::<T>())
            .and_then(|(_, section)| section.downcast_ref())
    }

    pub(crate) fn insert<T: Send + Sync + 'static>(&mut self, name: &'static str, section: T) {
        self.0.insert(TypeId::of::<T>(), (name, Arc::new(section)));
    }
}

impl fmt::Debug for OwnSections {
    /// Only the names: the app's types may print a secret.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut names: Vec<_> = self.0.values().map(|(name, _)| name).collect();
        names.sort_unstable();
        f.debug_list().entries(names).finish()
    }
}
