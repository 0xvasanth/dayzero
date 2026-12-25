//! Who is calling.

use std::any::{Any, TypeId};
use std::collections::{BTreeSet, HashMap};
use std::fmt;
use std::sync::Arc;

/// Who is calling: the user, their customer account, and what they may do.
///
/// The app's own function builds it from a request, see `App::caller`.
///
/// ```
/// use dayzero::Caller;
///
/// /// What this app wants to know about a user.
/// struct User { email: String }
///
/// let caller = Caller::new("user-1")
///     .tenant("acme")
///     .permissions(["notes:write"])
///     .with(User { email: "ada@example.com".into() });
///
/// assert_eq!(caller.id(), "user-1");
/// assert_eq!(caller.tenant_id(), Some("acme"));
/// assert!(caller.may("notes:write"));
/// assert!(!caller.may("notes:delete"));
/// assert_eq!(caller.get::<User>().unwrap().email, "ada@example.com");
/// ```
#[derive(Clone)]
pub struct Caller {
    id: Arc<str>,
    tenant: Option<Arc<str>>,
    permissions: Arc<BTreeSet<String>>,
    values: HashMap<TypeId, Arc<dyn Any + Send + Sync>>,
}

impl Caller {
    /// The user with this id.
    pub fn new(id: impl Into<String>) -> Self {
        Self {
            id: id.into().into(),
            tenant: None,
            permissions: Arc::default(),
            values: HashMap::new(),
        }
    }

    /// Say which customer account the user works in.
    pub fn tenant(mut self, tenant: impl Into<String>) -> Self {
        self.tenant = Some(tenant.into().into());
        self
    }

    /// Say what the user may do, in words of the app's own. A second call replaces the first.
    pub fn permissions(mut self, names: impl IntoIterator<Item = impl Into<String>>) -> Self {
        self.permissions = Arc::new(names.into_iter().map(Into::into).collect());
        self
    }

    /// Keep a value of the app's own, such as the user's row, so that a handler does not have
    /// to look it up again. There is one value of each type, and `Debug` does not show them.
    pub fn with<T: Send + Sync + 'static>(mut self, value: T) -> Self {
        self.values.insert(TypeId::of::<T>(), Arc::new(value));
        self
    }

    /// The user's id.
    pub fn id(&self) -> &str {
        &self.id
    }

    /// The customer account the user works in.
    pub fn tenant_id(&self) -> Option<&str> {
        self.tenant.as_deref()
    }

    /// Whether the user has this permission. Names are compared as they are: `notes:*` is a
    /// name like any other.
    pub fn may(&self, permission: &str) -> bool {
        self.permissions.contains(permission)
    }

    /// The value of the type `T` that the app keeps here.
    pub fn get<T: Send + Sync + 'static>(&self) -> Option<&T> {
        self.values.get(&TypeId::of::<T>())?.downcast_ref()
    }
}

impl fmt::Debug for Caller {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Caller")
            .field("id", &self.id)
            .field("tenant", &self.tenant)
            .field("permissions", &self.permissions)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug, PartialEq)]
    struct User(&'static str);
    #[derive(Debug, PartialEq)]
    struct Plan(u8);

    #[test]
    fn a_new_caller_has_no_account_and_may_do_nothing() {
        let caller = Caller::new("user-1");
        assert_eq!((caller.id(), caller.tenant_id()), ("user-1", None));
        assert!(!caller.may("notes:read") && !caller.may(""));
        assert_eq!(caller.get::<User>(), None);
    }

    #[test]
    fn a_permission_matches_only_as_a_whole() {
        let caller = Caller::new("user-1").permissions(["notes:*", "notes:write"]);
        assert!(caller.may("notes:*") && caller.may("notes:write"));
        for not in [
            "notes",
            "notes:",
            "notes:read",
            "notes:write:all",
            "Notes:write",
        ] {
            assert!(!caller.may(not), "{not}");
        }
    }

    #[test]
    fn values_are_kept_by_type_and_go_along_with_a_copy() {
        let caller = Caller::new("user-1");
        let caller = caller.with(User("old")).with(Plan(2)).with(User("ada"));
        let copy = caller.clone();
        assert_eq!(copy.get(), Some(&User("ada")));
        assert_eq!(copy.get(), Some(&Plan(2)));
    }

    #[test]
    fn debug_leaves_out_what_the_app_attached() {
        let caller = Caller::new("user-1").tenant("acme").with(User("s3cret"));
        let text = format!("{caller:?}");
        assert!(text.contains("user-1") && text.contains("acme"), "{text}");
        assert!(!text.contains("s3cret"), "{text}");
    }
}
