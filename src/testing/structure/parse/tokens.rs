//! Finding names in code that is not parsed, such as the inside of a macro call.

use std::fs;

use proc_macro2::{Delimiter, Group, TokenStream, TokenTree};
use syn::{File, ItemExternCrate, ItemUse, Lit, UseTree, ext::IdentExt, visit::Visit};

use super::declaration::{Declaration, path_values};
use super::files::included_file;
use super::imports::{Binds, leaves};
use super::names::Collector;
use super::{MAX_DEPTH, UseKind};

/// The words before the name of a new item. Other items have a `:` or `=` after it.
const DEFINES: [&str; 5] = ["enum", "fn", "struct", "trait", "union"];

impl Collector<'_> {
    /// Read `include!`, or say that it cannot be read.
    pub(super) fn scan_include(&mut self, tokens: &TokenStream) {
        let source =
            included_file(self.file, tokens).and_then(|file| fs::read_to_string(file).ok());
        let Some(source) = source else {
            return self.unknown(&format!("include!({})", compact(tokens)));
        };
        if self.depth > MAX_DEPTH {
            return self.unknown("include! of a file that includes itself");
        }
        match source.parse::<TokenStream>() {
            Ok(tokens) => {
                self.depth += 1;
                self.scan(tokens, false);
                self.depth -= 1;
            }
            Err(_) => self.unknown(&format!("include!({})", compact(tokens))),
        }
    }

    /// Find names in code that is not parsed: the inside of a macro call or definition.
    /// With `strings`, text such as `with = "shop::codec"` counts as well.
    pub(super) fn scan(&mut self, tokens: TokenStream, strings: bool) {
        let tokens: Vec<TokenTree> = tokens.into_iter().collect();
        let mut at = 0;
        while at < tokens.len() {
            at += self.scan_at(&tokens, at, strings).max(1);
        }
    }

    /// Handle what starts at `at`. Returns how many tokens that was.
    fn scan_at(&mut self, tokens: &[TokenTree], at: usize, strings: bool) -> usize {
        match &tokens[at] {
            TokenTree::Group(group) => {
                self.scan(group.stream(), strings);
                1
            }
            TokenTree::Literal(literal) => {
                if strings
                    && let Lit::Str(text) = Lit::new(literal.clone())
                    && let Ok(path) = text.parse::<syn::Path>()
                    && path.segments.len() > 1
                {
                    self.visit_path(&path);
                }
                1
            }
            TokenTree::Ident(word) => {
                let word = word.to_string();
                let keyword = match word.as_str() {
                    "use" | "extern" => self.scan_statement(tokens, at),
                    "mod" => self.scan_mod(tokens, at),
                    "include" => self.scan_nested_include(tokens, at),
                    _ => None,
                };
                keyword.unwrap_or_else(|| self.scan_path(tokens, at, false))
            }
            TokenTree::Punct(_) if is_path_separator(tokens, at) => {
                // After a name or `>` it continues something else.
                let continues = at > 0
                    && match &tokens[at - 1] {
                        TokenTree::Ident(_) => true,
                        TokenTree::Punct(before) => before.as_char() == '>',
                        _ => false,
                    };
                if continues {
                    2
                } else {
                    2 + self.scan_path(tokens, at + 2, true)
                }
            }
            TokenTree::Punct(_) => 1,
        }
    }

    /// `use ...;` and `extern crate ...;`
    fn scan_statement(&mut self, tokens: &[TokenTree], at: usize) -> Option<usize> {
        let length = 1 + tokens[at..].iter().position(|token| is_punct(token, ';'))?;
        let statement: TokenStream = tokens[at..at + length].iter().cloned().collect();
        if let Ok(import) = syn::parse2::<ItemUse>(statement.clone()) {
            self.import(&import, false);
        } else if let Ok(import) = syn::parse2::<ItemExternCrate>(statement) {
            self.extern_crate(&import, false);
        } else {
            return None;
        }
        Some(length)
    }

    /// `mod name;` and `mod name { ... }`
    fn scan_mod(&mut self, tokens: &[TokenTree], at: usize) -> Option<usize> {
        let name = match tokens.get(at + 1)? {
            TokenTree::Ident(name) => name.unraw().to_string(),
            token if is_punct(token, '$') => {
                self.unknown("mod named by a macro");
                return None;
            }
            _ => return None,
        };
        let items = match tokens.get(at + 2)? {
            token if is_punct(token, ';') => None,
            TokenTree::Group(body) if body.delimiter() == Delimiter::Brace => {
                Some(syn::parse2::<File>(body.stream()).ok()?.items)
            }
            _ => return None,
        };
        let paths = preceding_attributes(tokens, at)
            .iter()
            .flat_map(|attribute| path_values(attribute.stream()))
            .collect();
        self.declarations.push(Declaration {
            name,
            paths,
            optional: true,
            items,
        });
        Some(3)
    }

    fn scan_nested_include(&mut self, tokens: &[TokenTree], at: usize) -> Option<usize> {
        match (tokens.get(at + 1)?, tokens.get(at + 2)?) {
            (bang, TokenTree::Group(input)) if is_punct(bang, '!') => {
                self.scan_include(&input.stream());
                Some(3)
            }
            _ => None,
        }
    }

    fn scan_path(&mut self, tokens: &[TokenTree], start: usize, global: bool) -> usize {
        // `$name::x` depends on what the macro is given. `$crate::x` is this crate.
        let from_macro = start > 0 && is_punct(&tokens[start - 1], '$');
        let mut segments = Vec::new();
        let mut at = start;
        while let Some(TokenTree::Ident(word)) = tokens.get(at) {
            segments.push(word.unraw().to_string());
            at += 1;
            if !is_path_separator(tokens, at) {
                break;
            }
            at += 2;
        }
        if segments.is_empty() {
            return 0;
        }
        let skip = from_macro && segments[0] != "crate";
        let ends_open = at > start && is_path_separator(tokens, at.saturating_sub(2));
        let kind = match tokens.get(at) {
            Some(TokenTree::Group(group)) if ends_open && group.delimiter() == Delimiter::Brace => {
                // `a::{b, c}`, as in a `use` that a macro assembles.
                let tree: TokenStream = tokens[start..=at].iter().cloned().collect();
                if !skip && let Ok(tree) = syn::parse2::<UseTree>(tree) {
                    for leaf in leaves(&tree) {
                        let kind = match leaf.binds {
                            Binds::All => UseKind::Glob,
                            _ => UseKind::Import,
                        };
                        self.used(leaf.segments, global, kind);
                    }
                    return at + 1 - start;
                }
                UseKind::Path
            }
            Some(token) if ends_open && is_punct(token, '*') => {
                at += 1;
                UseKind::Glob
            }
            _ => UseKind::Path,
        };
        let is_label = at == start + 1 && is_label(tokens, start);
        if !skip && !is_label {
            self.used(segments, global, kind);
        }
        at - start
    }
}

/// Whether a lone name belongs to what is around it, so that no import can be meant: a field, a
/// method, a lifetime, an item that is defined here, or the `name` of `name: value` and
/// `name = value`.
fn is_label(tokens: &[TokenTree], at: usize) -> bool {
    let before = |back, sign| at >= back && is_punct(&tokens[at - back], sign);
    let after = |on, sign| {
        tokens
            .get(at + on)
            .is_some_and(|token| is_punct(token, sign))
    };
    let is_defined = at > 0
        && matches!(&tokens[at - 1], TokenTree::Ident(word) if DEFINES.iter().any(|it| word == it));
    // `0..LIMIT` is no field, and `==` and `=>` give no name to a value.
    is_defined
        || (before(1, '.') && !before(2, '.'))
        || before(1, '\'')
        || after(1, ':')
        || (after(1, '=') && !after(2, '=') && !after(2, '>'))
}

/// The `[...]` of each attribute before a `mod`, looking past `pub`.
fn preceding_attributes(tokens: &[TokenTree], mut at: usize) -> Vec<&Group> {
    let mut found = Vec::new();
    while at > 0 {
        at -= 1;
        match &tokens[at] {
            TokenTree::Ident(word) if word == "pub" => {}
            TokenTree::Group(group) if group.delimiter() == Delimiter::Bracket => found.push(group),
            TokenTree::Group(group) if group.delimiter() == Delimiter::Parenthesis => {}
            token if is_punct(token, '#') => {}
            _ => break,
        }
    }
    found
}

pub(super) fn is_punct(token: &TokenTree, expected: char) -> bool {
    matches!(token, TokenTree::Punct(punct) if punct.as_char() == expected)
}

fn is_path_separator(tokens: &[TokenTree], at: usize) -> bool {
    let colon = |at: usize| tokens.get(at).is_some_and(|token| is_punct(token, ':'));
    colon(at) && colon(at + 1)
}

/// Tokens as text, on one line and without spaces, so that it does not depend on layout.
fn compact(tokens: &TokenStream) -> String {
    tokens.to_string().split_whitespace().collect()
}
