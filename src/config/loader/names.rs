//! The names of settings, as keys and as variables.

/// The keys leading to a setting.
pub(crate) type Path = Vec<String>;

/// Names that work without the app's prefix.
pub(crate) const WELL_KNOWN: &[(&str, &[&str])] = &[
    ("DATABASE_URL", &["database", "url"]),
    ("REDIS_URL", &["redis", "url"]),
    ("PORT", &["server", "port"]),
    ("GOOGLE_CLOUD_PROJECT", &["log", "gcp_project"]),
];

/// The setting that a well-known name means.
pub(crate) fn well_known(name: &str) -> Option<Path> {
    let (_, path) = WELL_KNOWN.iter().find(|(known, _)| *known == name)?;
    Some(owned(path))
}

pub(crate) fn owned(path: &[&str]) -> Path {
    path.iter().map(|key| key.to_string()).collect()
}

/// A key as it appears in a variable name: `pool_size`, `pool-size` and `poolSize`
/// are all `POOL_SIZE`.
pub(crate) fn env_form(key: &str) -> String {
    let mut out = String::with_capacity(key.len() + 2);
    let mut after_word = false;
    for c in key.chars() {
        if c.is_ascii_uppercase() && after_word {
            out.push('_');
        }
        after_word = c.is_ascii_lowercase() || c.is_ascii_digit();
        out.push(if c.is_alphanumeric() {
            c.to_ascii_uppercase()
        } else {
            '_'
        });
    }
    out
}

/// A path as the part of a variable name after the prefix.
pub(crate) fn joined(path: &[String], separator: &str) -> String {
    path.iter()
        .map(|key| env_form(key))
        .collect::<Vec<_>>()
        .join(separator)
}

/// `path` with one more key.
pub(crate) fn child(path: &[String], key: &str) -> Path {
    [path, &[key.to_string()]].concat()
}

/// Whether this variable comes from Kubernetes. Next to a service called `notes`, every container
/// gets `NOTES_SERVICE_HOST`, `NOTES_PORT` and others like them, whether it wants them or not.
pub(crate) fn is_from_kubernetes(name: &str, value: &str) -> bool {
    let has_port = ["_TCP", "_UDP", "_SCTP"]
        .iter()
        .any(|end| name.contains(end));
    name.ends_with("_SERVICE_HOST")
        || name.contains("_SERVICE_PORT")
        || (name.contains("_PORT_") && has_port)
        || (name.ends_with("_PORT") && value.contains("://"))
}

/// Whether `name` is `pattern`, where a trailing `*` stands for any ending.
pub(crate) fn matches(pattern: &str, name: &str) -> bool {
    match pattern.strip_suffix('*') {
        Some(start) => name.starts_with(start),
        None => pattern == name,
    }
}
