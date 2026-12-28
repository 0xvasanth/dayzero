//! Pieces that several entries share: `name = value`, a flag, and `"name" = value`.

use proc_macro2::Span;
use quote::quote;
use syn::parse::{Parse, ParseStream, Result};
use syn::punctuated::Punctuated;
use syn::token::Paren;
use syn::{Error, Expr, Ident, LitStr, Token, parenthesized};

/// `"short" = value`, as in the examples.
pub struct Named {
    pub name: LitStr,
    pub value: Expr,
}

impl Parse for Named {
    fn parse(input: ParseStream) -> Result<Self> {
        let name = input.parse()?;
        input.parse::<Token![=]>()?;
        let value = input.parse()?;
        Ok(Self { name, value })
    }
}

/// `= value`.
pub fn value<T: Parse>(input: ParseStream) -> Result<T> {
    input.parse::<Token![=]>()?;
    input.parse()
}

/// `(a, b, c)`.
pub fn list<T: Parse>(input: ParseStream) -> Result<Vec<T>> {
    let inside;
    parenthesized!(inside in input);
    let list = Punctuated::<T, Token![,]>::parse_terminated(&inside)?;
    Ok(list.into_iter().collect())
}

/// Every `name …` that is left, after the comma in front of it. `read` takes what follows the name.
pub fn each_key(
    input: ParseStream,
    known: &str,
    mut read: impl FnMut(&str, ParseStream) -> Result<bool>,
) -> Result<()> {
    let mut seen: Vec<String> = Vec::new();
    while !input.is_empty() {
        let key: Ident = input.parse()?;
        let name = key.to_string();
        if !read(&name, input)? {
            return Err(unknown(key.span(), &name, known));
        }
        if seen.contains(&name) {
            return Err(Error::new(
                key.span(),
                format!("`{name}` stands here twice"),
            ));
        }
        seen.push(name);
        if !input.is_empty() {
            input.parse::<Token![,]>()?;
        }
    }
    Ok(())
}

pub fn unknown(at: Span, name: &str, known: &str) -> Error {
    Error::new(at, format!("`{name}` is not known here. There is {known}"))
}

/// `example = value`, which has no name of its own, or `examples("short" = value, …)`.
pub fn examples(name: &str, input: ParseStream) -> Result<Vec<Named>> {
    if name == "examples" {
        return list(input);
    }
    let name = LitStr::new("example", input.span());
    let value = value(input)?;
    Ok(vec![Named { name, value }])
}

/// The methods `.example(…)` for all of them.
pub fn example_calls(examples: &[Named]) -> proc_macro2::TokenStream {
    let calls = examples
        .iter()
        .map(|Named { name, value }| quote!(.example(#name, #value)));
    quote!(#(#calls)*)
}

pub fn is_list(input: ParseStream) -> bool {
    input.peek(Paren)
}
