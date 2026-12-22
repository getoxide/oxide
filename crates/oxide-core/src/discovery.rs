//! Finds Git repositories under the scan roots, those inside another repository's
//! folders included. A parallel walk with a depth limit.

use oxide_platform::sync::LockExt as _;
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use rayon::prelude::*;

/// How many folders below a scan root are looked into (the root is depth 0).
const MAX_DEPTH: usize = 5;

/// Dependency, build, OS, and media folders; nothing worth discovering lives in them.
const SKIPPED: &[&str] = &[
    "node_modules",
    "target",
    "build",
    "dist",
    "out",
    "vendor",
    "venv",
    "__pycache__",
    "Pods",
    // OS, system, and user media folders under home.
    "AppData",
    "Application Data",
    "Cookies",
    "Local Settings",
    "My Documents",
    "NetHood",
    "PrintHood",
    "Recent",
    "SendTo",
    "Start Menu",
    "Templates",
    "Contacts",
    "Favorites",
    "Links",
    "Saved Games",
    "Searches",
    "3D Objects",
    "Library",
    "Applications",
    "Pictures",
    "Music",
    "Movies",
    "Videos",
    "Public",
];

/// Default scan root: the user's home folder, without guessing fixed subfolder names.
pub fn default_roots(user_home: &Path) -> Vec<PathBuf> {
    vec![user_home.to_path_buf()]
}

/// Canonical (symlink-resolved) paths of every repository under `roots`, sorted.
/// A repository is a folder holding a `.git` directory. Roots that don't exist
/// are ignored.
pub fn find_repositories(roots: &[PathBuf]) -> Vec<PathBuf> {
    let visited = Mutex::new(HashSet::new());
    let mut found: Vec<PathBuf> = roots
        .par_iter()
        .filter_map(|root| root.canonicalize().ok())
        .flat_map_iter(|root| walk(&root, 0, false, &visited))
        .map(|path| dunce::simplified(&path).to_path_buf())
        .collect();
    found.sort();
    found.dedup();
    found
}

/// `in_repository`: `dir` is below a repository. Symlinks there are the repository's content,
/// which a clone brings from elsewhere, so they are not followed.
fn walk(
    dir: &Path,
    depth: usize,
    in_repository: bool,
    visited: &Mutex<HashSet<PathBuf>>,
) -> Vec<PathBuf> {
    // `dir` is canonical, so a symlink loop or a second route to the same
    // folder is seen once.
    if !visited.lock_recover().insert(dir.to_path_buf()) {
        return vec![];
    }
    // A repository can hold independent ones in its folders, so the walk goes on below it.
    let mut found = vec![];
    let is_repository = dir.join(".git").is_dir();
    if is_repository {
        found.push(dir.to_path_buf());
    }
    let in_repository = in_repository || is_repository;
    if depth >= MAX_DEPTH {
        return found;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return found;
    };
    let children: Vec<PathBuf> = entries
        .filter_map(|e| e.ok())
        .filter(|e| {
            let name = e.file_name();
            let name = name.to_string_lossy();
            if name.starts_with('.') || SKIPPED.contains(&name.as_ref()) {
                return false;
            }
            e.file_type()
                .map(|ft| ft.is_dir() || (ft.is_symlink() && !in_repository))
                .unwrap_or(false)
        })
        .filter_map(|e| e.path().canonicalize().ok())
        .filter(|p| p.is_dir())
        .collect();
    found.par_extend(
        children
            .par_iter()
            .flat_map_iter(|child| walk(child, depth + 1, in_repository, visited)),
    );
    found
}
