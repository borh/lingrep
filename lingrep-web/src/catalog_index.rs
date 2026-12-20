//! Startup discovery of lingrep pattern catalogs under an operator-supplied root.
//!
//! Request handling performs exact lookups against the immutable startup key set
//! and never resolves caller-supplied paths against the filesystem. Startup
//! discovery follows file symlinks under the pattern root, which is trusted
//! operator input.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use indexmap::IndexMap;

const CATALOG_EXTENSION: &str = "lx";

/// Maximum directory recursion depth during startup discovery;
/// `DirEntry::file_type()` does not follow directory symlinks.
const MAX_DEPTH: usize = 8;

/// Immutable map of catalog sources discovered at startup, keyed by
/// slash-separated paths relative to the discovery root.
#[derive(Debug, Default, Clone)]
pub struct CatalogIndex {
    entries: IndexMap<String, Arc<str>>,
}

impl CatalogIndex {
    /// Recursively loads `*.lx` files under `root`, sorted by relative path.
    ///
    /// Logs a warning and returns an empty index if `root` is absent or unreadable.
    #[must_use]
    pub fn discover(root: &Path) -> Self {
        let mut found: Vec<(String, Arc<str>)> = Vec::new();
        collect(root, root, 0, &mut found);
        found.sort_by(|(left, _), (right, _)| left.cmp(right));
        if found.is_empty() {
            tracing::warn!(
                root = %root.display(),
                "no lingrep patterns catalogs discovered; the catalog list will be empty"
            );
        }
        Self {
            entries: found.into_iter().collect(),
        }
    }

    /// Returns the catalog source for an exact relative path key, or `None` if absent.
    #[must_use]
    pub fn get(&self, key: &str) -> Option<&Arc<str>> {
        self.entries.get(key)
    }

    /// Keys in discovery order.
    pub fn keys(&self) -> impl ExactSizeIterator<Item = &str> {
        self.entries.keys().map(String::as_str)
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

fn collect(root: &Path, current: &Path, depth: usize, found: &mut Vec<(String, Arc<str>)>) {
    if depth > MAX_DEPTH {
        tracing::warn!(
            path = %current.display(),
            "catalog discovery depth bound reached; not descending further"
        );
        return;
    }
    let Ok(listing) = std::fs::read_dir(current) else {
        return;
    };
    for entry in listing.flatten() {
        let path = entry.path();
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if file_type.is_dir() {
            collect(root, &path, depth + 1, found);
        } else if path.extension().is_some_and(|ext| ext == CATALOG_EXTENSION) {
            let Ok(relative) = path.strip_prefix(root) else {
                continue;
            };
            // Use forward slashes so keys work verbatim as URL path suffixes on every platform.
            let key = relative
                .components()
                .map(|component| component.as_os_str().to_string_lossy())
                .collect::<Vec<_>>()
                .join("/");
            match lingrep_core::text_input::read_utf8_file(&path) {
                Ok(source) => found.push((key, Arc::from(source.as_str()))),
                Err(error) => tracing::warn!(
                    path = %path.display(),
                    %error,
                    "catalog unreadable; omitting it from the list"
                ),
            }
        }
    }
}

/// Returns the parent directory of `patterns`, or `.` when `patterns` has no parent component.
#[must_use]
pub fn default_root(patterns: &Path) -> PathBuf {
    match patterns.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.to_path_buf(),
        _ => PathBuf::from("."),
    }
}

#[cfg(test)]
mod tests {
    use super::{CatalogIndex, default_root};

    #[test]
    fn discovers_nested_catalogs_sorted_by_relative_path() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("sub")).unwrap();
        std::fs::write(dir.path().join("b.lx"), "b := [].\n").unwrap();
        std::fs::write(dir.path().join("a.lx"), "a := [].\n").unwrap();
        std::fs::write(dir.path().join("sub/c.lx"), "c := [].\n").unwrap();
        std::fs::write(dir.path().join("ignored.txt"), "not pattern").unwrap();

        let index = CatalogIndex::discover(dir.path());

        assert_eq!(
            index.keys().collect::<Vec<_>>(),
            ["a.lx", "b.lx", "sub/c.lx"]
        );
        assert_eq!(index.get("sub/c.lx").map(|s| &**s), Some("c := [].\n"));
        assert!(index.get("ignored.txt").is_none());
    }

    #[test]
    fn non_ascii_keys_are_admitted() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("パターン.lx"), "p := [].\n").unwrap();
        let index = CatalogIndex::discover(dir.path());
        assert_eq!(index.keys().collect::<Vec<_>>(), ["パターン.lx"]);
    }

    #[test]
    fn traversal_and_absolute_paths_are_not_keys() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.lx"), "a := [].\n").unwrap();

        let index = CatalogIndex::discover(dir.path());

        assert!(index.get("../a.lx").is_none());
        assert!(index.get("/etc/passwd").is_none());
        assert!(index.get("sub/../a.lx").is_none());
    }

    #[test]
    fn an_unreadable_root_degrades_to_an_empty_index() {
        let index = CatalogIndex::discover(std::path::Path::new("/lingrep-web/no/such/root"));
        assert!(index.is_empty());
        assert_eq!(index.len(), 0);
    }

    #[test]
    fn default_root_is_the_parent_of_the_patterns_path() {
        assert_eq!(
            default_root(std::path::Path::new("custom/catalog.lx")),
            std::path::PathBuf::from("custom")
        );
    }

    #[test]
    fn default_root_of_a_bare_filename_is_the_current_directory() {
        assert_eq!(
            default_root(std::path::Path::new("only.lx")),
            std::path::PathBuf::from(".")
        );
    }
}
