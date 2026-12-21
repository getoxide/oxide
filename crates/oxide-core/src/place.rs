//! Where a Terminal is: the folder its shell is in, the innermost known Project containing that
//! folder, and, outside every Project, the Git repository around it (ADR-0023).

use crossbeam_channel::{Receiver, Sender, unbounded};
use oxide_platform::sync::LockExt as _;
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TerminalPlace {
    /// The folder the shell reported, as it reported it.
    pub folder: String,
    /// The innermost known, non-hidden Project whose folder contains `folder`.
    pub project_id: Option<u32>,
    /// Outside every Project: the root of the Git repository `folder` is in, if any.
    pub repository: Option<String>,
}

/// A Project that groups Terminals: its id and its canonical folder.
#[derive(Debug, Clone)]
pub struct KnownProject {
    pub id: u32,
    pub root: PathBuf,
}

/// The Projects that group Terminals, shared by Core and every Terminal's output thread.
pub type KnownProjects = Arc<Mutex<Arc<Vec<KnownProject>>>>;

/// The place of `folder` among `projects`. Folders compare component by component on canonical
/// paths, so a symbolic link (`/tmp` and `/private/tmp`), letter case and `\\?\\` prefixes on
/// Windows compare the way the file system resolves them.
pub fn locate(folder: &str, projects: &[KnownProject]) -> TerminalPlace {
    let canonical = Path::new(folder).canonicalize().ok();
    let project_id = canonical.as_deref().and_then(|folder| {
        projects
            .iter()
            .filter(|project| folder.starts_with(&project.root))
            .max_by_key(|project| project.root.components().count())
            .map(|project| project.id)
    });
    let repository = match (&canonical, project_id) {
        (Some(folder), None) => repository_root(folder),
        _ => None,
    };
    TerminalPlace {
        folder: folder.to_string(),
        project_id,
        repository: repository.map(|root| dunce::simplified(&root).to_string_lossy().into_owned()),
    }
}

/// The nearest folder at or above `folder` holding a `.git` (a folder, or a `.git` file: a
/// linked checkout or a submodule).
fn repository_root(folder: &Path) -> Option<PathBuf> {
    folder
        .ancestors()
        .find(|dir| dir.join(".git").exists())
        .map(Path::to_path_buf)
}

/// One Terminal's place, worked out again when its shell moves or the known Projects change, and
/// sent to every subscriber each time it changes.
pub struct PlaceTracker {
    projects: KnownProjects,
    remote: bool,
    /// Held while a place is worked out, so a move and a refresh that race cannot leave the place
    /// of a folder the shell already left. `current` is only held to read or replace it, so
    /// readers (each keystroke checks the Terminal's Project) never wait on the file system.
    updating: Mutex<()>,
    current: Mutex<TerminalPlace>,
    subscribers: Mutex<Vec<Sender<TerminalPlace>>>,
}

impl PlaceTracker {
    pub fn new(folder: &str, projects: KnownProjects) -> Self {
        let place = locate(folder, &projects.lock_recover());
        Self {
            projects,
            remote: false,
            updating: Mutex::new(()),
            current: Mutex::new(place),
            subscribers: Mutex::new(Vec::new()),
        }
    }

    pub fn new_remote(folder: &str, projects: KnownProjects) -> Self {
        let place = TerminalPlace {
            folder: folder.to_string(),
            project_id: None,
            repository: None,
        };
        Self {
            projects,
            remote: true,
            updating: Mutex::new(()),
            current: Mutex::new(place),
            subscribers: Mutex::new(Vec::new()),
        }
    }

    pub fn current(&self) -> TerminalPlace {
        self.current.lock_recover().clone()
    }

    /// A stream of places: the current one at once, then each change.
    pub fn subscribe(&self) -> Receiver<TerminalPlace> {
        let (tx, rx) = unbounded();
        let current = self.current.lock_recover();
        if tx.send(current.clone()).is_ok() {
            self.subscribers.lock_recover().push(tx);
        }
        rx
    }

    /// The shell reported a new folder.
    pub fn moved_to(&self, folder: &str) {
        self.update(Some(folder));
    }

    /// The known Projects changed.
    pub fn refresh(&self) {
        self.update(None);
    }

    /// Works the place out for `folder`, or the current folder. Worked out again even when the
    /// shell stays in the same folder: a `git init` there puts it in a repository.
    fn update(&self, folder: Option<&str>) {
        let _updating = self.updating.lock_recover();
        let before = self.current();
        let place = if self.remote {
            TerminalPlace {
                folder: folder.unwrap_or(&before.folder).to_string(),
                project_id: None,
                repository: None,
            }
        } else {
            let projects = Arc::clone(&self.projects.lock_recover());
            locate(folder.unwrap_or(&before.folder), &projects)
        };
        if before == place {
            return;
        }
        let mut current = self.current.lock_recover();
        *current = place.clone();
        // A subscriber that went away is dropped; the others get the change.
        self.subscribers
            .lock_recover()
            .retain(|sender| sender.send(place.clone()).is_ok());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_innermost_project_containing_the_folder_wins_and_a_sibling_prefix_does_not_count() {
        let tmp = tempfile::tempdir().unwrap();
        let outer = tmp.path().join("outer");
        let inner = outer.join("inner");
        let sibling = tmp.path().join("outer-other");
        for dir in [&inner, &sibling] {
            std::fs::create_dir_all(dir).unwrap();
        }
        let projects = vec![
            KnownProject {
                id: 1,
                root: outer.canonicalize().unwrap(),
            },
            KnownProject {
                id: 2,
                root: inner.canonicalize().unwrap(),
            },
        ];
        let place = |dir: &Path| locate(&dir.to_string_lossy(), &projects).project_id;

        assert_eq!(place(&outer), Some(1));
        assert_eq!(place(&inner), Some(2));
        assert_eq!(
            place(&sibling),
            None,
            "\"outer-other\" is not inside \"outer\""
        );
    }
}
