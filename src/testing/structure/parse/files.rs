//! Finding the file of each module, as the compiler does.

use std::fs;
use std::path::{Component, Path, PathBuf};

use proc_macro2::TokenStream;
use syn::{File, Item, LitStr};

use super::declaration::Declaration;
use super::names::Collector;
use super::{MAX_DEPTH, Scope, Tree};
use crate::testing::structure::load::{relative, source_error};
use crate::testing::structure::{ArchError, Module};

/// Read a library or binary, starting from its root file.
pub(in crate::testing::structure) fn tree(
    root_file: &Path,
    is_lib: bool,
    ws_root: &Path,
) -> Result<Tree, ArchError> {
    let mut parser = Parser {
        ws_root,
        tree: Tree {
            is_lib,
            modules: Vec::new(),
        },
        open: Vec::new(),
    };
    let dir = parent(root_file);
    parser.file(root_file, dir.to_path_buf(), Vec::new(), None)?;
    Ok(parser.tree)
}

struct Parser<'a> {
    ws_root: &'a Path,
    tree: Tree,
    /// Files being read, to notice a file that includes itself.
    open: Vec<PathBuf>,
}

/// Where a module's own `mod` declarations look for files.
#[derive(Clone)]
struct Place {
    file: PathBuf,
    /// For `mod name;`.
    dir: PathBuf,
    /// For `#[path = "..."]`.
    path_dir: PathBuf,
}

fn parent(file: &Path) -> &Path {
    file.parent().unwrap_or(Path::new(""))
}

/// Remove `..`, so that one file always has one name.
fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir
                if matches!(out.components().next_back(), Some(Component::Normal(_))) =>
            {
                out.pop();
            }
            part => out.push(part),
        }
    }
    out
}

pub(super) fn read(file: &Path) -> Result<File, ArchError> {
    let source = fs::read_to_string(file).map_err(|error| source_error(file, error))?;
    syn::parse_file(&source).map_err(|error| source_error(file, error))
}

/// The file that `include!` names, if it is plain text.
pub(super) fn included_file(from: &Path, tokens: &TokenStream) -> Option<PathBuf> {
    let name = syn::parse2::<LitStr>(tokens.clone()).ok()?.value();
    let file = normalize(&parent(from).join(name));
    file.is_file().then_some(file)
}

impl Parser<'_> {
    fn file(
        &mut self,
        file: &Path,
        dir: PathBuf,
        path: Vec<String>,
        parent_module: Option<usize>,
    ) -> Result<usize, ArchError> {
        if self.open.iter().any(|open| open == file) || self.open.len() > MAX_DEPTH {
            return Err(source_error(file, "the file includes itself"));
        }
        self.open.push(file.to_path_buf());
        let items = read(file)?.items;
        let place = Place {
            file: file.to_path_buf(),
            dir,
            path_dir: parent(file).to_path_buf(),
        };
        let index = self.module(items, &place, path, parent_module);
        self.open.pop();
        index
    }

    fn module(
        &mut self,
        items: Vec<Item>,
        place: &Place,
        path: Vec<String>,
        parent_module: Option<usize>,
    ) -> Result<usize, ArchError> {
        let index = self.tree.modules.len();
        self.tree.modules.push(Module {
            path: path.clone(),
            file: relative(&place.file, self.ws_root),
            items: Vec::new(),
            scope: Scope::default(),
            references: Default::default(),
        });
        let mut collector = Collector::new(&place.file);
        let items = collector.with_included(items, 0);
        for item in &items {
            collector.item(item);
        }
        let Collector {
            mut scope,
            declarations,
            ..
        } = collector;
        scope.parent = parent_module;

        for declaration in declarations {
            let mut path = path.clone();
            path.push(declaration.name.clone());
            let name = declaration.name.clone();
            if declaration.optional {
                scope.optional.insert(name.clone());
            }
            for child in self.declared(declaration, place, path, index, &mut scope)? {
                scope.children.push((name.clone(), child));
            }
        }
        let module = &mut self.tree.modules[index];
        module.items = items;
        module.scope = scope;
        Ok(index)
    }

    /// Load the module of a declaration. There can be several, since `cfg_attr` can give
    /// each platform its own file.
    fn declared(
        &mut self,
        declaration: Declaration,
        place: &Place,
        path: Vec<String>,
        parent_module: usize,
        scope: &mut Scope,
    ) -> Result<Vec<usize>, ArchError> {
        let Declaration {
            name,
            paths,
            optional,
            items,
        } = declaration;
        if let Some(items) = items {
            let dir = match paths.first() {
                Some(custom) => place.path_dir.join(custom),
                None => place.dir.join(&name),
            };
            let place = Place {
                file: place.file.clone(),
                path_dir: dir.clone(),
                dir,
            };
            return Ok(vec![self.module(
                items,
                &place,
                path,
                Some(parent_module),
            )?]);
        }

        let mut files: Vec<_> = paths
            .iter()
            .map(|custom| {
                let file = normalize(&place.path_dir.join(custom));
                let dir = parent(&file).to_path_buf();
                (file, dir)
            })
            .collect();
        // With a plain `#[path]` the usual places are not used.
        if paths.is_empty() || optional {
            let dir = place.dir.join(&name);
            files.push((place.dir.join(format!("{name}.rs")), dir.clone()));
            files.push((dir.join("mod.rs"), dir));
        }
        files.retain(|(file, _)| file.is_file());
        if files.is_empty() {
            if optional {
                scope.unknown.insert(format!("mod {name} has no file"));
                return Ok(Vec::new());
            }
            let reason = format!("mod {name}: its file does not exist");
            return Err(source_error(&place.file, reason));
        }
        files
            .into_iter()
            .map(|(file, dir)| self.file(&file, dir, path.clone(), Some(parent_module)))
            .collect()
    }
}
