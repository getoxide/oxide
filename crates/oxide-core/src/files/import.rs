//! Copies files and folders dropped on the Files view into a Terminal's folder, on this machine
//! or over SFTP.
//!
//! The copy is made in a staging folder beside its final place and moved there once complete, so
//! a copy that fails leaves nothing behind. Nothing is ever replaced: a taken name gets a number.
//! Links are copied as what they point at, so the result is the same on every OS and SSH host.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use super::resolve;
use crate::{Core, Error, Result};

const STAGING_PREFIX: &str = ".oxide-import-";

impl Core {
    /// Copies `source`, a file or folder the user dropped on the Files view, into `dir` of the
    /// Terminal's folder (`""` is the folder itself) and returns the path of the copy inside that
    /// folder. Reads outside a checkout: `source` is wherever the user dragged it from. `dir` is
    /// resolved inside the folder and may not leave it; `expected_folder` is the folder the
    /// caller showed, like `create_terminal_file`.
    pub fn import_terminal_entry(
        &self,
        terminal_id: u32,
        expected_folder: &str,
        dir: &str,
        source: &Path,
    ) -> Result<String> {
        let session = self.terminal(terminal_id)?;
        let folder = self.terminal_folder(terminal_id, expected_folder)?;
        if let Some(ssh) = &session.summary.ssh {
            let name = entry_name(source)?;
            let items = plan_import(source, None)?;
            let dir = dir.to_owned();
            return self.with_ssh_sftp(&ssh.connection_key, |sftp| async move {
                crate::sftp_files::import_sftp_entry(&sftp, &folder, &dir, &name, &items).await
            });
        }
        import_entry(Path::new(&folder), dir, source)
    }
}

/// One file or folder of an import. A folder comes before what it holds.
pub(crate) struct ImportItem {
    pub(crate) source: PathBuf,
    /// Its place inside the imported entry; empty for the entry itself.
    pub(crate) relative: PathBuf,
    pub(crate) is_dir: bool,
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

/// Everything `source` holds, itself first. `target` is the local folder it will be copied into,
/// which it may not contain.
fn plan_import(source: &Path, target: Option<&Path>) -> Result<Vec<ImportItem>> {
    let mut items = Vec::new();
    plan_entry(source, Path::new(""), target, &mut Vec::new(), &mut items)?;
    Ok(items)
}

fn plan_entry(
    source: &Path,
    relative: &Path,
    target: Option<&Path>,
    parents: &mut Vec<PathBuf>,
    items: &mut Vec<ImportItem>,
) -> Result<()> {
    let metadata = fs::metadata(source).map_err(io_error(source))?;
    if !metadata.is_dir() && !metadata.is_file() {
        return Err(Error::Editor(format!(
            "“{}” is not a file or a folder, so it cannot be copied.",
            source.display()
        )));
    }
    items.push(ImportItem {
        source: source.to_path_buf(),
        relative: relative.to_path_buf(),
        is_dir: metadata.is_dir(),
    });
    if metadata.is_file() {
        return Ok(());
    }

    let real = source.canonicalize().map_err(io_error(source))?;
    if target.is_some_and(|target| target.starts_with(&real)) || parents.contains(&real) {
        return Err(Error::Editor(format!(
            "“{}” cannot be copied into itself.",
            source.display()
        )));
    }
    parents.push(real);
    for entry in fs::read_dir(source).map_err(io_error(source))? {
        let entry = entry.map_err(io_error(source))?;
        let path = entry.path();
        // A link to nothing has no content to copy, and must not stop the rest of the folder.
        if entry.file_type().map_err(io_error(&path))?.is_symlink() && !path.exists() {
            continue;
        }
        plan_entry(
            &path,
            &relative.join(entry.file_name()),
            target,
            parents,
            items,
        )?;
    }
    parents.pop();
    Ok(())
}

/// Copies `source` into `dir` inside `root` and returns the copy's path relative to `root`. An
/// entry that is already in `dir` stays as it is.
fn import_entry(root: &Path, dir: &str, source: &Path) -> Result<String> {
    let target = resolve(root, dir)?;
    if !target.is_dir() {
        return Err(Error::InvalidPath(dir.to_owned()));
    }
    let name = entry_name(source)?;
    let already_there = source
        .parent()
        .and_then(|parent| parent.canonicalize().ok())
        .is_some_and(|parent| parent == target);
    if already_there && source.exists() {
        return Ok(join_relative(dir, &name));
    }
    let items = plan_import(source, Some(&target))?;
    let is_dir = items.first().is_some_and(|entry| entry.is_dir);

    let staging = tempfile::Builder::new()
        .prefix(STAGING_PREFIX)
        .tempdir_in(&target)
        .map_err(io_error(&target))?;
    let staged = staging.path().join(&name);
    for item in &items {
        // Joining an empty path would add a trailing separator, which a file cannot have.
        let copy = if item.relative.as_os_str().is_empty() {
            staged.clone()
        } else {
            staged.join(&item.relative)
        };
        if item.is_dir {
            fs::create_dir(&copy).map_err(io_error(&copy))?;
        } else {
            // Keeps permissions and, on macOS, the quarantine of a downloaded file.
            fs::copy(&item.source, &copy).map_err(io_error(&item.source))?;
        }
    }
    let name = place(&staged, &target, &name, is_dir)?;
    Ok(join_relative(dir, &name))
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

        assert_eq!(import_entry(&root, "", &logo).unwrap(), "my logo.png");
        assert_eq!(
            import_entry(&root, "src/deep", &logo).unwrap(),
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
            import_entry(&root, "src", &desktop.join("assets")).unwrap(),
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

        let drop = |name: &str| import_entry(&root, "", &desktop.join(name)).unwrap();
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
            import_entry(&root, "src", &root.join("src/main.rs")).unwrap(),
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
}
