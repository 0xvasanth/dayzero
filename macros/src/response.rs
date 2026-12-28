//! One answer in `responses(…)`, and a header of it.

use proc_macro2::TokenStream;
use quote::{ToTokens, quote, quote_spanned};
use syn::parse::{Parse, ParseStream, Result};
use syn::spanned::Spanned;
use syn::{Error, Expr, Lit, LitStr, Token, Type, parenthesized};

use crate::values::{Named, each_key, example_calls, examples, list, value};

const KEYS: &str = "`status`, `description`, `body`, `content_type`, `headers`, `example` and \
                    `examples`";

/// `(status = 201, body = Note, description = "It is new")`.
pub struct Response {
    status: Expr,
    description: Option<Expr>,
    body: Option<Type>,
    content_type: Option<Expr>,
    headers: Vec<Header>,
    examples: Vec<Named>,
}

impl Parse for Response {
    fn parse(input: ParseStream) -> Result<Self> {
        let inside;
        let place = parenthesized!(inside in input);
        let (mut status, mut description, mut body, mut content_type) = (None, None, None, None);
        let (mut headers, mut shown) = (Vec::new(), Vec::new());
        each_key(&inside, KEYS, |name, input| {
            match name {
                "status" => status = Some(value(input)?),
                "description" => description = Some(value(input)?),
                "body" => body = Some(value(input)?),
                "content_type" => content_type = Some(value(input)?),
                "headers" => headers = list(input)?,
                "example" | "examples" => shown.extend(examples(name, input)?),
                _ => return Ok(false),
            }
            Ok(true)
        })?;
        let missing = || Error::new(place.span.join(), "a response needs its `status`");
        Ok(Self {
            status: status.ok_or_else(missing).and_then(in_range)?,
            description,
            body,
            content_type,
            headers,
            examples: shown,
        })
    }
}

/// A number that no status has would only fail when the app starts.
fn in_range(status: Expr) -> Result<Expr> {
    if let Expr::Lit(literal) = &status {
        let number = match &literal.lit {
            Lit::Int(number) => number.base10_parse().unwrap_or(0),
            _ => 0,
        };
        if !(100..=599).contains(&number) {
            let text = "a status is a number from 100 to 599, or a `StatusCode`";
            return Err(Error::new_spanned(status, text));
        }
    }
    Ok(status)
}

impl ToTokens for Response {
    fn to_tokens(&self, tokens: &mut TokenStream) {
        let status = &self.status;
        let status = match status {
            Expr::Lit(_) => quote! {
                ::dayzero::StatusCode::from_u16(#status).expect("`#[api]` checked the number")
            },
            status => quote!(#status),
        };
        let answer = quote!(::dayzero::openapi::Answer);
        let start = match (&self.body, &self.content_type) {
            (None, None) => quote!(#answer::with_status(#status)),
            (None, Some(kind)) => quote!(#answer::content(#status, #kind)),
            // At the type, for the message when it has no schema.
            (Some(body), None) => quote_spanned!(body.span()=> #answer::json::<#body>(#status)),
            (Some(body), Some(kind)) => {
                quote_spanned!(body.span()=> #answer::content(#status, #kind).shape::<#body>())
            }
        };
        let description = self.description.iter();
        let headers = &self.headers;
        let examples = example_calls(&self.examples);
        tokens.extend(quote!(#start #(.description(#description))* #(#headers)* #examples));
    }
}

/// `("etag", description = "Its version")`.
struct Header {
    name: LitStr,
    description: Expr,
}

impl Parse for Header {
    fn parse(input: ParseStream) -> Result<Self> {
        let inside;
        parenthesized!(inside in input);
        let name: LitStr = inside.parse()?;
        let mut description = None;
        if !inside.is_empty() {
            inside.parse::<Token![,]>()?;
        }
        each_key(&inside, "`description`", |key, input| {
            if key != "description" {
                return Ok(false);
            }
            description = Some(value(input)?);
            Ok(true)
        })?;
        let missing = || Error::new(name.span(), "a header needs its `description`");
        let description = description.ok_or_else(missing)?;
        Ok(Self { name, description })
    }
}

impl ToTokens for Header {
    fn to_tokens(&self, tokens: &mut TokenStream) {
        let (name, description) = (&self.name, &self.description);
        tokens.extend(quote!(.header(#name, #description)));
    }
}
