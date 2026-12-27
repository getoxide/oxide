//! Finds Git repositories under the scan roots, those inside another repository's
//! folders included. A parallel walk with a depth limit.

use oxide_platform::sync::LockExt as _;
use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::fs;
use std::hash::{Hash as _, Hasher as _};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use rayon::prelude::*;

/// How many folders below a scan root are looked into (the root is depth 0).
const MAX_DEPTH: usize = 5;

/// The folder that marks a repository.
const GIT: &str = ".git";

/// Dependency, build, OS, and media folders; nothing worth discovering lives in them (`target`,
/// `node_modules`, `AppData`, `Pictures`…). Sorted, because [`is_skipped`] binary-searches it.
const SKIPPED: &[&str] = &[
    "3D Objects",
    "AppData",
    "Application Data",
    "Applications",
    "Contacts",
    "Cookies",
    "Favorites",
    "Library",
    "Links",
    "Local Settings",
    "Movies",
    "Music",
    "My Documents",
    "NetHood",
    "Pictures",
    "Pods",
    "PrintHood",
    "Public",
    "Recent",
    "Saved Games",
    "Searches",
    "SendTo",
    "Start Menu",
    "Templates",
    "Videos",
    "__pycache__",
    "build",
    "dist",
    "node_modules",
    "out",
    "target",
    "vendor",
    "venv",
];

/// How many locks the folders already walked are spread over, so parallel branches of the walk
/// rarely wait on the same one.
const VISITED_SHARDS: usize = 16;

/// Default scan root: the user's home folder, without guessing fixed subfolder names.
pub fn default_roots(user_home: &Path) -> Vec<PathBuf> {
    vec![user_home.to_path_buf()]
}

/// Canonical (symlink-resolved) paths of every repository under `roots`, sorted.
/// A repository is a folder holding a `.git` directory. Roots that don't exist
/// are ignored.
pub fn find_repositories(roots: &[PathBuf]) -> Vec<PathBuf> {
    let visited: Visited = std::array::from_fn(|_| Mutex::new(HashMap::new()));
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

/// The depths at which the walk reached a folder. Keyed by canonical path, so a symlink loop ends:
/// each turn comes back deeper. A folder is walked again only when a route sees more below it
/// (less deep, or free to follow symlinks), so what is found does not depend on which came first.
#[derive(Default)]
struct Routes {
    /// The least depth of a route that follows symlinks.
    outside_repository: Option<usize>,
    /// The least depth of a route that came through a repository.
    in_repository: Option<usize>,
}

impl Routes {
    /// Records a route; false when an earlier one already saw everything it would.
    fn improve(&mut self, depth: usize, in_repository: bool) -> bool {
        let covers = |earlier: Option<usize>| earlier.is_some_and(|least| least <= depth);
        if covers(self.outside_repository) || (in_repository && covers(self.in_repository)) {
            return false;
        }
        if in_repository {
            self.in_repository = Some(depth);
        } else {
            self.outside_repository = Some(depth);
        }
        true
    }
}

/// The folders the walk has reached, one [`Routes`] each, spread over [`VISITED_SHARDS`] locks so
/// that parallel branches rarely wait on the same map.
type Visited = [Mutex<HashMap<PathBuf, Routes>>; VISITED_SHARDS];

/// Records the route that reached `dir` at `depth`; false when an earlier route already saw
/// everything this one would, so the walk never covers the same ground twice.
fn record_route(visited: &Visited, dir: &Path, depth: usize, in_repository: bool) -> bool {
    let mut hash = DefaultHasher::new();
    dir.hash(&mut hash);
    visited[(hash.finish() as usize) % VISITED_SHARDS]
        .lock_recover()
        .entry(dir.to_path_buf())
        .or_default()
        .improve(depth, in_repository)
}

/// Whether `name` is one of the folders the walk never enters.
fn is_skipped(name: &str) -> bool {
    SKIPPED.binary_search(&name).is_ok()
}

/// The repository `dir` is, when it holds a `.git` folder: the walk's answer for a folder it does
/// not read.
fn repository_at(dir: &Path) -> Vec<PathBuf> {
    if dir.join(GIT).is_dir() {
        vec![dir.to_path_buf()]
    } else {
        vec![]
    }
}

/// `in_repository`: `dir` is below a repository.
fn walk(dir: &Path, depth: usize, in_repository: bool, visited: &Visited) -> Vec<PathBuf> {
    if !record_route(visited, dir, depth, in_repository) {
        return vec![];
    }
    // Nothing below the depth limit is read, so the repository check is one stat, not a folder read.
    if depth >= MAX_DEPTH {
        return repository_at(dir);
    }
    // An unreadable folder has no children to walk, but its `.git` can still be seen.
    let Ok(entries) = fs::read_dir(dir) else {
        return repository_at(dir);
    };
    let mut is_repository = false;
    let mut children: Vec<PathBuf> = vec![];
    let mut links: Vec<PathBuf> = vec![];
    for entry in entries.filter_map(|e| e.ok()) {
        let name = entry.file_name();
        if name == GIT {
            // A `.git` folder marks a repository; a `.git` file (a linked worktree, a submodule)
            // points at one held elsewhere and is not.
            is_repository = entry.file_type().is_ok_and(|file_type| file_type.is_dir());
            continue;
        }
        let name = name.to_string_lossy();
        if name.starts_with('.') || is_skipped(&name) {
            continue;
        }
        // `dir` is canonical, so a folder that is not a symlink is already at its real path and
        // needs neither resolving nor checking.
        match entry.file_type() {
            Ok(file_type) if file_type.is_dir() => children.push(entry.path()),
            Ok(file_type) if file_type.is_symlink() => links.push(entry.path()),
            _ => {}
        }
    }
    let in_repository = in_repository || is_repository;
    // A symlink can point anywhere, so it is resolved and checked; inside a repository it is the
    // repository's content, which a clone brings from elsewhere, and is left alone.
    if !in_repository {
        for link in links {
            let Ok(child) = link.canonicalize() else {
                continue;
            };
            if child.is_dir() {
                children.push(child);
            }
        }
    }
    // A repository can hold independent ones in its folders, so the walk goes on below it.
    let mut found = vec![];
    if is_repository {
        found.push(dir.to_path_buf());
    }
    found.par_extend(
        children
            .par_iter()
            .flat_map_iter(|child| walk(child, depth + 1, in_repository, visited)),
    );
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The path [`find_repositories`] reports for `path`: canonical, without Windows' `\\?\`.
    fn real(path: &Path) -> PathBuf {
        dunce::simplified(&path.canonicalize().unwrap()).to_path_buf()
    }

    /// A folder shaped like a clone: a `.git` directory inside it.
    fn clone_at(path: &Path) {
        fs::create_dir_all(path).unwrap();
        fs::create_dir(path.join(GIT)).unwrap();
    }

    #[test]
    fn finds_a_repository_at_a_scan_root() {
        let tmp = tempfile::tempdir().unwrap();
        clone_at(tmp.path());
        assert_eq!(
            find_repositories(&[tmp.path().to_path_buf()]),
            vec![real(tmp.path())]
        );
    }

    #[test]
    fn a_git_file_is_not_a_repository() {
        let tmp = tempfile::tempdir().unwrap();
        // A linked worktree and a submodule hold a `.git` file pointing at a repository elsewhere.
        let worktree = tmp.path().join("worktree");
        fs::create_dir_all(&worktree).unwrap();
        fs::write(
            worktree.join(GIT),
            "gitdir: ../main/.git/worktrees/worktree\n",
        )
        .unwrap();
        let clone = tmp.path().join("clone");
        clone_at(&clone);
        assert_eq!(
            find_repositories(&[tmp.path().to_path_buf()]),
            vec![real(&clone)]
        );
    }

    #[test]
    fn the_skipped_names_are_sorted_and_unique() {
        assert!(
            SKIPPED.windows(2).all(|pair| pair[0] < pair[1]),
            "is_skipped binary-searches SKIPPED: {SKIPPED:?}"
        );
    }

    #[test]
    fn a_route_is_recorded_only_when_it_sees_more() {
        let mut routes = Routes::default();
        assert!(routes.improve(3, false));
        assert!(!routes.improve(4, false), "a deeper free route sees less");
        assert!(routes.improve(2, false));
        assert!(
            routes.improve(1, true),
            "a route through a repository is new"
        );
        assert!(
            !routes.improve(5, true),
            "the free route at depth 2 covers it"
        );
        assert!(routes.improve(0, true));
        assert!(!routes.improve(0, true), "the same route twice");
    }
}
