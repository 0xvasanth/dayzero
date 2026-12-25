//! How a key becomes the name of a file, and back.
//!
//! `pictures/42.png` is stored as `pictures+/42.png`. The `+` keeps the file `a` apart from the
//! folder of `a/b`. Capital letters and everything unusual are written as `%41`, because many
//! disks take `A` and `a` for the same name, or change how `é` is spelt.

use std::path::{Path, PathBuf};

use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, percent_decode_str, utf8_percent_encode};

const CHANGED: &AsciiSet = &changed();
/// The file for a key that ends with `/`, which has no name of its own.
const NO_NAME: &str = "%";

const fn changed() -> AsciiSet {
    let mut set = NON_ALPHANUMERIC.remove(b'-').remove(b'.').remove(b'_');
    let mut letter = b'A';
    while letter <= b'Z' {
        set = set.add(letter);
        letter += 1;
    }
    set
}

/// Where the file for `key` is, below the folder of all files. The key has been checked, so no
/// part of it is `.` or `..`.
pub(super) fn path(key: &str) -> PathBuf {
    let encode = |part: &str| utf8_percent_encode(part, CHANGED).to_string();
    let mut parts = key.split('/').map(encode);
    // `split` returns at least one part.
    let last = parts.next_back().unwrap_or_default();
    let mut path: PathBuf = parts.map(|part| part + "+").collect();
    path.push(if last.is_empty() { NO_NAME } else { &last });
    path
}

/// The key of a file, or `None` for a file that dayzero did not name.
pub(super) fn key(relative: &Path) -> Option<String> {
    let mut parts = Vec::new();
    for part in relative.iter() {
        parts.push(part.to_str()?);
    }
    let last = parts.pop()?;
    let mut key = String::new();
    for part in parts {
        key.push_str(&decode(part.strip_suffix('+')?)?);
        key.push('/');
    }
    if last != NO_NAME {
        key.push_str(&decode(last)?);
    }
    (path(&key) == relative).then_some(key)
}

fn decode(part: &str) -> Option<String> {
    let decoded = percent_decode_str(part).decode_utf8().ok()?;
    Some(decoded.into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_key_has_a_name_of_its_own_and_comes_back() {
        let keys = [
            "a",
            "A",
            "a/b",
            "a+/b",
            "a+",
            "a/",
            "a//",
            "a//b",
            "%",
            "%/",
            "%41",
            "é",
            "e\u{301}",
            "日本 語.txt",
            ".hidden",
            "...",
            "a\\b",
            "c:",
            "a%2Fb",
        ];
        let paths: Vec<PathBuf> = keys.iter().map(|key| path(key)).collect();
        for (key_text, path) in keys.iter().zip(&paths) {
            assert_eq!(key(path).as_deref(), Some(*key_text));
        }
        // Disks that take `A` and `a` for the same name must not mix two of them up.
        let mut paths: Vec<_> = paths
            .iter()
            .map(|path| path.to_str().unwrap().to_lowercase())
            .collect();
        paths.sort();
        paths.dedup();
        assert_eq!(paths.len(), keys.len());
        assert_eq!(path("pictures/42.png"), Path::new("pictures+/42.png"));
    }

    #[test]
    fn files_that_others_put_there_have_no_key() {
        for foreign in [".DS_Store", "folder/file", "a b"] {
            assert_eq!(key(Path::new(foreign)), None, "{foreign}");
        }
    }
}
