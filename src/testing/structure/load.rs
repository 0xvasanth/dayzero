//! Reading the workspace from `cargo metadata`.

use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use serde::Deserialize;

use super::krate::Dependency;
use super::{ArchError, Crate, Workspace, parse, resolve};

#[derive(Deserialize)]
struct Metadata {
    packages: Vec<Package>,
    workspace_root: PathBuf,
}

#[derive(Deserialize)]
struct Package {
    name: String,
    manifest_path: PathBuf,
    #[serde(default)]
    metadata: serde_json::Value,
    dependencies: Vec<PackageDependency>,
    targets: Vec<Target>,
}

#[derive(Deserialize)]
struct PackageDependency {
    name: String,
    rename: Option<String>,
}

#[derive(Deserialize)]
struct Target {
    name: String,
    kind: Vec<String>,
    src_path: PathBuf,
}

impl Target {
    fn is_lib(&self) -> bool {
        // `lib`, `rlib`, `dylib`, `cdylib`, `staticlib` and `proc-macro`.
        let is_lib = |kind: &String| kind.ends_with("lib") || kind == "proc-macro";
        self.kind.iter().any(is_lib)
    }

    fn is_bin(&self) -> bool {
        self.kind.iter().any(|kind| kind == "bin")
    }
}

impl Package {
    fn lib_name(&self) -> Option<String> {
        let lib = self.targets.iter().find(|target| target.is_lib())?;
        Some(code_name(&lib.name))
    }
}

/// How code writes a package name.
fn code_name(name: &str) -> String {
    name.replace('-', "_")
}

pub(super) fn workspace(dir: &Path, roles: &[&str]) -> Result<Workspace, ArchError> {
    let metadata = metadata(dir)?;
    if metadata.packages.is_empty() {
        return Err(ArchError::Metadata("the workspace has no crates".into()));
    }
    let crates = metadata
        .packages
        .iter()
        .map(|package| load_crate(package, &metadata, roles))
        .collect::<Result<_, _>>()?;
    let ws = Workspace {
        root: metadata.workspace_root,
        roles: roles.iter().map(|role| (*role).to_string()).collect(),
        crates,
    };
    resolve::fill_references(&ws);
    Ok(ws)
}

fn metadata(dir: &Path) -> Result<Metadata, ArchError> {
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let output = Command::new(cargo)
        .args(["metadata", "--no-deps", "--format-version", "1"])
        .arg("--manifest-path")
        .arg(dir.join("Cargo.toml"))
        .stdin(Stdio::null())
        .output()
        .map_err(|error| ArchError::Metadata(error.to_string()))?;
    if !output.status.success() {
        let reason = String::from_utf8_lossy(&output.stderr);
        return Err(ArchError::Metadata(reason.trim().to_string()));
    }
    serde_json::from_slice(&output.stdout).map_err(|error| ArchError::Metadata(error.to_string()))
}

fn load_crate(package: &Package, all: &Metadata, roles: &[&str]) -> Result<Crate, ArchError> {
    let root = &all.workspace_root;
    let manifest = fs::read_to_string(&package.manifest_path)
        .map_err(|error| source_error(&package.manifest_path, error))?
        .parse::<toml::Table>()
        .map_err(|error| source_error(&package.manifest_path, error.message()))?;
    let inherits_lints = manifest
        .get("lints")
        .and_then(|lints| lints.get("workspace"))
        .and_then(toml::Value::as_bool);

    let mut dependencies = BTreeMap::new();
    for dependency in &package.dependencies {
        let member = all.packages.iter().position(|p| p.name == dependency.name);
        let name = member
            .and_then(|index| all.packages[index].lib_name())
            .unwrap_or_else(|| code_name(&dependency.name));
        let used_as = dependency.rename.as_deref().map(code_name);
        dependencies.insert(
            used_as.unwrap_or_else(|| name.clone()),
            Dependency { name, member },
        );
    }

    let mut targets: Vec<_> = package
        .targets
        .iter()
        .filter(|target| target.is_lib() || target.is_bin())
        .collect();
    targets.sort_by_key(|target| !target.is_lib());
    let trees = targets
        .into_iter()
        .map(|target| parse::tree(&target.src_path, target.is_lib(), root))
        .collect::<Result<_, _>>()?;
    Ok(Crate {
        name: package.name.clone(),
        role: role(package, roles)?,
        manifest: relative(&package.manifest_path, root),
        inherits_lints: inherits_lints.unwrap_or(false),
        lib_name: package.lib_name(),
        dependencies,
        trees,
    })
}

fn role(package: &Package, roles: &[&str]) -> Result<Option<String>, ArchError> {
    let name = &package.name;
    let Some(role) = package.metadata.pointer("/dayzero/role") else {
        if roles.is_empty() {
            return Ok(None);
        }
        return Err(ArchError::Role(format!(
            "{name}: Cargo.toml has no role under [package.metadata.dayzero]"
        )));
    };
    match role.as_str() {
        Some(role) if roles.contains(&role) => Ok(Some(role.to_string())),
        _ => Err(ArchError::Role(format!(
            "{name}: the role {role} was not given to Workspace::load"
        ))),
    }
}

pub(super) fn source_error(path: &Path, reason: impl ToString) -> ArchError {
    ArchError::Source {
        path: path.display().to_string(),
        reason: reason.to_string(),
    }
}

/// A path from the workspace root, written the same on every platform.
pub(super) fn relative(path: &Path, root: &Path) -> String {
    let path = path.strip_prefix(root).unwrap_or(path);
    path.display().to_string().replace('\\', "/")
}
