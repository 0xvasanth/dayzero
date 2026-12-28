//! One entry of `#[api(…)]`, such as `tag = "notes"` or `params(…)`.

use proc_macro2::TokenStream;
use quote::{ToTokens, quote, quote_spanned};
use syn::parse::{Parse, ParseStream, Result};
use syn::spanned::Spanned;
use syn::{Error, Expr, Ident, LitStr, Token, Type, bracketed, parenthesized};

use crate::expand::call;
use crate::response::Response;
use crate::values::{Named, each_key, example_calls, examples, is_list, list, unknown, value};

const KEYS: &str = "`summary`, `description`, `operation_id`, `tag`, `tags`, `deprecated`, \
                    `responses`, `params`, `request_body`, `form`, `example`, `examples` and `edit`";

/// The methods of `Doc` that one entry calls.
pub struct Entry {
    pub calls: TokenStream,
}

impl Parse for Entry {
    fn parse(input: ParseStream) -> Result<Self> {
        let key: Ident = input.parse()?;
        let name = key.to_string();
        let calls = match name.as_str() {
            "summary" | "description" | "tag" | "edit" => {
                call(&key, &value::<Expr>(input)?.into_token_stream())
            }
            "operation_id" => {
                let text: Expr = value(input)?;
                quote!(.id(#text))
            }
            "tags" => {
                input.parse::<Token![=]>()?;
                let inside;
                bracketed!(inside in input);
                let tags = inside.parse_terminated(Expr::parse, Token![,])?.into_iter();
                quote!(#(.tag(#tags))*)
            }
            "deprecated" => quote!(.deprecated()),
            "responses" => {
                let responses = list::<Response>(input)?;
                quote!(#(.answer(#responses))*)
            }
            "params" => {
                let params = list::<Param>(input)?;
                quote!(#(.param(#params))*)
            }
            "request_body" => own_body(input)?,
            "form" => {
                let fields = list::<Field>(input)?;
                quote!(#(#fields)*)
            }
            // Also `example("short" = value)`.
            "example" if is_list(input) => example_calls(&list::<Named>(input)?),
            "example" | "examples" => example_calls(&examples(&name, input)?),
            _ => return Err(elsewhere(&key).unwrap_or_else(|| unknown(key.span(), &name, KEYS))),
        };
        Ok(Self { calls })
    }
}

/// What other libraries ask for here, and dayzero knows from somewhere else.
fn elsewhere(key: &Ident) -> Option<Error> {
    let text = match key.to_string().as_str() {
        "get" | "post" | "put" | "patch" | "delete" | "method" | "path" | "context_path" => {
            "the list of routes says the method and the address, so leave them out here"
        }
        "security" => "the `Access` of the route says who may call it, so leave this out here",
        _ => return None,
    };
    Some(Error::new(key.span(), text))
}

/// `("x-request-id" = String, Header, description = "…", required, example = "a")`.
struct Param {
    name: LitStr,
    place: TokenStream,
    shape: Option<Type>,
    description: Option<Expr>,
    required: bool,
    example: Option<Expr>,
}

impl Parse for Param {
    fn parse(input: ParseStream) -> Result<Self> {
        let inside;
        parenthesized!(inside in input);
        let name: LitStr = inside.parse()?;
        let shape = match inside.peek(Token![=]) {
            true => Some(value(&inside)?),
            false => None,
        };
        if inside.is_empty() {
            let text = "say where it is: `Header` or `Cookie`";
            return Err(Error::new(name.span(), text));
        }
        inside.parse::<Token![,]>()?;
        let place: Ident = inside.parse()?;
        let place = match place.to_string().as_str() {
            "Header" => quote!(header),
            "Cookie" => quote!(cookie),
            "Path" => return Err(checked(&place, "ValidPath")),
            "Query" => return Err(checked(&place, "ValidQuery")),
            _ => return Err(Error::new(place.span(), "this is `Header` or `Cookie`")),
        };
        if !inside.is_empty() {
            inside.parse::<Token![,]>()?;
        }
        let (mut description, mut required, mut example) = (None, false, None);
        let known = "`description`, `required` and `example`";
        each_key(&inside, known, |key, input| {
            match key {
                "description" => description = Some(value(input)?),
                "required" => required = true,
                "example" => example = Some(value(input)?),
                _ => return Ok(false),
            }
            Ok(true)
        })?;
        Ok(Self {
            name,
            place,
            shape,
            description,
            required,
            example,
        })
    }
}

/// The rules that a request keeps to come from what checks it.
fn checked(at: &Ident, argument: &str) -> Error {
    let text =
        format!("the argument `{argument}` of the handler describes this, and checks it too");
    Error::new(at.span(), text)
}

impl ToTokens for Param {
    fn to_tokens(&self, tokens: &mut TokenStream) {
        let (name, place) = (&self.name, &self.place);
        let shape = self.shape.iter();
        let shape = shape.map(|shape| quote_spanned!(shape.span()=> .shape::<#shape>()));
        let description = self.description.iter();
        let required = self.required.then(|| quote!(.required()));
        let example = self.example.iter();
        tokens.extend(quote! {
            ::dayzero::openapi::Param::#place(#name)
                #(#shape)* #(.description(#description))* #required #(.example(#example))*
        });
    }
}

/// `request_body(content = Order, content_type = "application/xml")`.
fn own_body(input: ParseStream) -> Result<TokenStream> {
    if !is_list(input) {
        let text = "the argument `ValidJson` or `ValidForm` of the handler describes the body. For \
                    one that the handler reads itself, write `request_body(content_type = \"…\")`";
        return Err(input.error(text));
    }
    let inside;
    let place = parenthesized!(inside in input);
    let (mut shape, mut kind) = (None::<Type>, None::<Expr>);
    each_key(&inside, "`content` and `content_type`", |key, input| {
        match key {
            "content" => shape = Some(value(input)?),
            "content_type" => kind = Some(value(input)?),
            _ => return Ok(false),
        }
        Ok(true)
    })?;
    let kind = kind.ok_or_else(|| Error::new(place.span.join(), "this needs a `content_type`"))?;
    Ok(match shape {
        Some(shape) => quote_spanned!(shape.span()=> .body_of::<#shape>(#kind)),
        None => quote!(.body(#kind)),
    })
}

/// `("picture", File)` or `("note", Text, optional)`, for a form that `Upload` reads.
struct Field {
    name: LitStr,
    method: TokenStream,
}

impl Parse for Field {
    fn parse(input: ParseStream) -> Result<Self> {
        let inside;
        parenthesized!(inside in input);
        let name = inside.parse()?;
        inside.parse::<Token![,]>()?;
        let kind: Ident = inside.parse()?;
        if !inside.is_empty() {
            inside.parse::<Token![,]>()?;
        }
        let mut optional = false;
        each_key(&inside, "`optional`", |key, _| {
            optional = key == "optional";
            Ok(optional)
        })?;
        let method = match (kind.to_string().as_str(), optional) {
            ("File", false) => quote!(file),
            ("File", true) => quote!(optional_file),
            ("Text", false) => quote!(text),
            ("Text", true) => quote!(optional_text),
            _ => return Err(Error::new(kind.span(), "this is `File` or `Text`")),
        };
        Ok(Self { name, method })
    }
}

impl ToTokens for Field {
    fn to_tokens(&self, tokens: &mut TokenStream) {
        let (name, method) = (&self.name, &self.method);
        tokens.extend(quote!(.#method(#name)));
    }
}
