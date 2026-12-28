//! The comment above a handler, as the summary and the description of its route.

use crate::server::routes::openapi::Doc;

/// The comment above a handler. [`doc_comments`](super::doc_comments) writes it down.
#[doc(hidden)]
pub trait Comments {
    /// Line by line. Other attributes of the handler are `None`.
    const LINES: &'static [Option<&'static str>];
}

/// Keep the comment above a handler, so that [`doc!`](macro@super::doc) can show it.
///
/// A comment is gone once the code is compiled, so the handler has to ask for it:
///
/// ```
/// use dayzero::openapi::{OpenApi, apply, doc, doc_comments};
/// use dayzero::prelude::*;
///
/// /// All notes, the newest first.
/// ///
/// /// Notes in the bin are **not** among them.
/// #[apply(doc_comments)]
/// async fn list() -> String { "all notes".into() }
///
/// let routes = Routes::new("/notes").get("/", doc!(list), Access::Public);
/// let file = routes.openapi(&OpenApi::new("Notes", "1.0.0"));
/// let list = &file["paths"]["/notes"]["get"];
/// assert_eq!(list["summary"], "All notes, the newest first.");
/// assert_eq!(list["description"], "Notes in the bin are **not** among them.");
/// ```
#[doc(hidden)]
#[macro_export]
macro_rules! __openapi_doc_comments {
    ($(#[$($attribute:tt)*])* $visibility:vis async fn $name:ident $($rest:tt)*) => {
        $(#[$($attribute)*])*
        $visibility async fn $name $($rest)*

        // A type can have the name of a function, and `use` brings both.
        #[doc(hidden)]
        #[allow(non_camel_case_types, dead_code)]
        $visibility enum $name {}

        impl $crate::openapi::Comments for $name {
            const LINES: &'static [::core::option::Option<&'static str>] =
                &[$($crate::__openapi_line!($($attribute)*)),*];
        }
    };
}

#[doc(hidden)]
#[macro_export]
macro_rules! __openapi_line {
    (doc = $line:expr) => {
        ::core::option::Option::Some($line)
    };
    ($($other:tt)*) => {
        ::core::option::Option::None
    };
}

/// [`doc`](fn@super::doc) that also takes over the comment above the handler: its first paragraph
/// is the summary, and the rest the description. The handler needs
/// [`#[apply(doc_comments)]`](super::doc_comments).
#[doc(hidden)]
#[macro_export]
macro_rules! __openapi_doc {
    ($handler:path) => {
        $crate::openapi::doc($handler).comments::<$handler>()
    };
}

impl<H, Args> Doc<H, Args> {
    /// What [`doc!`](macro@super::doc) calls.
    #[doc(hidden)]
    pub fn comments<C: Comments>(mut self) -> Self {
        let (summary, description) = split(C::LINES);
        self.operation.summary = summary;
        self.operation.description = description;
        self
    }
}

fn split(lines: &[Option<&str>]) -> (Option<String>, Option<String>) {
    let lines = lines.iter().flatten().flat_map(|text| text.split('\n'));
    let lines: Vec<_> = lines
        .map(|line| line.strip_prefix(' ').unwrap_or(line).trim_end())
        .skip_while(|line| line.is_empty())
        .collect();
    let end = lines.iter().position(|line| line.is_empty());
    let (first, rest) = lines.split_at(end.unwrap_or(lines.len()));
    let some = |text: String| Some(text.trim_matches('\n').to_owned()).filter(|t| !t.is_empty());
    (some(first.join(" ")), some(rest.join("\n")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_paragraph_is_the_summary() {
        let lines = [
            Some(" All notes,"),
            None,
            Some(" the newest first."),
            Some(""),
            Some(" - one"),
            Some("   - two"),
            Some(""),
        ];
        let (summary, description) = split(&lines);
        assert_eq!(summary.unwrap(), "All notes, the newest first.");
        assert_eq!(description.unwrap(), "- one\n  - two");
        // `/** … */` is one text with several lines.
        let (summary, description) = split(&[Some("\n One.\n\n Two.\n")]);
        assert_eq!(summary.unwrap(), "One.");
        assert_eq!(description.unwrap(), "Two.");
        assert_eq!(split(&[None]), (None, None));
    }
}
