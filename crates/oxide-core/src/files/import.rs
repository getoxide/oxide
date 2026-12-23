//! Copies files and folders dropped on the Files view into a Terminal's folder, on this machine
//! or over SFTP.
//!
//! The copy is made in a staging folder beside its final place and moved there once complete, so
//! a copy that fails leaves nothing behind (only a killed Oxide or a lost connection can leave the
//! staging folder). Nothing is ever replaced: a taken name gets a number.
//!
//! Nothing outside the dropped entry is read: a link inside a dropped folder is made again as a
//! link, like Finder does. Where that is not possible (SFTP servers disagree on the order of a
//! link's arguments, and Windows may refuse links) the file it points at is copied when it is part
//! of the dropped folder; any other link, and a socket or a device, is skipped and counted.

use std::ffi::OsStr;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use super::resolve;
use crate::{Core, Error, Result};

pub(crate) const STAGING_PREFIX: &str = ".oxide-import-";

/// Whether the Files view and file search leave an entry out: Git's own folder, and an import
/// that is still being copied.
pub(crate) fn is_hidden(name: &OsStr) -> bool {
    name == ".git"
        || name
            .to_str()
            .is_some_and(|name| name.starts_with(STAGING_PREFIX))
}

/// A dropped file or folder that was copied.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportedEntry {
    /// The copy, relative to the Terminal's folder.
    pub path: String,
    /// How many links, sockets and devices inside it could not be copied.
    pub skipped: usize,
}

impl Core {
    /// Copies `sources`, the files and folders of one drop on the Files view, into `dir` of the
    /// Terminal's folder (`""` is the folder itself). Returns one result per source, in order: one
    /// that fails does not stop the others. Reads outside a checkout: a source is wherever the
    /// user dragged it from. `dir` is resolved inside the folder and may not leave it;
    /// `expected_folder` is the folder the caller showed, like `create_terminal_file`. It is
    /// checked once, so a `cd` during a long copy does not split the drop.
    pub fn import_terminal_entries(
        &self,
        terminal_id: u32,
        expected_folder: &str,
        dir: &str,
        sources: &[PathBuf],
    ) -> Result<Vec<Result<ImportedEntry>>> {
        let session = self.terminal(terminal_id)?;
        let folder = self.terminal_folder(terminal_id, expected_folder)?;
        let Some(ssh) = &session.summary.ssh else {
            let root = Path::new(&folder);
            return Ok(sources
                .iter()
                .map(|source| import_entry(root, dir, source))
                .collect());
        };
        self.with_ssh_sftp(&ssh.connection_key, |sftp| async move {
            let mut results = Vec::with_capacity(sources.len());
            for source in sources {
                results.push(match ImportPlan::new(source, None) {
                    Ok(plan) => {
                        crate::sftp_files::import_sftp_entry(&sftp, &folder, dir, &plan).await
                    }
                    Err(err) => Err(err),
                });
            }
            Ok(results)
        })
    }
}

/// Everything a dropped entry holds.
pub(crate) struct ImportPlan {
    pub(crate) name: String,
    /// The entry itself first, and a folder before what it holds.
    pub(crate) items: Vec<ImportItem>,
    /// Sockets and devices, which have no content to copy.
    pub(crate) skipped: usize,
}

pub(crate) struct ImportItem {
    pub(crate) source: PathBuf,
    /// Its place inside the imported entry; empty for the entry itself.
    pub(crate) relative: PathBuf,
    pub(crate) kind: ItemKind,
}

pub(crate) enum ItemKind {
    Folder,
    File,
    Link {
        /// What the link says, unresolved.
        target: PathBuf,
        to_dir: bool,
        /// The file it leads to, when that is inside the dropped folder.
        file_inside: Option<PathBuf>,
    },
}

fn io_error(path: &Path) -> impl FnOnce(io::Error) -> Error {
    let path = path.to_path_buf();
    move |source| Error::Io { path, source }
}

fn entry_name(source: &Path) -> Result<String> {
    source
        .file_name()
        .and_then(|name| name.to_str())
        .map(str::to_owned)
        .ok_or_else(|| Error::InvalidPath(source.display().to_string()))
}

/// Joins a `/`-separated folder and a name; `""` is the root.
pub(crate) fn join_relative(dir: &str, name: &str) -> String {
    if dir.is_empty() {
        name.to_owned()
    } else {
        format!("{dir}/{name}")
    }
}

/// The names to try for an entry, the first one free being its own: `logo.png`, `logo 2.png`,
/// `logo 3.png`… A folder's name has no extension, so its number goes at the end.
pub(crate) fn candidate_names(name: &str, is_dir: bool) -> impl Iterator<Item = String> {
    let path = Path::new(name);
    let (stem, extension) = match (path.file_stem(), path.extension()) {
        (Some(stem), Some(extension)) if !is_dir => (
            stem.to_string_lossy().into_owned(),
            format!(".{}", extension.to_string_lossy()),
        ),
        _ => (name.to_owned(), String::new()),
    };
    std::iter::once(name.to_owned())
        .chain((2u32..).map(move |number| format!("{stem} {number}{extension}")))
}

impl ImportPlan {
    /// Lists what `source` holds. `target` is the local folder it will be copied into, which it may
    /// not contain. A `source` that is itself a link stands for what it points at.
    fn new(source: &Path, target: Option<&Path>) -> Result<Self> {
        let metadata = fs::metadata(source).map_err(io_error(source))?;
        if !metadata.is_dir() && !metadata.is_file() {
            return Err(Error::Editor(format!(
                "“{}” is not a file or a folder, so it cannot be copied.",
                source.display()
            )));
        }
        let mut plan = Self {
            name: entry_name(source)?,
            items: vec![ImportItem {
                source: source.to_path_buf(),
                relative: PathBuf::new(),
                kind: if metadata.is_dir() {
                    ItemKind::Folder
                } else {
                    ItemKind::File
                },
            }],
            skipped: 0,
        };
        if metadata.is_dir() {
            let top = source.canonicalize().map_err(io_error(source))?;
            if target.is_some_and(|target| target.starts_with(&top)) {
                return Err(Error::Editor(format!(
                    "“{}” cannot be copied into itself.",
                    source.display()
                )));
            }
            plan.add_contents(source, &top)?;
        }
        Ok(plan)
    }

    pub(crate) fn is_dir(&self) -> bool {
        matches!(
            self.items.first(),
            Some(ImportItem {
                kind: ItemKind::Folder,
                ..
            })
        )
    }

    /// Adds what the dropped folder holds; `top` is its canonical path.
    fn add_contents(&mut self, source: &Path, top: &Path) -> Result<()> {
        let mut folders = vec![(source.to_path_buf(), PathBuf::new())];
        while let Some((folder, relative)) = folders.pop() {
            for entry in fs::read_dir(&folder).map_err(io_error(&folder))? {
                let entry = entry.map_err(io_error(&folder))?;
                let source = entry.path();
                let relative = relative.join(entry.file_name());
                let file_type = entry.file_type().map_err(io_error(&source))?;
                let kind = if file_type.is_symlink() {
                    let real = source.canonicalize().ok();
                    ItemKind::Link {
                        target: fs::read_link(&source).map_err(io_error(&source))?,
                        to_dir: real.as_ref().is_some_and(|real| real.is_dir()),
                        file_inside: real.filter(|real| real.starts_with(top) && real.is_file()),
                    }
                } else if file_type.is_dir() {
                    folders.push((source.clone(), relative.clone()));
                    ItemKind::Folder
                } else if file_type.is_file() {
                    ItemKind::File
                } else {
                    self.skipped += 1;
                    continue;
                };
                self.items.push(ImportItem {
                    source,
                    relative,
                    kind,
                });
            }
        }
        Ok(())
    }
}

/// Copies `source` into `dir` inside `root`. An entry that is already in `dir` stays as it is.
fn import_entry(root: &Path, dir: &str, source: &Path) -> Result<ImportedEntry> {
    let target = resolve(root, dir)?;
    if !target.is_dir() {
        return Err(Error::InvalidPath(dir.to_owned()));
    }
    let already_there = source
        .parent()
        .and_then(|parent| parent.canonicalize().ok())
        .is_some_and(|parent| parent == target);
    if already_there && source.exists() {
        return Ok(ImportedEntry {
            path: join_relative(dir, &entry_name(source)?),
            skipped: 0,
        });
    }
    let plan = ImportPlan::new(source, Some(&target))?;

    let staging = tempfile::Builder::new()
        .prefix(STAGING_PREFIX)
        .tempdir_in(&target)
        .map_err(io_error(&target))?;
    let staged = staging.path().join(&plan.name);
    let mut skipped = plan.skipped;
    for item in &plan.items {
        // Joining an empty path would add a trailing separator, which a file cannot have.
        let copy = if item.relative.as_os_str().is_empty() {
            staged.clone()
        } else {
            staged.join(&item.relative)
        };
        let copy_file =
            |source: &Path| oxide_platform::fs::copy_file(source, &copy).map_err(io_error(source));
        match &item.kind {
            ItemKind::Folder => fs::create_dir(&copy).map_err(io_error(&copy))?,
            ItemKind::File => copy_file(&item.source)?,
            ItemKind::Link {
                target,
                to_dir,
                file_inside,
            } => {
                if oxide_platform::fs::create_symlink(target, &copy, *to_dir).is_err() {
                    match file_inside {
                        Some(file) => copy_file(file)?,
                        None => skipped += 1,
                    }
                }
            }
        }
    }
    let name = place(&staged, &target, &plan.name, plan.is_dir())?;
    Ok(ImportedEntry {
        path: join_relative(dir, &name),
        skipped,
    })
}

/// Moves the finished copy to the first free name in `target` and returns that name.
fn place(staged: &Path, target: &Path, name: &str, is_dir: bool) -> Result<String> {
    for candidate in candidate_names(name, is_dir) {
        let destination = target.join(&candidate);
        if fs::symlink_metadata(&destination).is_ok() {
            continue;
        }
        let moved = if is_dir {
            // A folder never replaces a file or a folder that holds something.
            fs::rename(staged, &destination)
        } else {
            // Unlike a rename, refuses a file that appeared since the check.
            tempfile::TempPath::try_from_path(staged)
                .and_then(|staged| staged.persist_noclobber(&destination).map_err(Into::into))
        };
        return moved.map(|()| candidate).map_err(io_error(&destination));
    }
    Err(Error::InvalidPath(name.to_owned()))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "a failed unwrap is a test failure")]
    use super::*;
    use std::fs;

    /// A folder shown in the Files view and, beside it, the place the user drags from.
    fn places() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("root");
        let desktop = tmp.path().join("desktop");
        fs::create_dir_all(root.join("src/deep")).unwrap();
        fs::create_dir_all(&desktop).unwrap();
        (tmp, root, desktop)
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn a_file_is_copied_into_the_folder_it_is_dropped_on_and_into_the_root() {
        let (_tmp, root, desktop) = places();
        let logo = desktop.join("my logo.png");
        fs::write(&logo, b"\x89PNG\0").unwrap();

        assert_eq!(import_entry(&root, "", &logo).unwrap().path, "my logo.png");
        assert_eq!(
            import_entry(&root, "src/deep", &logo).unwrap().path,
            "src/deep/my logo.png"
        );

        assert_eq!(fs::read(root.join("my logo.png")).unwrap(), b"\x89PNG\0");
        assert_eq!(
            fs::read(root.join("src/deep/my logo.png")).unwrap(),
            b"\x89PNG\0"
        );
        assert!(logo.is_file(), "the original stays where it was");
        assert_eq!(names(&root), ["my logo.png", "src"], "nothing else is left");
    }

    #[test]
    fn a_folder_is_copied_with_everything_in_it() {
        let (_tmp, root, desktop) = places();
        fs::create_dir_all(desktop.join("assets/icons/empty")).unwrap();
        fs::write(desktop.join("assets/.hidden"), "h").unwrap();
        fs::write(desktop.join("assets/icons/app.svg"), "<svg/>").unwrap();

        assert_eq!(
            import_entry(&root, "src", &desktop.join("assets"))
                .unwrap()
                .path,
            "src/assets"
        );
        assert_eq!(names(&root.join("src/assets")), [".hidden", "icons"]);
        assert_eq!(names(&root.join("src/assets/icons")), ["app.svg", "empty"]);
        assert_eq!(
            fs::read_to_string(root.join("src/assets/icons/app.svg")).unwrap(),
            "<svg/>"
        );
    }

    #[test]
    fn a_name_already_taken_keeps_both_entries() {
        let (_tmp, root, desktop) = places();
        fs::write(root.join("notes.tar.gz"), "mine").unwrap();
        fs::write(root.join(".env"), "mine").unwrap();
        fs::create_dir_all(root.join("v1.2")).unwrap();
        fs::write(desktop.join("notes.tar.gz"), "dropped").unwrap();
        fs::write(desktop.join(".env"), "dropped").unwrap();
        fs::create_dir_all(desktop.join("v1.2")).unwrap();
        fs::write(desktop.join("v1.2/new.txt"), "dropped").unwrap();

        let drop = |name: &str| import_entry(&root, "", &desktop.join(name)).unwrap().path;
        assert_eq!(drop("notes.tar.gz"), "notes.tar 2.gz");
        assert_eq!(drop("notes.tar.gz"), "notes.tar 3.gz");
        assert_eq!(drop(".env"), ".env 2");
        assert_eq!(drop("v1.2"), "v1.2 2");

        assert_eq!(
            fs::read_to_string(root.join("notes.tar.gz")).unwrap(),
            "mine"
        );
        assert_eq!(fs::read_to_string(root.join(".env")).unwrap(), "mine");
        assert!(names(&root.join("v1.2")).is_empty());
        assert_eq!(names(&root.join("v1.2 2")), ["new.txt"]);
    }

    #[test]
    fn an_entry_dropped_on_the_folder_it_is_already_in_stays_as_it_is() {
        let (_tmp, root, _desktop) = places();
        fs::write(root.join("src/main.rs"), "fn main() {}").unwrap();

        assert_eq!(
            import_entry(&root, "src", &root.join("src/main.rs"))
                .unwrap()
                .path,
            "src/main.rs"
        );
        assert_eq!(names(&root.join("src")), ["deep", "main.rs"]);
    }

    #[test]
    fn a_folder_dropped_inside_itself_is_refused_and_leaves_nothing_behind() {
        let (_tmp, root, _desktop) = places();

        assert!(import_entry(&root, "src/deep", &root.join("src")).is_err());
        assert!(import_entry(&root, "src/deep", &root).is_err());
        assert!(names(&root.join("src/deep")).is_empty());
    }

    #[test]
    fn a_target_outside_the_folder_and_a_source_that_is_gone_are_refused() {
        let (_tmp, root, desktop) = places();
        let file = desktop.join("a.txt");
        fs::write(&file, "a").unwrap();
        fs::write(root.join("plain.txt"), "").unwrap();

        for dir in ["..", "../desktop", desktop.to_str().unwrap()] {
            assert!(
                matches!(import_entry(&root, dir, &file), Err(Error::InvalidPath(_))),
                "importing into {dir:?}"
            );
        }
        assert!(import_entry(&root, "plain.txt", &file).is_err());
        assert!(import_entry(&root, "missing", &file).is_err());
        assert!(import_entry(&root, "", &desktop.join("gone.txt")).is_err());
        assert_eq!(names(&root), ["plain.txt", "src"]);
        assert_eq!(names(&desktop), ["a.txt"]);
    }

    #[test]
    fn links_inside_a_folder_stay_links_and_nothing_outside_it_is_read() {
        let (_tmp, root, desktop) = places();
        let link = |target: &str, at: &str, to_dir: bool| {
            oxide_platform::fs::create_symlink(Path::new(target), &desktop.join(at), to_dir)
        };
        fs::write(desktop.join("secret"), "private key").unwrap();
        fs::create_dir_all(desktop.join("kit/a")).unwrap();
        fs::create_dir_all(desktop.join("kit/b")).unwrap();
        fs::write(desktop.join("kit/real.txt"), "real").unwrap();
        if let Err(err) = link("real.txt", "kit/link.txt", false) {
            // Windows without Developer Mode: there is no link to drop either.
            assert_eq!(std::env::consts::OS, "windows", "{err}");
            return;
        }
        // Two packages that link to each other, as in a JavaScript workspace.
        link("../b", "kit/a/b", true).unwrap();
        link("../a", "kit/b/a", true).unwrap();
        link("nowhere", "kit/dangling", false).unwrap();
        link(desktop.join("secret").to_str().unwrap(), "kit/key", false).unwrap();

        let imported = import_entry(&root, "", &desktop.join("kit")).unwrap();
        assert_eq!((imported.path.as_str(), imported.skipped), ("kit", 0));
        let kit = root.join("kit");
        for name in ["link.txt", "a/b", "b/a", "dangling", "key"] {
            assert_eq!(
                fs::read_link(kit.join(name)).unwrap(),
                fs::read_link(desktop.join("kit").join(name)).unwrap(),
                "{name}"
            );
        }
        assert_eq!(fs::read_to_string(kit.join("link.txt")).unwrap(), "real");

        // Where links cannot be made, only a file of the dropped folder may stand in for one.
        let plan = ImportPlan::new(&desktop.join("kit"), None).unwrap();
        let mut stand_ins: Vec<&Path> = plan
            .items
            .iter()
            .filter_map(|item| match &item.kind {
                ItemKind::Link {
                    file_inside: Some(_),
                    ..
                } => Some(item.relative.as_path()),
                _ => None,
            })
            .collect();
        stand_ins.sort();
        assert_eq!(stand_ins, [Path::new("link.txt")]);
    }

    #[test]
    fn an_import_that_is_still_being_copied_is_not_listed() {
        let (_tmp, root, _desktop) = places();
        fs::create_dir(root.join(format!("{STAGING_PREFIX}abc"))).unwrap();
        fs::write(root.join(format!("{STAGING_PREFIX}abc/half.txt")), "").unwrap();

        let listed = crate::files::list_dir(&root, "").unwrap();
        let listed: Vec<&str> = listed.iter().map(|entry| entry.name.as_str()).collect();
        assert_eq!(listed, ["src"]);
        assert!(crate::files::find_files(&root, "half").is_empty());
    }
}
