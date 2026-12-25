//! What a `mod` declaration says about where the module is.

use proc_macro2::{TokenStream, TokenTree};
use syn::{Attribute, Item, ItemMod, Lit, LitStr, Meta, ext::IdentExt};

use super::tokens::is_punct;

/// A `mod` declaration, from an item or from the inside of a macro call.
pub(super) struct Declaration {
    pub(super) name: String,
    /// From `#[path]`, including those that only some builds use.
    pub(super) paths: Vec<String>,
    /// Not every build has it, so its file may be missing.
    pub(super) optional: bool,
    pub(super) items: Option<Vec<Item>>,
}

/// Whether only some builds have an item.
pub(super) fn is_conditional(attrs: &[Attribute]) -> bool {
    attrs
        .iter()
        .any(|a| a.path().is_ident("cfg") || a.path().is_ident("cfg_attr"))
}

/// Whether a module's file is chosen with `#[path]`.
pub(in crate::testing::structure) fn has_custom_path(module: &ItemMod) -> bool {
    !declaration(module).paths.is_empty()
}

pub(super) fn declaration(module: &ItemMod) -> Declaration {
    let mut paths = Vec::new();
    for attribute in &module.attrs {
        match &attribute.meta {
            Meta::NameValue(pair) if attribute.path().is_ident("path") => {
                if let syn::Expr::Lit(value) = &pair.value
                    && let Lit::Str(value) = &value.lit
                {
                    paths.push(value.value());
                }
            }
            Meta::List(list) if attribute.path().is_ident("cfg_attr") => {
                paths.extend(path_values(list.tokens.clone()));
            }
            _ => {}
        }
    }
    Declaration {
        name: module.ident.unraw().to_string(),
        paths,
        optional: is_conditional(&module.attrs),
        items: module.content.as_ref().map(|(_, items)| items.clone()),
    }
}

/// The values of `path = "..."` anywhere in an attribute.
pub(super) fn path_values(tokens: TokenStream) -> Vec<String> {
    let tokens: Vec<TokenTree> = tokens.into_iter().collect();
    let mut found = Vec::new();
    for (at, token) in tokens.iter().enumerate() {
        match token {
            TokenTree::Group(group) => found.extend(path_values(group.stream())),
            TokenTree::Ident(word) if word == "path" => {
                if let (Some(equals), Some(value)) = (tokens.get(at + 1), tokens.get(at + 2))
                    && is_punct(equals, '=')
                    && let Ok(value) = syn::parse2::<LitStr>(value.clone().into())
                {
                    found.push(value.value());
                }
            }
            _ => {}
        }
    }
    found
}
