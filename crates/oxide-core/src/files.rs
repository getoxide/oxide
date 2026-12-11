use crate::{Error, Result};
use ignore::WalkBuilder;
use serde::Serialize;
use std::fs::File;
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::mpsc::{Receiver, channel};

use notify::{EventKind, RecommendedWatcher, RecursiveMode, Watcher as _};
use oxide_platform::diag::{self, SenderExt as _};

/// Largest slice of a file Core hands to the editor; the rest is cut off.
pub const MAX_FILE_BYTES: u64 = 1_048_576;
/// Largest complete binary file Core hands to a native media preview.
pub const MAX_MEDIA_BYTES: u64 = 16 * 1_048_576;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FileEntry {
    pub name: String,
    /// Path relative to the checkout root, `/`-separated.
    pub path: String,
    pub is_dir: bool,
}

/// One directory of a Terminal's folder, with the folder it was listed in: the shell may have
/// moved on by the time the listing arrives, and a caller drops a listing of a folder it left.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FolderListing {
    /// The Terminal's folder, as its shell reported it.
    pub folder: String,
    /// The children of the listed directory; each `path` is relative to `folder`.
    pub entries: Vec<FileEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FileContent {
    /// Empty for binary files.
    pub content: String,
    /// On-disk size in bytes.
    pub size: u64,
    pub truncated: bool,
    pub binary: bool,
}

/// A complete binary file and its on-disk size, loaded within [`MAX_MEDIA_BYTES`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BinaryFileContent {
    bytes: Vec<u8>,
    size: u64,
}

impl BinaryFileContent {
    pub(crate) fn new(bytes: Vec<u8>, size: u64) -> Self {
        Self { bytes, size }
    }

    /// The complete file bytes, bounded by [`MAX_MEDIA_BYTES`].
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// The on-disk size in bytes.
    pub const fn size(&self) -> u64 {
        self.size
    }

    /// Consumes the result and transfers the bounded byte buffer to its decoder.
    pub fn into_bytes(self) -> Vec<u8> {
        self.bytes
    }
}

/// The bounded result of a media read. Oversized files return metadata without their bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BinaryFileRead {
    Loaded(BinaryFileContent),
    TooLarge { size: u64, limit: u64 },
}

impl BinaryFileRead {
    /// Consumes the result and returns the bytes only when the file was within the media cap.
    pub fn loaded(self) -> Option<BinaryFileContent> {
        match self {
            Self::Loaded(content) => Some(content),
            Self::TooLarge { .. } => None,
        }
    }
}

/// Resolves `relative` inside `root`, refusing anything that leaves it
/// (`..`, absolute paths, symlinks pointing outside).
pub(crate) fn resolve(root: &Path, relative: &str) -> Result<PathBuf> {
    let escape = || Error::InvalidPath(relative.to_string());
    let rel = Path::new(relative);
    if rel
        .components()
        .any(|c| !matches!(c, Component::Normal(_) | Component::CurDir))
    {
        return Err(escape());
    }
    let io = |path: &Path| {
        let path = path.to_path_buf();
        move |source| Error::Io { path, source }
    };
    let root = root.canonicalize().map_err(io(root))?;
    let full = root.join(rel);
    let full = full.canonicalize().map_err(io(&full))?;
    if full.starts_with(&root) {
        Ok(full)
    } else {
        Err(escape())
    }
}

fn not_a_regular_file() -> Error {
    Error::Editor("Only regular files can be opened or saved here.".into())
}

/// Opens for reading without waiting for a writer, so a FIFO swapped in after the path was
/// resolved cannot block the thread. The caller checks the handle is a regular file.
fn open_without_blocking(path: &Path) -> std::io::Result<File> {
    oxide_platform::fs::open_nonblocking(path)
}

/// Saves a complete UTF-8 document atomically, refusing stale buffers and links outside the checkout.
pub fn write_file(root: &Path, relative: &str, expected: &str, content: &str) -> Result<()> {
    let path = resolve(root, relative)?;
    let io = |source| Error::Io {
        path: path.clone(),
        source,
    };
    let metadata = std::fs::metadata(&path).map_err(io)?;
    if !metadata.is_file() {
        return Err(not_a_regular_file());
    }
    if metadata.len() > MAX_FILE_BYTES || content.len() as u64 > MAX_FILE_BYTES {
        return Err(Error::Editor(
            "The editor supports complete text files up to 1 MiB.".into(),
        ));
    }
    let current = std::fs::read(&path).map_err(io)?;
    if current != expected.as_bytes() {
        return Err(Error::Editor(
            "This file changed on disk. Reload it or compare your changes before saving.".into(),
        ));
    }
    if metadata.permissions().readonly() {
        return Err(Error::Editor("This file is read-only on disk.".into()));
    }
    let parent = path
        .parent()
        .ok_or_else(|| Error::InvalidPath(relative.to_string()))?;
    let mut temporary = tempfile::NamedTempFile::new_in(parent).map_err(io)?;
    temporary
        .as_file()
        .set_permissions(metadata.permissions())
        .map_err(io)?;
    temporary.write_all(content.as_bytes()).map_err(io)?;
    temporary.as_file().sync_all().map_err(io)?;
    // Recheck after preparing the replacement so changes made by another program are not silently lost.
    if std::fs::read(&path).map_err(io)? != current {
        return Err(Error::Editor(
            "This file changed on disk while saving. Reload it before saving again.".into(),
        ));
    }
    temporary.persist(&path).map_err(|e| io(e.error))?;
    Ok(())
}

/// Resolves the path of a new file or directory inside `root`, refusing traversal or non-normal components.
fn resolve_new_target(root: &Path, relative: &str) -> Result<PathBuf> {
    let rel = Path::new(relative);
    let name = rel
        .file_name()
        .ok_or_else(|| Error::InvalidPath(relative.into()))?;
    if rel.components().any(|c| !matches!(c, Component::Normal(_))) {
        return Err(Error::InvalidPath(relative.into()));
    }
    let parent = rel.parent().unwrap_or_else(|| Path::new(""));
    let parent = resolve(root, &parent.to_string_lossy())?;
    Ok(parent.join(name))
}

/// Resolves an existing non-root entry inside `root`.
fn resolve_non_root(root: &Path, relative: &str) -> Result<PathBuf> {
    let path = resolve(root, relative)?;
    let canonical_root = root.canonicalize().map_err(|source| Error::Io {
        path: root.to_path_buf(),
        source,
    })?;
    if path == canonical_root {
        return Err(Error::InvalidPath(relative.into()));
    }
    Ok(path)
}

pub fn create_file(root: &Path, relative: &str) -> Result<()> {
    let path = resolve_new_target(root, relative)?;
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
        .map_err(|source| Error::Io { path, source })?;
    Ok(())
}

/// Creates a new directory inside `root`, failing if it already exists.
pub fn create_dir(root: &Path, relative: &str) -> Result<()> {
    let path = resolve_new_target(root, relative)?;
    std::fs::create_dir(&path).map_err(|source| Error::Io { path, source })
}

/// Renames or moves an entry inside `root`, refusing to overwrite an existing target.
pub fn rename_entry(root: &Path, from: &str, to: &str) -> Result<()> {
    let from_path = resolve_non_root(root, from)?;
    let to_path = resolve_new_target(root, to)?;
    if to_path.exists()
        && std::fs::canonicalize(&to_path).ok().as_deref() != Some(from_path.as_path())
    {
        return Err(Error::Io {
            path: to_path,
            source: std::io::Error::new(
                std::io::ErrorKind::AlreadyExists,
                "An entry with that name already exists.",
            ),
        });
    }
    std::fs::rename(&from_path, &to_path).map_err(|source| Error::Io {
        path: to_path,
        source,
    })
}

fn clear_readonly_recursive(path: &Path) {
    if let Ok(meta) = std::fs::symlink_metadata(path) {
        let mut perms = meta.permissions();
        if perms.readonly() {
            #[allow(clippy::permissions_set_readonly_false)]
            perms.set_readonly(false);
            diag::best_effort("clear readonly", std::fs::set_permissions(path, perms));
        }
        if meta.file_type().is_dir()
            && let Ok(entries) = std::fs::read_dir(path)
        {
            for entry in entries.flatten() {
                clear_readonly_recursive(&entry.path());
            }
        }
    }
}

/// Deletes a file, symlink, or directory tree inside `root`.
pub fn delete_entry(root: &Path, relative: &str) -> Result<()> {
    let path = resolve_non_root(root, relative)?;
    let meta = std::fs::symlink_metadata(&path).map_err(|source| Error::Io {
        path: path.clone(),
        source,
    })?;
    if meta.file_type().is_dir() {
        if let Err(err) = std::fs::remove_dir_all(&path) {
            if cfg!(windows) && err.kind() == std::io::ErrorKind::PermissionDenied {
                clear_readonly_recursive(&path);
                std::fs::remove_dir_all(&path).map_err(|source| Error::Io { path, source })
            } else {
                Err(Error::Io { path, source: err })
            }
        } else {
            Ok(())
        }
    } else if let Err(err) = std::fs::remove_file(&path) {
        if cfg!(windows) && err.kind() == std::io::ErrorKind::PermissionDenied {
            clear_readonly_recursive(&path);
            std::fs::remove_file(&path)
                .or_else(|_| std::fs::remove_dir(&path))
                .map_err(|source| Error::Io { path, source })
        } else if cfg!(windows) && meta.file_type().is_symlink() {
            std::fs::remove_dir(&path).map_err(|source| Error::Io { path, source })
        } else {
            Err(Error::Io { path, source: err })
        }
    } else {
        Ok(())
    }
}

pub fn find_files(root: &Path, query: &str) -> Vec<String> {
    let query = query.to_lowercase();
    WalkBuilder::new(root)
        .hidden(false)
        .require_git(false)
        .filter_entry(|e| e.file_name() != ".git")
        .build()
        .flatten()
        .filter(|entry| entry.file_type().is_some_and(|t| t.is_file()))
        .filter_map(|entry| {
            entry.path().strip_prefix(root).ok().map(|p| {
                let s = p.to_string_lossy();
                if cfg!(windows) && s.contains('\\') {
                    s.replace('\\', "/")
                } else {
                    s.into_owned()
                }
            })
        })
        .filter(|path| path.to_lowercase().contains(&query))
        .take(100)
        .collect()
}

/// Lists up to `limit` files under `root` in a single walk.
/// Returns `(paths, complete)` where `complete` is `false` if more than `limit` files exist.
pub fn list_files_bounded(root: &Path, limit: usize) -> (Vec<String>, bool) {
    let mut paths = Vec::new();
    let mut complete = true;
    let walker = WalkBuilder::new(root)
        .hidden(false)
        .require_git(false)
        .filter_entry(|e| e.file_name() != ".git")
        .build();
    for entry in walker.flatten() {
        if !entry.file_type().is_some_and(|t| t.is_file()) {
            continue;
        }
        let Ok(rel) = entry.path().strip_prefix(root) else {
            continue;
        };
        if paths.len() >= limit {
            complete = false;
            break;
        }
        let s = rel.to_string_lossy();
        let normalized = if cfg!(windows) && s.contains('\\') {
            s.replace('\\', "/")
        } else {
            s.into_owned()
        };
        paths.push(normalized);
    }
    (paths, complete)
}

/// The children of one directory of the checkout, skipping only `.git`; directories first, then
/// by name. Entries that `.gitignore` excludes are listed too.
pub fn list_dir(root: &Path, relative: &str) -> Result<Vec<FileEntry>> {
    let dir = resolve(root, relative)?;
    let prefix = relative.trim_matches('/');
    let mut entries = Vec::new();
    // Plain directory read, not a gitignore-aware walk: the Files view shows what Finder shows
    // (a lecture recording or a build folder the repository ignores is still a file on disk).
    let read = std::fs::read_dir(&dir).map_err(|source| Error::Io {
        path: dir.clone(),
        source,
    })?;
    for entry in read.flatten() {
        if entry.file_name() == ".git" {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        let path = if prefix.is_empty() {
            name.clone()
        } else {
            format!("{prefix}/{name}")
        };
        let is_dir = entry.file_type().is_ok_and(|t| t.is_dir());
        entries.push(FileEntry { name, path, is_dir });
    }
    entries.sort_by(|a, b| b.is_dir.cmp(&a.is_dir).then_with(|| a.name.cmp(&b.name)));
    Ok(entries)
}

/// A complete regular file capped at [`MAX_MEDIA_BYTES`], with no text decoding.
pub fn read_binary_file(root: &Path, relative: &str) -> Result<BinaryFileRead> {
    let path = resolve(root, relative)?;
    let io = |source| Error::Io {
        path: path.clone(),
        source,
    };
    let file = open_without_blocking(&path).map_err(io)?;
    let metadata = file.metadata().map_err(io)?;
    if !metadata.is_file() {
        return Err(not_a_regular_file());
    }
    let size = metadata.len();
    if size > MAX_MEDIA_BYTES {
        return Ok(BinaryFileRead::TooLarge {
            size,
            limit: MAX_MEDIA_BYTES,
        });
    }

    let mut bytes = Vec::with_capacity(size as usize);
    file.take(MAX_MEDIA_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(io)?;
    if bytes.len() as u64 > MAX_MEDIA_BYTES {
        return Ok(BinaryFileRead::TooLarge {
            size: size.max(bytes.len() as u64),
            limit: MAX_MEDIA_BYTES,
        });
    }
    Ok(BinaryFileRead::Loaded(BinaryFileContent::new(bytes, size)))
}

/// Up to [`MAX_FILE_BYTES`] of a file, as text. Binary files return no content.
pub fn read_file(root: &Path, relative: &str) -> Result<FileContent> {
    let path = resolve(root, relative)?;
    let io = |source| Error::Io {
        path: path.clone(),
        source,
    };
    let file = open_without_blocking(&path).map_err(io)?;
    let metadata = file.metadata().map_err(io)?;
    if !metadata.is_file() {
        return Err(not_a_regular_file());
    }
    let size = metadata.len();
    let mut bytes = Vec::with_capacity(size.min(MAX_FILE_BYTES) as usize);
    file.take(MAX_FILE_BYTES)
        .read_to_end(&mut bytes)
        .map_err(io)?;
    if bytes[..bytes.len().min(8192)].contains(&0)
        || (size <= MAX_FILE_BYTES && std::str::from_utf8(&bytes).is_err())
    {
        return Ok(FileContent {
            content: String::new(),
            size,
            truncated: false,
            binary: true,
        });
    }
    Ok(FileContent {
        content: String::from_utf8_lossy(&bytes).into_owned(),
        size,
        truncated: size > MAX_FILE_BYTES,
        binary: false,
    })
}

/// Watches some folders, each without its subfolders, so a listing of them can follow the disk.
/// Dropping it stops the watching.
pub struct FolderWatcher {
    _watcher: RecommendedWatcher,
    changes: Receiver<()>,
}

impl FolderWatcher {
    /// Whether a watched folder gained, lost, renamed or changed an entry since the last call.
    pub fn take_changed(&self) -> bool {
        let mut changed = false;
        while self.changes.try_recv().is_ok() {
            changed = true;
        }
        changed
    }
}

/// Watches `root` and the folders `relative_dirs` inside it (`""` is `root` itself); a
/// folder that leaves `root` or is gone is skipped. `None` when the system refuses to watch.
pub fn watch_folders(root: &Path, relative_dirs: &[String]) -> Option<FolderWatcher> {
    let (sender, changes) = channel();
    let mut watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
        if let Ok(event) = event
            && !matches!(event.kind, EventKind::Access(_))
        {
            // The watcher's owner is gone when this fails; it is about to be dropped too.
            sender.tell(());
        }
    })
    .ok()?;
    for dir in relative_dirs {
        if let Ok(path) = resolve(root, dir)
            && path.is_dir()
        {
            // A folder the system will not watch just stops following the disk.
            diag::best_effort(
                "watch a Files folder",
                watcher.watch(&path, RecursiveMode::NonRecursive),
            );
        }
    }
    Some(FolderWatcher {
        _watcher: watcher,
        changes,
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "a failed unwrap is a test failure")]
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn a_watcher_reports_changes_in_its_folders_and_skips_folders_outside_the_root() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().canonicalize().unwrap();
        let root = base.join("root");
        std::fs::create_dir_all(root.join("open/deep")).unwrap();
        let watcher = watch_folders(&root, &["open".to_string(), "..".to_string()]).unwrap();
        std::thread::sleep(Duration::from_millis(300));
        watcher.take_changed();

        std::fs::write(base.join("outside.txt"), "x").unwrap();
        std::fs::write(root.join("open/deep/nested.txt"), "x").unwrap();
        std::thread::sleep(Duration::from_millis(1000));
        assert!(
            !watcher.take_changed(),
            "only the listed folders are watched"
        );

        std::fs::write(root.join("open/new.txt"), "x").unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        while !watcher.take_changed() {
            assert!(Instant::now() < deadline, "a new file is never reported");
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    #[test]
    fn creates_renames_and_deletes_entries_within_root_only() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();

        create_dir(root, "src").unwrap();
        create_file(root, "src/one.txt").unwrap();
        assert!(root.join("src/one.txt").is_file());

        rename_entry(root, "src/one.txt", "src/two.txt").unwrap();
        assert!(!root.join("src/one.txt").exists());
        assert!(root.join("src/two.txt").is_file());

        assert!(rename_entry(root, "src/two.txt", "../escape.txt").is_err());
        create_file(root, "src/existing.txt").unwrap();
        assert!(rename_entry(root, "src/two.txt", "src/existing.txt").is_err());
        assert!(delete_entry(root, "").is_err());
        assert!(delete_entry(root, "..").is_err());

        delete_entry(root, "src").unwrap();
        assert!(!root.join("src").exists());
    }
}
