//! Remote SFTP file operations with ADR-0016 path-confinement and size-cap enforcement.

use std::collections::VecDeque;
use std::future::Future;
use std::pin::Pin;

use russh_sftp::client::SftpSession;
use russh_sftp::protocol::{FileAttributes, OpenFlags};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

use crate::files::import::{
    ImportPlan, ImportedEntry, ItemKind, STAGING_PREFIX, candidate_names, is_hidden, join_relative,
};
use crate::{
    BinaryFileContent, BinaryFileRead, Error, FileContent, FileEntry, MAX_FILE_BYTES,
    MAX_MEDIA_BYTES, Result,
};

fn sftp_err(context: &str, err: impl std::fmt::Display) -> Error {
    Error::SshHost(format!("{context}: {err}"))
}

fn trim_trailing_slash(path: &str) -> String {
    if path == "/" {
        "/".to_owned()
    } else {
        path.trim_end_matches('/').to_owned()
    }
}

fn join_posix(base: &str, rel: &str) -> String {
    let rel = rel.trim_start_matches('/');
    if rel.is_empty() {
        base.to_owned()
    } else if base == "/" {
        format!("/{rel}")
    } else {
        format!("{base}/{rel}")
    }
}

fn is_confined(canonical_root: &str, canonical_target: &str) -> bool {
    if canonical_root == "/" {
        canonical_target.starts_with('/')
    } else {
        canonical_target == canonical_root
            || canonical_target
                .strip_prefix(canonical_root)
                .is_some_and(|rest| rest.starts_with('/'))
    }
}

fn validate_relative_components(relative: &str) -> Result<Vec<&str>> {
    if relative.starts_with('/') || relative.contains('\0') {
        return Err(Error::InvalidPath(relative.to_owned()));
    }
    let mut parts = Vec::new();
    for seg in relative.split('/') {
        match seg {
            "" | "." => {}
            ".." => return Err(Error::InvalidPath(relative.to_owned())),
            other => parts.push(other),
        }
    }
    Ok(parts)
}

pub(crate) async fn resolve_sftp_root(sftp: &SftpSession, live_cwd: &str) -> Result<String> {
    let raw = if live_cwd.is_empty() || live_cwd == "." {
        "."
    } else {
        live_cwd
    };
    let canonical = sftp
        .canonicalize(raw)
        .await
        .map_err(|e| sftp_err("resolve remote folder", e))?;
    Ok(trim_trailing_slash(&canonical))
}

/// Resolves `relative` inside `root` over SFTP, refusing `..`, absolute paths, and symlinks
/// escaping `root` (ADR-0016). Returns `(canonical_root, canonical_target, normalized_relative)`.
pub(crate) async fn resolve_sftp_path(
    sftp: &SftpSession,
    root: &str,
    relative: &str,
) -> Result<(String, String, String)> {
    let canonical_root = resolve_sftp_root(sftp, root).await?;
    let parts = validate_relative_components(relative)?;
    if parts.is_empty() {
        return Ok((canonical_root.clone(), canonical_root, String::new()));
    }
    let clean_rel = parts.join("/");
    let joined = join_posix(&canonical_root, &clean_rel);
    let canonical_target = sftp
        .canonicalize(&joined)
        .await
        .map_err(|e| sftp_err("resolve remote path", e))?;
    let canonical_target = trim_trailing_slash(&canonical_target);
    if !is_confined(&canonical_root, &canonical_target) {
        return Err(Error::InvalidPath(relative.to_owned()));
    }
    let rel_out = if canonical_target == canonical_root {
        String::new()
    } else if canonical_root == "/" {
        canonical_target.trim_start_matches('/').to_owned()
    } else {
        canonical_target
            .strip_prefix(&format!("{canonical_root}/"))
            .unwrap_or(&clean_rel)
            .to_owned()
    };
    Ok((canonical_root, canonical_target, rel_out))
}

pub(crate) async fn list_sftp_dir(
    sftp: &SftpSession,
    root: &str,
    relative: &str,
) -> Result<(String, Vec<FileEntry>)> {
    let (canonical_root, dir_path, prefix) = resolve_sftp_path(sftp, root, relative).await?;
    let read = sftp
        .read_dir(&dir_path)
        .await
        .map_err(|e| sftp_err("list remote directory", e))?;
    let mut entries = Vec::new();
    for entry in read {
        let name = entry.file_name();
        if name == "." || name == ".." || is_hidden(name.as_ref()) {
            continue;
        }
        let path = if prefix.is_empty() {
            name.clone()
        } else {
            format!("{prefix}/{name}")
        };
        let is_dir = entry.file_type().is_dir();
        entries.push(FileEntry { name, path, is_dir });
    }
    entries.sort_by(|a, b| b.is_dir.cmp(&a.is_dir).then_with(|| a.name.cmp(&b.name)));
    Ok((canonical_root, entries))
}

async fn resolve_sftp_new_target(
    sftp: &SftpSession,
    root: &str,
    relative: &str,
) -> Result<(String, String, String)> {
    let parts = validate_relative_components(relative)?;
    let Some((&name, parent_parts)) = parts.split_last() else {
        return Err(Error::InvalidPath(relative.to_owned()));
    };
    let parent_rel = parent_parts.join("/");
    let (canonical_root, canonical_parent, parent_norm) =
        resolve_sftp_path(sftp, root, &parent_rel).await?;
    let target_path = join_posix(&canonical_parent, name);
    let clean_rel = if parent_norm.is_empty() {
        name.to_owned()
    } else {
        format!("{parent_norm}/{name}")
    };
    Ok((canonical_root, target_path, clean_rel))
}

async fn resolve_sftp_non_root(
    sftp: &SftpSession,
    root: &str,
    relative: &str,
) -> Result<(String, String, String)> {
    let (canonical_root, target, rel) = resolve_sftp_path(sftp, root, relative).await?;
    if target == canonical_root {
        return Err(Error::InvalidPath(relative.to_owned()));
    }
    Ok((canonical_root, target, rel))
}

pub(crate) async fn create_sftp_file(sftp: &SftpSession, root: &str, relative: &str) -> Result<()> {
    let (_root, path, _rel) = resolve_sftp_new_target(sftp, root, relative).await?;
    let mut file = sftp
        .open_with_flags(
            &path,
            OpenFlags::CREATE | OpenFlags::TRUNCATE | OpenFlags::WRITE,
        )
        .await
        .map_err(|e| sftp_err("create remote file", e))?;
    file.shutdown()
        .await
        .map_err(|e| sftp_err("close new remote file", e))?;
    Ok(())
}

pub(crate) async fn create_sftp_dir(sftp: &SftpSession, root: &str, relative: &str) -> Result<()> {
    let (_root, path, _rel) = resolve_sftp_new_target(sftp, root, relative).await?;
    sftp.create_dir(&path)
        .await
        .map_err(|e| sftp_err("create remote directory", e))
}

pub(crate) async fn rename_sftp_entry(
    sftp: &SftpSession,
    root: &str,
    from: &str,
    to: &str,
) -> Result<()> {
    let (_root, from_path, _) = resolve_sftp_non_root(sftp, root, from).await?;
    let (_root, to_path, _) = resolve_sftp_new_target(sftp, root, to).await?;
    if from_path != to_path && sftp.symlink_metadata(&to_path).await.is_ok() {
        return Err(Error::SshHost(
            "An entry with that name already exists.".to_owned(),
        ));
    }
    sftp.rename(&from_path, &to_path)
        .await
        .map_err(|e| sftp_err("rename remote entry", e))
}

pub(crate) async fn delete_sftp_entry(
    sftp: &SftpSession,
    root: &str,
    relative: &str,
) -> Result<()> {
    let (_root, path, _) = resolve_sftp_non_root(sftp, root, relative).await?;
    delete_sftp_path_recursive(sftp, &path).await
}

fn delete_sftp_path_recursive<'a>(
    sftp: &'a SftpSession,
    path: &'a str,
) -> Pin<Box<dyn Future<Output = Result<()>> + 'a>> {
    Box::pin(async move {
        let meta = sftp
            .symlink_metadata(path)
            .await
            .map_err(|e| sftp_err("stat remote entry", e))?;
        if meta.is_dir() {
            let entries = sftp
                .read_dir(path)
                .await
                .map_err(|e| sftp_err("list remote directory", e))?;
            for entry in entries {
                let name = entry.file_name();
                if name == "." || name == ".." {
                    continue;
                }
                let child = join_posix(path, &name);
                delete_sftp_path_recursive(sftp, &child).await?;
            }
            sftp.remove_dir(path)
                .await
                .map_err(|e| sftp_err("remove remote directory", e))
        } else {
            sftp.remove_file(path)
                .await
                .map_err(|e| sftp_err("remove remote file", e))
        }
    })
}

/// Uploads a planned import (see `files::import`) into `dir` inside `root`, under the first free
/// name.
pub(crate) async fn import_sftp_entry(
    sftp: &SftpSession,
    root: &str,
    dir: &str,
    plan: &ImportPlan,
) -> Result<ImportedEntry> {
    let (_root, target, dir) = resolve_sftp_path(sftp, root, dir).await?;
    let unique = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let staging = join_posix(
        &target,
        &format!("{STAGING_PREFIX}{}-{unique}", std::process::id()),
    );
    sftp.create_dir(&staging)
        .await
        .map_err(|e| sftp_err("create remote directory", e))?;
    let imported = stage_and_place(sftp, &staging, &target, plan).await;
    crate::diag::best_effort(
        "remove remote import folder",
        delete_sftp_path_recursive(sftp, &staging).await,
    );
    imported.map(|(name, skipped)| ImportedEntry {
        path: join_relative(&dir, &name),
        skipped,
    })
}

/// Returns the name the copy got and how many entries were skipped.
async fn stage_and_place(
    sftp: &SftpSession,
    staging: &str,
    target: &str,
    plan: &ImportPlan,
) -> Result<(String, usize)> {
    let staged = join_posix(staging, &plan.name);
    let mut skipped = plan.skipped;
    for item in &plan.items {
        let mut path = staged.clone();
        for part in &item.relative {
            let part = part
                .to_str()
                .ok_or_else(|| Error::InvalidPath(item.source.display().to_string()))?;
            path = join_posix(&path, part);
        }
        match &item.kind {
            ItemKind::Folder => sftp
                .create_dir(&path)
                .await
                .map_err(|e| sftp_err("create remote directory", e))?,
            ItemKind::File => upload_file(sftp, &item.source, &path).await?,
            // Never made as a link: OpenSSH reads the two arguments in the opposite order from the
            // specification, so a server could create it at the path it points at.
            ItemKind::Link { file_inside, .. } => match file_inside {
                Some(file) => upload_file(sftp, file, &path).await?,
                None => skipped += 1,
            },
        }
    }
    for candidate in candidate_names(&plan.name, plan.is_dir()) {
        let destination = join_posix(target, &candidate);
        if sftp.symlink_metadata(&destination).await.is_ok() {
            continue;
        }
        sftp.rename(&staged, &destination)
            .await
            .map_err(|e| sftp_err("move the copy into place", e))?;
        return Ok((candidate, skipped));
    }
    Err(Error::InvalidPath(plan.name.clone()))
}

/// Streams a local file to a new remote one, which may be run when the local one may.
async fn upload_file(sftp: &SftpSession, source: &std::path::Path, path: &str) -> Result<()> {
    let io = |err| Error::Io {
        path: source.to_path_buf(),
        source: err,
    };
    let mut local = crate::files::open_without_blocking(source).map_err(io)?;
    let metadata = local.metadata().map_err(io)?;
    if !metadata.is_file() {
        return Err(Error::InvalidPath(source.display().to_string()));
    }
    let mut remote = sftp
        .open_with_flags(
            path,
            OpenFlags::CREATE | OpenFlags::EXCLUDE | OpenFlags::WRITE,
        )
        .await
        .map_err(|e| sftp_err("create remote file", e))?;
    let mut chunk = vec![0u8; 64 * 1024];
    loop {
        let read = std::io::Read::read(&mut local, &mut chunk).map_err(io)?;
        if read == 0 {
            break;
        }
        remote
            .write_all(&chunk[..read])
            .await
            .map_err(|e| sftp_err("write remote file", e))?;
    }
    remote
        .shutdown()
        .await
        .map_err(|e| sftp_err("close new remote file", e))?;
    if oxide_platform::fs::is_executable(&metadata) {
        allow_running(sftp, path).await?;
    }
    Ok(())
}

/// Adds the execute bit for everyone the server lets read the file.
async fn allow_running(sftp: &SftpSession, path: &str) -> Result<()> {
    let current = sftp
        .metadata(path)
        .await
        .map_err(|e| sftp_err("stat remote file", e))?;
    let Some(mode) = current.permissions.map(|mode| mode & 0o7777) else {
        return Ok(());
    };
    sftp.set_metadata(
        path,
        FileAttributes {
            permissions: Some(mode | ((mode & 0o444) >> 2)),
            ..FileAttributes::empty()
        },
    )
    .await
    .map_err(|e| sftp_err("make remote file executable", e))
}

async fn read_bounded(sftp: &SftpSession, path: &str, limit: u64) -> Result<Vec<u8>> {
    let mut file = sftp
        .open(path)
        .await
        .map_err(|e| sftp_err("open remote file", e))?;
    let mut out = Vec::new();
    let mut chunk = [0u8; 32 * 1024];
    while (out.len() as u64) < limit {
        let max_read = ((limit - out.len() as u64) as usize).min(chunk.len());
        let n = file
            .read(&mut chunk[..max_read])
            .await
            .map_err(|e| sftp_err("read remote file", e))?;
        if n == 0 {
            break;
        }
        out.extend_from_slice(&chunk[..n]);
    }
    Ok(out)
}

pub(crate) async fn read_sftp_file(
    sftp: &SftpSession,
    root: &str,
    relative: &str,
) -> Result<FileContent> {
    let (_root, path, _rel) = resolve_sftp_non_root(sftp, root, relative).await?;
    let meta = sftp
        .metadata(&path)
        .await
        .map_err(|e| sftp_err("stat remote file", e))?;
    if meta.is_dir() {
        return Err(Error::Editor(
            "Only regular files can be opened or saved here.".into(),
        ));
    }
    let stat_size = meta.size.unwrap_or(0);
    let mut bytes = read_bounded(sftp, &path, MAX_FILE_BYTES + 1).await?;
    let truncated = (bytes.len() as u64) > MAX_FILE_BYTES || stat_size > MAX_FILE_BYTES;
    if (bytes.len() as u64) > MAX_FILE_BYTES {
        bytes.truncate(MAX_FILE_BYTES as usize);
    }
    let size = stat_size.max(bytes.len() as u64);
    if bytes[..bytes.len().min(8192)].contains(&0)
        || (!truncated && std::str::from_utf8(&bytes).is_err())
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
        truncated,
        binary: false,
    })
}

pub(crate) async fn read_sftp_binary_file(
    sftp: &SftpSession,
    root: &str,
    relative: &str,
) -> Result<BinaryFileRead> {
    let (_root, path, _rel) = resolve_sftp_non_root(sftp, root, relative).await?;
    let meta = sftp
        .metadata(&path)
        .await
        .map_err(|e| sftp_err("stat remote binary file", e))?;
    if meta.is_dir() {
        return Err(Error::Editor(
            "Only regular files can be opened or saved here.".into(),
        ));
    }
    let stat_size = meta.size.unwrap_or(0);
    if stat_size > MAX_MEDIA_BYTES {
        return Ok(BinaryFileRead::TooLarge {
            size: stat_size,
            limit: MAX_MEDIA_BYTES,
        });
    }
    let bytes = read_bounded(sftp, &path, MAX_MEDIA_BYTES + 1).await?;
    if (bytes.len() as u64) > MAX_MEDIA_BYTES {
        return Ok(BinaryFileRead::TooLarge {
            size: stat_size.max(bytes.len() as u64),
            limit: MAX_MEDIA_BYTES,
        });
    }
    let size = stat_size.max(bytes.len() as u64);
    Ok(BinaryFileRead::Loaded(BinaryFileContent::new(bytes, size)))
}

pub(crate) async fn write_sftp_file(
    sftp: &SftpSession,
    root: &str,
    relative: &str,
    expected: &str,
    content: &str,
) -> Result<()> {
    let (_root, path, _rel) = resolve_sftp_non_root(sftp, root, relative).await?;
    let meta = sftp
        .metadata(&path)
        .await
        .map_err(|e| sftp_err("stat remote file before save", e))?;
    if meta.is_dir() {
        return Err(Error::Editor(
            "Only regular files can be opened or saved here.".into(),
        ));
    }
    let stat_size = meta.size.unwrap_or(0);
    if stat_size > MAX_FILE_BYTES || (content.len() as u64) > MAX_FILE_BYTES {
        return Err(Error::Editor(
            "The editor supports complete text files up to 1 MiB.".into(),
        ));
    }
    if let Some(perms) = meta.permissions
        && (perms & 0o222) == 0
    {
        return Err(Error::Editor("This file is read-only on disk.".into()));
    }
    let current = read_bounded(sftp, &path, MAX_FILE_BYTES + 1).await?;
    if current != expected.as_bytes() {
        return Err(Error::Editor(
            "This file changed on disk. Reload it or compare your changes before saving.".into(),
        ));
    }

    let (parent, filename) = path.rsplit_once('/').unwrap_or(("/", &path));
    let parent_dir = if parent.is_empty() { "/" } else { parent };
    let unique = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let tmp_path = join_posix(
        parent_dir,
        &format!(".oxide-save-{}-{unique}-{filename}", std::process::id()),
    );

    let write_res: Result<()> = async {
        let mut tmp_file = sftp
            .open_with_flags(
                &tmp_path,
                OpenFlags::CREATE | OpenFlags::TRUNCATE | OpenFlags::WRITE,
            )
            .await
            .map_err(|e| sftp_err("create remote temp file", e))?;
        tmp_file
            .write_all(content.as_bytes())
            .await
            .map_err(|e| sftp_err("write remote temp file", e))?;
        tmp_file
            .shutdown()
            .await
            .map_err(|e| sftp_err("flush remote temp file", e))?;
        if let Some(perms) = meta.permissions {
            let attrs = FileAttributes {
                permissions: Some(perms & 0o7777),
                ..Default::default()
            };
            sftp.set_metadata(&tmp_path, attrs)
                .await
                .map_err(|e| sftp_err("preserve remote file permissions", e))?;
        }
        // Recheck current file content right before rename.
        let recheck = read_bounded(sftp, &path, MAX_FILE_BYTES + 1).await?;
        if recheck != expected.as_bytes() {
            return Err(Error::Editor(
                "This file changed on disk while saving. Reload it before saving again.".into(),
            ));
        }
        if let Err(err) = sftp.rename(&tmp_path, &path).await {
            // SFTP v3 rename may fail when destination exists on some servers; remove and retry.
            sftp.remove_file(&path)
                .await
                .map_err(|_| sftp_err("replace remote file", &err))?;
            sftp.rename(&tmp_path, &path)
                .await
                .map_err(|e| sftp_err("replace remote file", e))?;
        }
        Ok(())
    }
    .await;

    if write_res.is_err() {
        crate::diag::best_effort("remove remote temp file", sftp.remove_file(&tmp_path).await);
    }
    write_res
}

pub(crate) async fn list_sftp_files_bounded(
    sftp: &SftpSession,
    root: &str,
    limit: usize,
) -> Result<(Vec<String>, bool)> {
    let canonical_root = resolve_sftp_root(sftp, root).await?;
    let mut paths = Vec::new();
    let mut complete = true;
    let mut queue = VecDeque::new();
    queue.push_back((canonical_root.clone(), String::new(), 0usize));
    let mut dirs_visited = 0usize;
    const MAX_DIRS: usize = 2_000;
    const MAX_DEPTH: usize = 16;

    while let Some((abs_dir, rel_dir, depth)) = queue.pop_front() {
        if dirs_visited >= MAX_DIRS {
            complete = false;
            break;
        }
        dirs_visited += 1;
        let Ok(entries) = sftp.read_dir(&abs_dir).await else {
            continue;
        };
        for entry in entries {
            let name = entry.file_name();
            if name == "." || name == ".." || is_hidden(name.as_ref()) {
                continue;
            }
            let rel = if rel_dir.is_empty() {
                name.clone()
            } else {
                format!("{rel_dir}/{name}")
            };
            if entry.file_type().is_dir() {
                if depth < MAX_DEPTH {
                    queue.push_back((join_posix(&abs_dir, &name), rel, depth + 1));
                } else {
                    complete = false;
                }
            } else {
                if paths.len() >= limit {
                    complete = false;
                    return Ok((paths, complete));
                }
                paths.push(rel);
            }
        }
    }
    Ok((paths, complete))
}

pub(crate) async fn find_sftp_files(
    sftp: &SftpSession,
    root: &str,
    query: &str,
) -> Result<Vec<String>> {
    let query_lower = query.to_lowercase();
    let (all, _) = list_sftp_files_bounded(sftp, root, 2_000).await?;
    Ok(all
        .into_iter()
        .filter(|p| p.to_lowercase().contains(&query_lower))
        .take(100)
        .collect())
}

/// Bounded, path-confined content search over SFTP (ADR-0016, ADR-0038).
pub(crate) async fn search_sftp_files(
    sftp: &SftpSession,
    root: &str,
    options: &crate::search::SearchOptions,
    cancel: &crate::search::SearchCancel,
) -> Result<crate::search::SearchResults> {
    let matcher = crate::search::compile_matcher(options)?;
    let include = crate::search::compile_glob_set(&options.include_globs)?;
    let exclude = crate::search::compile_glob_set(&options.exclude_globs)?;
    let (files, list_complete) = list_sftp_files_bounded(sftp, root, 2_000).await?;

    let mut results = crate::search::SearchResults::default();
    let max_results = options.max_results.max(1);
    let max_per_file = options.max_matches_per_file.max(1);
    let max_bytes = options.max_file_bytes;

    for rel in files {
        if cancel.is_cancelled() {
            results.cancelled = true;
            break;
        }
        if !options.include_ignored
            && rel
                .split('/')
                .any(|seg| seg.starts_with('.') && seg != "." && seg != "..")
        {
            continue;
        }
        if !crate::search::path_matches_filters(&rel, include.as_ref(), exclude.as_ref()) {
            continue;
        }
        let Ok((_, remote_path, _)) = resolve_sftp_path(sftp, root, &rel).await else {
            continue;
        };
        let Ok(bytes) = read_bounded(sftp, &remote_path, max_bytes.saturating_add(1)).await else {
            continue;
        };
        if bytes.len() as u64 > max_bytes {
            results.skipped_large += 1;
            continue;
        }
        if crate::search::is_binary_bytes(&bytes) {
            results.skipped_binary += 1;
            continue;
        }
        let Ok(text) = std::str::from_utf8(&bytes) else {
            results.skipped_binary += 1;
            continue;
        };
        results.searched_files += 1;
        let remaining = max_results.saturating_sub(results.total_matches);
        if remaining == 0 {
            results.truncated = true;
            break;
        }
        let (matches, hit_file_cap) =
            crate::search::search_text(text, &matcher, max_per_file.min(remaining));
        if matches.is_empty() {
            continue;
        }
        results.total_matches += matches.len();
        let hit_total = results.total_matches >= max_results;
        results.files.push(crate::search::FileSearchResults {
            path: rel,
            matches,
            truncated: hit_file_cap && !hit_total,
        });
        if hit_total {
            results.truncated = true;
            break;
        }
    }

    if !list_complete && !results.cancelled {
        results.truncated = true;
    }
    results.files.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(results)
}

/// Replaces matches across remote files over SFTP with pre-write validation and rollback.
pub(crate) async fn replace_sftp_files(
    sftp: &SftpSession,
    root: &str,
    paths: &[String],
    options: &crate::search::SearchOptions,
    replacement: &str,
    single_match: Option<(u32, u32)>,
) -> Result<crate::search::ReplaceResult> {
    let matcher = crate::search::compile_matcher(options)?;
    let max_bytes = options.max_file_bytes;
    let mut prepared: Vec<(String, String, String, usize)> = Vec::new();

    for rel in paths {
        let (_, remote_path, _) = resolve_sftp_path(sftp, root, rel).await?;
        let bytes = read_bounded(sftp, &remote_path, max_bytes.saturating_add(1)).await?;
        if bytes.len() as u64 > max_bytes {
            return Err(Error::Editor(format!(
                "File exceeds the replace size limit: {rel}"
            )));
        }
        if crate::search::is_binary_bytes(&bytes) {
            return Err(Error::Editor(format!("Cannot replace binary file: {rel}")));
        }
        let original = std::str::from_utf8(&bytes)
            .map_err(|_| Error::Editor(format!("File is not valid UTF-8: {rel}")))?
            .to_owned();
        let (updated, count) = crate::search::replace_in_text_with_matcher(
            &original,
            &matcher,
            options.is_regex,
            replacement,
            single_match,
        );
        if count == 0 {
            continue;
        }
        if updated.len() as u64 > max_bytes {
            return Err(Error::Editor(format!(
                "Replaced content exceeds size limit: {rel}"
            )));
        }
        prepared.push((rel.clone(), original, updated, count));
    }

    let mut written: Vec<usize> = Vec::new();
    for (idx, (rel, original, updated, _)) in prepared.iter().enumerate() {
        if let Err(err) = write_sftp_file(sftp, root, rel, original, updated).await {
            for prev_idx in written.into_iter().rev() {
                let (prev_rel, prev_orig, prev_updated, _) = &prepared[prev_idx];
                crate::diag::best_effort(
                    "rollback remote replaced file",
                    write_sftp_file(sftp, root, prev_rel, prev_updated, prev_orig).await,
                );
            }
            return Err(err);
        }
        written.push(idx);
    }

    let mut result = crate::search::ReplaceResult::default();
    for (rel, _, _, count) in prepared {
        result.total_replaced += count;
        result.files.push(crate::search::FileReplaceOutcome {
            path: rel,
            replaced_count: count,
        });
    }
    Ok(result)
}
