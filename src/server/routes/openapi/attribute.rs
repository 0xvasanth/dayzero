//! What a handler says about its route in attributes, so that the list of routes stays short.

use crate::server::routes::openapi::Doc;

/// What [`#[api]`](macro@super::api) found above a handler.
#[doc(hidden)]
pub trait Described {
    /// The comment, line by line.
    const LINES: &'static [&'static str];

    /// Add what stands in `#[api(…)]`.
    fn add<H, Args>(doc: Doc<H, Args>) -> Doc<H, Args>;
}

/// [`doc`](fn@super::doc) that also takes over what stands above the handler: its comment, and
/// what [`#[api(…)]`](macro@super::api) says. The handler needs that attribute, even if it is empty.
#[doc(hidden)]
#[macro_export]
macro_rules! __openapi_doc {
    ($handler:path) => {
        $crate::openapi::doc($handler).described::<$handler>()
    };
}

impl<H, Args> Doc<H, Args> {
    /// What [`doc!`](macro@super::doc) calls.
    #[doc(hidden)]
    pub fn described<D: Described>(mut self) -> Self {
        let (summary, description) = split(D::LINES);
        self.operation.summary = summary;
        self.operation.description = description;
        D::add(self)
    }
}

fn split(lines: &[&str]) -> (Option<String>, Option<String>) {
    let lines = lines.iter().flat_map(|text| text.split('\n'));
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
            " All notes,",
            " the newest first.",
            "",
            " - one",
            "   - two",
            "",
        ];
        let (summary, description) = split(&lines);
        assert_eq!(summary.unwrap(), "All notes, the newest first.");
        assert_eq!(description.unwrap(), "- one\n  - two");
        // `/** … */` is one text with several lines.
        let (summary, description) = split(&["\n One.\n\n Two.\n"]);
        assert_eq!(summary.unwrap(), "One.");
        assert_eq!(description.unwrap(), "Two.");
        assert_eq!(split(&[]), (None, None));
    }
}
