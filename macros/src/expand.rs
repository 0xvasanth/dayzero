//! From the attribute and the handler to the code that dayzero reads.

use proc_macro2::TokenStream;
use quote::{quote, quote_spanned};
use syn::parse::{Parser, Result};
use syn::punctuated::Punctuated;
use syn::{Attribute, Error, Expr, FnArg, ItemFn, Meta, Token};

use crate::entry::Entry;

/// The handler as it was, and beside it a type of the same name that holds what was said. A
/// function and a type can share a name, and `use` brings both.
pub fn api(entries: TokenStream, handler: TokenStream) -> TokenStream {
    let function = match read_handler(&handler) {
        Ok(function) => function,
        Err(error) => {
            let error = error.into_compile_error();
            return quote!(#handler #error);
        }
    };
    let entries = Punctuated::<Entry, Token![,]>::parse_terminated.parse2(entries);
    // With an error, the type is still there. So `doc!` does not complain as well.
    let (calls, error) = match entries {
        Ok(entries) => {
            let calls = entries.into_iter().map(|entry| entry.calls);
            (quote!(#(#calls)*), None)
        }
        Err(error) => (TokenStream::new(), Some(error.into_compile_error())),
    };
    let lines = function.attrs.iter().filter_map(comment);
    let (visibility, name) = (&function.vis, &function.sig.ident);
    quote! {
        #handler
        #error

        #[doc(hidden)]
        #[allow(non_camel_case_types, dead_code)]
        #visibility enum #name {}

        impl ::dayzero::openapi::Described for #name {
            const LINES: &'static [&'static str] = &[#(#lines),*];

            fn add<H, Args>(
                doc: ::dayzero::openapi::Doc<H, Args>,
            ) -> ::dayzero::openapi::Doc<H, Args> {
                doc #calls
            }
        }
    }
}

fn read_handler(handler: &TokenStream) -> Result<ItemFn> {
    let wrong = |error: Error| Error::new(error.span(), "`#[api]` stands above a handler");
    let function: ItemFn = syn::parse2(handler.clone()).map_err(wrong)?;
    if let Some(FnArg::Receiver(this)) = function.sig.inputs.first() {
        let text = "`#[api]` cannot describe a method: a handler is a function of its own";
        return Err(Error::new_spanned(this, text));
    }
    if function.sig.generics.type_params().next().is_some() {
        let text = "`#[api]` cannot describe a generic handler: use `doc(…)` and its methods where \
                    the route is";
        return Err(Error::new_spanned(&function.sig.generics, text));
    }
    Ok(function)
}

/// One line of the comment.
fn comment(attribute: &Attribute) -> Option<&Expr> {
    match &attribute.meta {
        Meta::NameValue(pair) if pair.path.is_ident("doc") => Some(&pair.value),
        _ => None,
    }
}

/// A call of a method of `Doc`, with errors in what it gets shown at `span`.
pub fn call(name: &syn::Ident, arguments: &TokenStream) -> TokenStream {
    let span = name.span();
    quote_spanned!(span=> .#name(#arguments))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn expand(entries: &str, handler: &str) -> String {
        let read = |text: &str| text.parse().unwrap();
        api(read(entries), read(handler)).to_string()
    }

    /// Whoever comes from another library, or makes a typo, reads what to write instead.
    #[test]
    fn a_mistake_says_what_to_write() {
        for (entries, expected) in [
            ("tga = \"notes\"", "`tga` is not known here"),
            ("post, path = \"/notes\"", "leave them out here"),
            ("security((\"key\" = []))", "`Access` of the route"),
            ("request_body = New", "`ValidJson` or `ValidForm`"),
            ("request_body(content = New)", "needs a `content_type`"),
            ("params((\"id\" = u64, Path))", "`ValidPath`"),
            ("params((\"size\" = u64, Query))", "`ValidQuery`"),
            ("params((\"x-try\" = u64))", "`Header` or `Cookie`"),
            ("form((\"picture\", Picture))", "`File` or `Text`"),
            ("form((\"picture\", File, required))", "There is `optional`"),
            ("responses((body = Note))", "needs its `status`"),
            ("responses((status = 2000))", "from 100 to 599"),
            ("responses((status = \"2XX\"))", "from 100 to 599"),
            (
                "responses((status = 200, status = 201))",
                "stands here twice",
            ),
            (
                "responses((status = 200, headers((\"etag\"))))",
                "`description`",
            ),
        ] {
            let code = expand(entries, "async fn save() {}");
            assert!(code.contains("compile_error"), "{entries}: {code}");
            assert!(code.contains(expected), "{entries}: {code}");
            // The rest is there, so this is the only message.
            assert!(code.contains("enum save"), "{entries}: {code}");
        }
        for (handler, expected) in [
            ("struct Save;", "above a handler"),
            ("async fn save(&self) {}", "cannot describe a method"),
            ("async fn save<T>(_: Json<T>) {}", "generic handler"),
        ] {
            let code = expand("", handler);
            assert!(code.contains(expected), "{handler}: {code}");
        }
    }

    #[test]
    fn the_handler_stays_as_it_is() {
        let handler = "/// Save.\n#[allow(unused)]\npub(crate) async fn save<'a>(_: &'a str) {}";
        let same: TokenStream = handler.parse().unwrap();
        let code = expand("", handler);
        assert!(code.starts_with(&same.to_string()), "{code}");
        assert!(code.contains("pub (crate) enum save"), "{code}");
        assert!(!code.contains("compile_error"), "{code}");
    }
}
