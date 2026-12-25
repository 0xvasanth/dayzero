//! How the items that a module makes public are written in findings.

use syn::{Attribute, Item, Visibility, ext::IdentExt};

use super::parse::{has_custom_path, is_public, leaves};

/// `mod routes`, with a note when its body is not in the usual file.
pub(super) fn describe_mod(module: &syn::ItemMod) -> String {
    let note = if module.content.is_some() {
        " (inline)"
    } else if has_custom_path(module) {
        " (path)"
    } else {
        ""
    };
    format!("mod {}{note}", module.ident.unraw())
}

pub(super) fn describe_call(call: &syn::ItemMacro) -> String {
    let path = call.mac.path.segments.iter();
    let path: Vec<_> = path.map(|s| s.ident.unraw().to_string()).collect();
    format!("macro call {}", path.join("::"))
}

/// The public names an item adds to its module.
pub(super) fn exported(item: &Item) -> Vec<String> {
    let named = |vis: &Visibility, kind: &str, name: &syn::Ident| {
        let name = is_public(vis).then(|| format!("pub {kind} {}", name.unraw()));
        name.into_iter().collect()
    };
    match item {
        Item::Mod(item) if is_public(&item.vis) => vec![format!("pub {}", describe_mod(item))],
        Item::Use(item) if is_public(&item.vis) => {
            let colons = if item.leading_colon.is_some() {
                "::"
            } else {
                ""
            };
            let names = leaves(&item.tree).into_iter();
            names
                .map(|leaf| format!("pub use {colons}{}", leaf.text()))
                .collect()
        }
        Item::ExternCrate(item) if is_public(&item.vis) => {
            let rename = item.rename.as_ref();
            let rename = rename.map(|(_, name)| format!(" as {}", name.unraw()));
            let name = item.ident.unraw();
            vec![format!(
                "pub extern crate {name}{}",
                rename.unwrap_or_default()
            )]
        }
        Item::Fn(item) => named(&item.vis, "fn", &item.sig.ident),
        Item::Struct(item) => named(&item.vis, "struct", &item.ident),
        Item::Enum(item) => named(&item.vis, "enum", &item.ident),
        Item::Union(item) => named(&item.vis, "union", &item.ident),
        Item::Trait(item) => named(&item.vis, "trait", &item.ident),
        Item::TraitAlias(item) => named(&item.vis, "trait", &item.ident),
        Item::Type(item) => named(&item.vis, "type", &item.ident),
        Item::Const(item) => named(&item.vis, "const", &item.ident),
        Item::Static(item) => named(&item.vis, "static", &item.ident),
        Item::Macro(call) if call.ident.is_none() => vec![describe_call(call)],
        Item::ForeignMod(_) => vec!["extern block".into()],
        Item::Mod(_) | Item::Use(_) | Item::ExternCrate(_) | Item::Impl(_) | Item::Macro(_) => {
            Vec::new()
        }
        _ => vec!["unrecognised item".into()],
    }
}

/// The macro an item gives to other crates.
pub(super) fn exported_macro(item: &Item) -> Option<String> {
    let Item::Macro(definition) = item else {
        return None;
    };
    let name = definition.ident.as_ref()?;
    let is_export = |attribute: &Attribute| match &attribute.meta {
        syn::Meta::List(list) if attribute.path().is_ident("cfg_attr") => {
            list.tokens.to_string().contains("macro_export")
        }
        _ => attribute.path().is_ident("macro_export"),
    };
    let exported = definition.attrs.iter().any(is_export);
    exported.then(|| format!("pub macro {}", name.unraw()))
}
