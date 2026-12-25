//! Noting the names that the items of a module have and use.

use std::path::Path;

use syn::{
    Attribute, Item, ItemExternCrate, ItemMod, ItemUse, Meta, Visibility,
    ext::IdentExt,
    visit::{self, Visit},
};

use super::declaration::{Declaration, declaration, is_conditional};
use super::files::{included_file, read};
use super::imports::{Binds, is_public, leaves};
use super::{Binding, MAX_DEPTH, Name, Scope, Use, UseKind};

/// Notes the names in the items of one module.
pub(super) struct Collector<'a> {
    pub(super) file: &'a Path,
    pub(super) scope: Scope,
    pub(super) declarations: Vec<Declaration>,
    /// How far inside `include!` the current code is.
    pub(super) depth: usize,
}

impl<'a> Collector<'a> {
    pub(super) fn new(file: &'a Path) -> Self {
        Self {
            file,
            scope: Scope::default(),
            declarations: Vec::new(),
            depth: 0,
        }
    }

    /// Add the items of each included file after its `include!`.
    pub(super) fn with_included(&mut self, items: Vec<Item>, depth: usize) -> Vec<Item> {
        let mut all = Vec::new();
        for item in items {
            let included = match &item {
                Item::Macro(call) if call.mac.path.is_ident("include") => {
                    included_file(self.file, &call.mac.tokens).and_then(|file| read(&file).ok())
                }
                _ => None,
            };
            all.push(item);
            match included {
                Some(_) if depth > MAX_DEPTH => {
                    self.unknown("include! of a file that includes itself");
                }
                Some(file) => all.extend(self.with_included(file.items, depth + 1)),
                // `scan_include` reports it.
                None => {}
            }
        }
        all
    }

    pub(super) fn unknown(&mut self, what: &str) {
        self.scope.unknown.insert(what.to_string());
    }

    /// An item directly in the module.
    pub(super) fn item(&mut self, item: &Item) {
        let (name, attrs, is_type) = match item {
            Item::Mod(module) => {
                for attribute in &module.attrs {
                    self.visit_attribute(attribute);
                }
                self.declarations.push(declaration(module));
                return;
            }
            Item::Use(import) => return self.import(import, !is_conditional(&import.attrs)),
            Item::ExternCrate(import) => {
                return self.extern_crate(import, !is_conditional(&import.attrs));
            }
            Item::Struct(item) => (&item.ident, &item.attrs, true),
            Item::Enum(item) => (&item.ident, &item.attrs, true),
            Item::Union(item) => (&item.ident, &item.attrs, true),
            Item::Trait(item) => (&item.ident, &item.attrs, true),
            Item::TraitAlias(item) => (&item.ident, &item.attrs, true),
            Item::Type(item) => (&item.ident, &item.attrs, true),
            Item::Fn(item) => (&item.sig.ident, &item.attrs, false),
            Item::Const(item) => (&item.ident, &item.attrs, false),
            Item::Static(item) => (&item.ident, &item.attrs, false),
            // syn could not make sense of it, but its tokens are there.
            Item::Verbatim(tokens) => return self.scan(tokens.clone(), false),
            other => return self.visit_item(other),
        };
        let names = if is_type && !is_conditional(attrs) {
            &mut self.scope.types
        } else {
            &mut self.scope.values
        };
        names.insert(name.unraw().to_string());
        self.visit_item(item);
    }

    pub(super) fn used(&mut self, segments: Vec<String>, global: bool, kind: UseKind) {
        let name = Name { segments, global };
        self.scope.uses.push(Use { name, kind });
    }

    fn bind(&mut self, name: String, target: Name, certain: bool) {
        let binding = Binding { target, certain };
        self.scope.bindings.entry(name).or_default().push(binding);
    }

    pub(super) fn import(&mut self, import: &ItemUse, certain: bool) {
        for attribute in &import.attrs {
            self.visit_attribute(attribute);
        }
        let global = import.leading_colon.is_some();
        for leaf in leaves(&import.tree) {
            let name = Name {
                segments: leaf.segments.clone(),
                global,
            };
            let kind = match (&leaf.binds, is_public(&import.vis)) {
                (Binds::All, _) => UseKind::Glob,
                (_, true) => UseKind::Export,
                (_, false) => UseKind::Import,
            };
            match leaf.binds {
                Binds::All => self.scope.globs.push(name),
                Binds::Name(bound) => self.bind(bound, name, certain),
                Binds::Nothing => {}
            }
            self.used(leaf.segments, global, kind);
        }
    }

    pub(super) fn extern_crate(&mut self, import: &ItemExternCrate, certain: bool) {
        let krate = import.ident.unraw().to_string();
        let bound = match &import.rename {
            Some((_, name)) => name.unraw().to_string(),
            None => krate.clone(),
        };
        let itself = krate == "self";
        let segments = vec![if itself { "crate".to_string() } else { krate }];
        let target = Name {
            segments: segments.clone(),
            global: !itself,
        };
        self.bind(bound, target, certain);
        let kind = if is_public(&import.vis) {
            UseKind::Export
        } else {
            UseKind::Import
        };
        self.used(segments, !itself, kind);
    }
}

impl<'ast> Visit<'ast> for Collector<'_> {
    // These are called for code inside functions, where names hold for that block only.

    fn visit_item_use(&mut self, import: &'ast ItemUse) {
        self.import(import, false);
    }

    fn visit_item_extern_crate(&mut self, import: &'ast ItemExternCrate) {
        self.extern_crate(import, false);
    }

    fn visit_item_mod(&mut self, module: &'ast ItemMod) {
        if module.content.is_none() {
            self.unknown(&format!("mod {} inside a function", module.ident));
        }
        visit::visit_item_mod(self, module);
    }

    fn visit_path(&mut self, path: &'ast syn::Path) {
        let segments = path.segments.iter();
        let segments = segments.map(|s| s.ident.unraw().to_string()).collect();
        self.used(segments, path.leading_colon.is_some(), UseKind::Path);
        visit::visit_path(self, path);
    }

    fn visit_macro(&mut self, call: &'ast syn::Macro) {
        self.visit_path(&call.path);
        if call.path.is_ident("include") {
            self.scan_include(&call.tokens);
        } else {
            self.scan(call.tokens.clone(), false);
        }
    }

    fn visit_attribute(&mut self, attribute: &'ast Attribute) {
        if attribute.path().is_ident("doc") || attribute.path().is_ident("path") {
            return;
        }
        self.visit_path(attribute.path());
        match &attribute.meta {
            Meta::Path(_) => {}
            Meta::List(list) => self.scan(list.tokens.clone(), true),
            Meta::NameValue(pair) => self.visit_expr(&pair.value),
        }
    }

    /// `pub(in some::module)` does not use the module.
    fn visit_visibility(&mut self, _: &'ast Visibility) {}
}
