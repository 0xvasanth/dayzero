//! [Toasty](https://docs.rs/toasty/0.12), the library, without the module that takes SQL text.
//!
//! Use it as `use dayzero::toasty;`. Connecting and migrations are in
//! [`database::toasty`](crate::database::toasty).
//!
//! Toasty still changes with almost every release, so dayzero cannot promise that this part
//! stays the same between its own versions.

pub use ::toasty::*;

/// The original names the crate `::toasty`, which only an app with a `toasty` of its own has.
#[doc(inline)]
pub use crate::__toasty_models as models;

/// Hides the module of the same name.
#[allow(dead_code, hidden_glob_reexports)]
mod sql {}

/// A list of models, for [`connect`](crate::database::toasty::connect).
///
/// Each entry is a model, `crate::*` for all models of this crate, or `other_crate::*`:
///
/// ```
/// use dayzero::toasty;
///
/// #[derive(Debug, toasty::Model)]
/// struct User {
///     #[key]
///     id: i64,
/// }
///
/// assert_eq!(toasty::models!(User).len(), 1);
/// assert!(toasty::models!(crate::*).len() >= 1);
/// ```
// `crate` in a pattern is only a word that the caller writes.
#[allow(clippy::crate_in_macro_def)]
#[doc(hidden)]
#[macro_export]
macro_rules! __toasty_models {
    (@add $set:ident) => {};
    (@add $set:ident crate::* $(, $($rest:tt)*)?) => {
        $crate::toasty::codegen_support::DiscoverItem::add_all_from_crate_to(
            &mut $set,
            env!("CARGO_PKG_NAME"),
        );
        $( $crate::__toasty_models!(@add $set $($rest)*); )?
    };
    (@add $set:ident $other:ident::* $(, $($rest:tt)*)?) => {
        // Without this line, a misspelt crate would only have no models.
        { #[allow(unused_imports)] use ::$other; }
        $crate::toasty::codegen_support::DiscoverItem::add_all_from_crate_to(
            &mut $set,
            stringify!($other),
        );
        $( $crate::__toasty_models!(@add $set $($rest)*); )?
    };
    (@add $set:ident $model:ty $(, $($rest:tt)*)?) => {
        <$model as $crate::toasty::schema::Model>::register(&mut $set);
        $( $crate::__toasty_models!(@add $set $($rest)*); )?
    };
    ($($models:tt)*) => {{
        #[allow(unused_mut)]
        let mut set = $crate::toasty::schema::ModelSet::new();
        $crate::__toasty_models!(@add set $($models)*);
        set
    }};
}
