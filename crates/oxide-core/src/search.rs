//! Bounded, path-confined Project-wide content Search and atomic multi-file Replace (ADR-0016).

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use globset::{Glob, GlobSet, GlobSetBuilder};
use ignore::{WalkBuilder, WalkState};
use oxide_platform::sync::LockExt as _;
use regex::{NoExpand, Regex, RegexBuilder};
use serde::{Deserialize, Serialize};

use crate::files::{
    open_without_blocking, relative_forward_slash_path, resolve, resolve_folder_root,
};
use crate::{Core, Error, MAX_FILE_BYTES, Result};

/// Default total match cap across all files in one search.
pub const DEFAULT_MAX_SEARCH_RESULTS: usize = 5_000;
/// Default match cap within a single file.
pub const DEFAULT_MAX_MATCHES_PER_FILE: usize = 500;
/// Default per-file byte limit for content search and replace (matches [`MAX_FILE_BYTES`]).
pub const DEFAULT_MAX_SEARCH_FILE_BYTES: u64 = MAX_FILE_BYTES;
/// Maximum display characters kept in a single match line snippet.
pub const MAX_SEARCH_LINE_CHARS: usize = 400;
/// Number of leading bytes inspected for NUL to classify a file as binary.
const BINARY_SNIFF_BYTES: usize = 8 * 1024;

/// Cancellation token shared between a caller and a running search.
#[derive(Debug, Clone, Default)]
pub struct SearchCancel(Arc<AtomicBool>);

impl SearchCancel {
    pub fn new() -> Self {
        Self(Arc::new(AtomicBool::new(false)))
    }

    pub fn cancel(&self) {
        self.0.store(true, Ordering::Relaxed);
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }
}

/// Options controlling Project-wide content search and replace.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchOptions {
    pub query: String,
    pub case_sensitive: bool,
    pub whole_word: bool,
    pub is_regex: bool,
    pub include_globs: Vec<String>,
    pub exclude_globs: Vec<String>,
    /// When true, include `.gitignore`-d and hidden files (still skipping `.git/`).
    pub include_ignored: bool,
    pub max_results: usize,
    pub max_matches_per_file: usize,
    pub max_file_bytes: u64,
}

impl Default for SearchOptions {
    fn default() -> Self {
        Self {
            query: String::new(),
            case_sensitive: false,
            whole_word: false,
            is_regex: false,
            include_globs: Vec::new(),
            exclude_globs: Vec::new(),
            include_ignored: false,
            max_results: DEFAULT_MAX_SEARCH_RESULTS,
            max_matches_per_file: DEFAULT_MAX_MATCHES_PER_FILE,
            max_file_bytes: DEFAULT_MAX_SEARCH_FILE_BYTES,
        }
    }
}

impl SearchOptions {
    pub fn new(query: impl Into<String>) -> Self {
        Self {
            query: query.into(),
            ..Self::default()
        }
    }
}

/// One content match within a file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchMatch {
    /// 1-based line number in the file.
    pub line: u32,
    /// 0-based UTF-8 byte offset within the original line.
    pub col: u32,
    /// Byte length of the match in the original line.
    pub match_len: u32,
    /// Display snippet for the matching line (truncated for very long lines).
    pub line_text: String,
    /// Byte range `(start, end)` inside `line_text` identifying the match for highlighting.
    pub snippet_match_range: (usize, usize),
}

/// All matches found in a single file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FileSearchResults {
    /// Root-relative path using `/` separators.
    pub path: String,
    pub matches: Vec<SearchMatch>,
    /// True when this file hit `max_matches_per_file`.
    pub truncated: bool,
}

/// Bounded result of a Project-wide content search.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchResults {
    pub files: Vec<FileSearchResults>,
    pub total_matches: usize,
    pub searched_files: usize,
    pub skipped_binary: usize,
    pub skipped_large: usize,
    pub truncated: bool,
    pub cancelled: bool,
}

/// Per-file count returned by multi-file replace.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FileReplaceOutcome {
    pub path: String,
    pub replaced_count: usize,
}

/// Aggregate result of a multi-file replace operation.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplaceResult {
    pub files: Vec<FileReplaceOutcome>,
    pub total_replaced: usize,
}

/// Parses comma-separated glob strings into a trimmed list.
pub fn parse_glob_list(raw: &str) -> Vec<String> {
    raw.split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.replace('\\', "/"))
        .collect()
}

/// Compiles the search pattern into a [`Regex`], returning a user-facing error on invalid syntax.
pub(crate) fn compile_matcher(options: &SearchOptions) -> Result<Regex> {
    if options.query.is_empty() {
        return Err(Error::Editor("Search query cannot be empty.".into()));
    }
    let body = if options.is_regex {
        options.query.clone()
    } else {
        regex::escape(&options.query)
    };
    let pattern = if options.whole_word {
        format!(r"\b(?:{body})\b")
    } else {
        body
    };
    RegexBuilder::new(&pattern)
        .case_insensitive(!options.case_sensitive)
        .multi_line(true)
        .crlf(true)
        .size_limit(2 * 1024 * 1024)
        .build()
        .map_err(|err| Error::Editor(format!("Invalid regular expression: {err}")))
}

/// Compiles a list of path globs (normalizing `\` to `/` for cross-platform parity).
pub(crate) fn compile_glob_set(patterns: &[String]) -> Result<Option<GlobSet>> {
    let mut builder = GlobSetBuilder::new();
    let mut count = 0usize;
    for raw in patterns {
        let trimmed = raw.trim().replace('\\', "/");
        if trimmed.is_empty() {
            continue;
        }
        let normalized = if trimmed.contains('/') {
            trimmed
        } else {
            format!("**/{trimmed}")
        };
        let glob = Glob::new(&normalized)
            .map_err(|err| Error::Editor(format!("Invalid glob pattern `{raw}`: {err}")))?;
        builder.add(glob);
        count += 1;
    }
    if count == 0 {
        return Ok(None);
    }
    builder
        .build()
        .map(Some)
        .map_err(|err| Error::Editor(format!("Invalid glob pattern set: {err}")))
}

/// Returns true when `bytes` looks like binary data (contains a NUL byte in the sniff window).
pub(crate) fn is_binary_bytes(bytes: &[u8]) -> bool {
    let end = bytes.len().min(BINARY_SNIFF_BYTES);
    bytes[..end].contains(&0)
}

pub(crate) fn path_matches_filters(
    rel_path: &str,
    include: Option<&GlobSet>,
    exclude: Option<&GlobSet>,
) -> bool {
    if let Some(inc) = include
        && !inc.is_match(rel_path)
    {
        return false;
    }
    if let Some(exc) = exclude
        && exc.is_match(rel_path)
    {
        return false;
    }
    true
}

fn is_inside_git_dir(rel_path: &str) -> bool {
    rel_path == ".git"
        || rel_path.starts_with(".git/")
        || rel_path.contains("/.git/")
        || rel_path.ends_with("/.git")
}

/// Truncates a line to at most `MAX_SEARCH_LINE_CHARS` characters centered around the match byte
/// range, preserving UTF-8 boundaries and returning `(snippet, (match_start, match_end))`.
fn build_snippet(line: &str, match_start: usize, match_end: usize) -> (String, (usize, usize)) {
    let start = match_start.min(line.len());
    let end = match_end.min(line.len()).max(start);
    let total_chars = line.chars().count();
    if total_chars <= MAX_SEARCH_LINE_CHARS {
        return (line.to_string(), (start, end));
    }

    let match_char_start = line[..start].chars().count();
    let match_char_end = match_char_start + line[start..end].chars().count();
    let context_before = MAX_SEARCH_LINE_CHARS / 4;
    let slice_char_start = match_char_start.saturating_sub(context_before);
    let slice_char_end = (slice_char_start + MAX_SEARCH_LINE_CHARS)
        .max(match_char_end)
        .min(total_chars);

    let byte_start = line
        .char_indices()
        .nth(slice_char_start)
        .map_or(0, |(idx, _)| idx);
    let byte_end = line
        .char_indices()
        .nth(slice_char_end)
        .map_or(line.len(), |(idx, _)| idx);

    let mut snippet = String::new();
    let prefix_len = if slice_char_start > 0 {
        snippet.push('…');
        '…'.len_utf8()
    } else {
        0
    };
    snippet.push_str(&line[byte_start..byte_end]);
    if slice_char_end < total_chars {
        snippet.push('…');
    }
    let rel_start = prefix_len + start.saturating_sub(byte_start);
    let rel_end = (prefix_len + end.saturating_sub(byte_start)).min(snippet.len());
    (snippet, (rel_start, rel_end))
}

/// Searches UTF-8 text across the whole buffer using a compiled line-scoped [`Regex`], returning
/// matches and whether the per-file cap was reached.
pub(crate) fn search_text(
    content: &str,
    matcher: &Regex,
    max_matches: usize,
) -> (Vec<SearchMatch>, bool) {
    let mut matches = Vec::new();
    if max_matches == 0 {
        return (matches, false);
    }
    let bytes = content.as_bytes();
    let mut line_start = 0usize;
    let mut line_idx = 0usize;
    let mut cached_line_end: Option<(usize, usize)> = None;

    for m in matcher.find_iter(content) {
        let m_start = m.start();
        let m_end = m.end();
        // Skip matches spanning across line boundaries so whole-buffer search matches
        // line-by-line semantics identically.
        if bytes[m_start..m_end].contains(&b'\n') {
            continue;
        }
        if m_start > line_start
            && let Some(rel_nl) = memchr::memrchr(b'\n', &bytes[line_start..m_start])
        {
            let prev_nls =
                memchr::memchr_iter(b'\n', &bytes[line_start..line_start + rel_nl]).count();
            line_idx += prev_nls + 1;
            line_start = line_start + rel_nl + 1;
            cached_line_end = None;
        }
        let line_end = match cached_line_end {
            Some((start, end)) if start == line_start => end,
            _ => {
                let raw_end = memchr::memchr(b'\n', &bytes[line_start..])
                    .map_or(bytes.len(), |off| line_start + off);
                let trimmed = if raw_end > line_start && bytes[raw_end - 1] == b'\r' {
                    raw_end - 1
                } else {
                    raw_end
                };
                cached_line_end = Some((line_start, trimmed));
                trimmed
            }
        };
        if m_start > line_end {
            // Match began on a `\r` immediately before `\n`, which `lines()` strips.
            continue;
        }
        let clamped_end = m_end.min(line_end);
        let line = &content[line_start..line_end];
        let col_start = m_start - line_start;
        let col_end = clamped_end - line_start;
        if matches.len() >= max_matches {
            return (matches, true);
        }
        let (line_text, snippet_match_range) = build_snippet(line, col_start, col_end);
        matches.push(SearchMatch {
            line: u32::try_from(line_idx + 1).unwrap_or(u32::MAX),
            col: u32::try_from(col_start).unwrap_or(u32::MAX),
            match_len: u32::try_from(clamped_end - m_start).unwrap_or(u32::MAX),
            line_text,
            snippet_match_range,
        });
    }
    (matches, false)
}

/// Replaces matches inside UTF-8 `content`, preserving original line endings.
///
/// When `single_match` is `Some((line, col))` (1-based line, 0-based byte col), only that match
/// is replaced. Returns `(updated_content, replacement_count)`.
pub fn replace_in_text(
    content: &str,
    options: &SearchOptions,
    replacement: &str,
    single_match: Option<(u32, u32)>,
) -> Result<(String, usize)> {
    let matcher = compile_matcher(options)?;
    Ok(replace_in_text_with_matcher(
        content,
        &matcher,
        options.is_regex,
        replacement,
        single_match,
    ))
}

pub(crate) fn replace_in_text_with_matcher(
    content: &str,
    matcher: &Regex,
    is_regex: bool,
    replacement: &str,
    single_match: Option<(u32, u32)>,
) -> (String, usize) {
    let mut out = String::with_capacity(content.len());
    let mut count = 0usize;
    let mut line_no = 1u32;

    for segment in content.split_inclusive('\n') {
        let (line_with_cr, nl) = match segment.strip_suffix('\n') {
            Some(rest) => (rest, "\n"),
            None => (segment, ""),
        };
        let (line, cr) = match line_with_cr.strip_suffix('\r') {
            Some(rest) => (rest, "\r"),
            None => (line_with_cr, ""),
        };

        let mut last = 0usize;
        for caps in matcher.captures_iter(line) {
            let Some(m) = caps.get(0) else {
                continue;
            };
            let matches_target = match single_match {
                None => true,
                Some((target_line, target_col)) => {
                    line_no == target_line && u32::try_from(m.start()).ok() == Some(target_col)
                }
            };
            if !matches_target {
                continue;
            }
            out.push_str(&line[last..m.start()]);
            if is_regex {
                caps.expand(replacement, &mut out);
            } else {
                let mut expanded = String::new();
                let no_expand = NoExpand(replacement);
                regex::Replacer::replace_append(&mut { no_expand }, &caps, &mut expanded);
                out.push_str(&expanded);
            }
            last = m.end();
            count += 1;
        }
        out.push_str(&line[last..]);
        out.push_str(cr);
        out.push_str(nl);
        line_no = line_no.saturating_add(1);
    }

    (out, count)
}

/// Runs a bounded, path-confined content search inside `root`.
pub fn search_in_dir(
    root: &Path,
    options: &SearchOptions,
    cancel: Option<&SearchCancel>,
) -> Result<SearchResults> {
    let matcher = compile_matcher(options)?;
    let include = compile_glob_set(&options.include_globs)?;
    let exclude = compile_glob_set(&options.exclude_globs)?;
    let canonical_root = root.canonicalize().map_err(|source| Error::Io {
        path: root.to_path_buf(),
        source,
    })?;

    let mut walker = WalkBuilder::new(&canonical_root);
    walker
        .hidden(!options.include_ignored)
        .git_ignore(!options.include_ignored)
        .git_global(!options.include_ignored)
        .git_exclude(!options.include_ignored)
        .follow_links(false)
        .filter_entry(|entry| entry.file_name() != ".git");

    let max_results = options.max_results.max(1);
    let max_per_file = options.max_matches_per_file.max(1);
    let max_bytes = options.max_file_bytes;
    let read_limit = max_bytes.saturating_add(1);

    let stop = AtomicBool::new(false);
    let cancelled = AtomicBool::new(false);
    let truncated = AtomicBool::new(false);
    let searched_files = AtomicUsize::new(0);
    let skipped_binary = AtomicUsize::new(0);
    let skipped_large = AtomicUsize::new(0);
    let collected = Mutex::new((Vec::<FileSearchResults>::new(), 0usize));

    walker.build_parallel().run(|| {
        let matcher = &matcher;
        let include = include.as_ref();
        let exclude = exclude.as_ref();
        let canonical_root = &canonical_root;
        let stop = &stop;
        let cancelled = &cancelled;
        let truncated = &truncated;
        let searched_files = &searched_files;
        let skipped_binary = &skipped_binary;
        let skipped_large = &skipped_large;
        let collected = &collected;
        let mut buf = Vec::new();

        Box::new(move |entry| {
            if stop.load(Ordering::Relaxed) {
                return WalkState::Quit;
            }
            if cancel.is_some_and(SearchCancel::is_cancelled) {
                cancelled.store(true, Ordering::Relaxed);
                stop.store(true, Ordering::Relaxed);
                return WalkState::Quit;
            }
            let Ok(entry) = entry else {
                return WalkState::Continue;
            };
            // `follow_links(false)` ensures symlinks report `is_file() == false`, so ordinary
            // files inside `canonical_root` do not need a redundant `canonicalize()` call.
            let Some(ft) = entry.file_type() else {
                return WalkState::Continue;
            };
            if !ft.is_file() {
                return WalkState::Continue;
            }
            let entry_path = entry.path();
            if !entry_path.starts_with(canonical_root) {
                return WalkState::Continue;
            }
            let Some(rel_path) = relative_forward_slash_path(canonical_root, entry_path) else {
                return WalkState::Continue;
            };
            if is_inside_git_dir(&rel_path) {
                return WalkState::Continue;
            }
            if !path_matches_filters(&rel_path, include, exclude) {
                return WalkState::Continue;
            }
            // ADR-0016: `open_without_blocking` uses `O_NOFOLLOW` on Unix so a symlink swapped
            // in after `read_dir` is never followed.
            let Ok(file) = open_without_blocking(entry_path) else {
                return WalkState::Continue;
            };
            let Ok(meta) = file.metadata() else {
                return WalkState::Continue;
            };
            if !meta.is_file() {
                return WalkState::Continue;
            }
            if meta.len() > max_bytes {
                skipped_large.fetch_add(1, Ordering::Relaxed);
                return WalkState::Continue;
            }

            buf.clear();
            if file.take(read_limit).read_to_end(&mut buf).is_err() {
                return WalkState::Continue;
            }
            if buf.len() as u64 > max_bytes {
                skipped_large.fetch_add(1, Ordering::Relaxed);
                return WalkState::Continue;
            }
            if is_binary_bytes(&buf) {
                skipped_binary.fetch_add(1, Ordering::Relaxed);
                return WalkState::Continue;
            }
            let Ok(text) = std::str::from_utf8(&buf) else {
                skipped_binary.fetch_add(1, Ordering::Relaxed);
                return WalkState::Continue;
            };

            searched_files.fetch_add(1, Ordering::Relaxed);
            let (mut matches, hit_file_cap) = search_text(text, matcher, max_per_file);
            if matches.is_empty() {
                return WalkState::Continue;
            }

            let mut guard = collected.lock_recover();
            if stop.load(Ordering::Relaxed) {
                return WalkState::Quit;
            }
            let remaining = max_results.saturating_sub(guard.1);
            if remaining == 0 {
                truncated.store(true, Ordering::Relaxed);
                stop.store(true, Ordering::Relaxed);
                return WalkState::Quit;
            }
            if matches.len() > remaining {
                matches.truncate(remaining);
            }
            guard.1 += matches.len();
            let truncated_total = guard.1 >= max_results;
            guard.0.push(FileSearchResults {
                path: rel_path,
                matches,
                truncated: hit_file_cap && !truncated_total,
            });
            if truncated_total {
                truncated.store(true, Ordering::Relaxed);
                stop.store(true, Ordering::Relaxed);
                return WalkState::Quit;
            }
            WalkState::Continue
        })
    });

    let (mut files, total_matches) = collected.into_inner().unwrap_or_else(|e| e.into_inner());
    files.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(SearchResults {
        files,
        total_matches,
        searched_files: searched_files.into_inner(),
        skipped_binary: skipped_binary.into_inner(),
        skipped_large: skipped_large.into_inner(),
        truncated: truncated.into_inner(),
        cancelled: cancelled.into_inner(),
    })
}

struct PreparedWrite {
    rel_path: String,
    full_path: PathBuf,
    permissions: std::fs::Permissions,
    original_bytes: Vec<u8>,
    new_content: String,
    replaced_count: usize,
}

fn write_atomic_bytes(path: &Path, permissions: &std::fs::Permissions, bytes: &[u8]) -> Result<()> {
    let io = |source| Error::Io {
        path: path.to_path_buf(),
        source,
    };
    let parent = path
        .parent()
        .ok_or_else(|| Error::InvalidPath(path.display().to_string()))?;
    let mut temp = tempfile::NamedTempFile::new_in(parent).map_err(io)?;
    temp.as_file()
        .set_permissions(permissions.clone())
        .map_err(io)?;
    temp.write_all(bytes).map_err(io)?;
    temp.as_file().flush().map_err(io)?;
    temp.persist(path).map_err(|err| Error::Io {
        path: path.to_path_buf(),
        source: err.error,
    })?;
    Ok(())
}

/// Replaces matches across `paths` inside `root` atomically with rollback on failure.
///
/// Phase 1 validates path confinement (ADR-0016), regular-file/size/read-only constraints, and
/// snapshots every file's original bytes. Phase 2 persists each updated file via a sibling temp
/// file; if any write fails, all previously persisted files are restored from their snapshots.
pub fn replace_in_files(
    root: &Path,
    paths: &[String],
    options: &SearchOptions,
    replacement: &str,
    single_match: Option<(u32, u32)>,
) -> Result<ReplaceResult> {
    let matcher = compile_matcher(options)?;
    let mut prepared: Vec<PreparedWrite> = Vec::new();
    let max_bytes = options.max_file_bytes;

    // Phase 1: validate and snapshot all target files before writing any byte.
    for rel in paths {
        let full_path = resolve(root, rel)?;
        let io = |source| Error::Io {
            path: full_path.clone(),
            source,
        };
        let meta = std::fs::metadata(&full_path).map_err(io)?;
        if !meta.is_file() {
            return Err(Error::Editor(format!(
                "Only regular files can be replaced: {rel}"
            )));
        }
        if meta.len() > max_bytes {
            return Err(Error::Editor(format!(
                "File exceeds the replace size limit: {rel}"
            )));
        }
        if meta.permissions().readonly() {
            return Err(Error::Editor(format!("File is read-only on disk: {rel}")));
        }
        let original_bytes = std::fs::read(&full_path).map_err(io)?;
        if original_bytes.len() as u64 > max_bytes {
            return Err(Error::Editor(format!(
                "File exceeds the replace size limit: {rel}"
            )));
        }
        if is_binary_bytes(&original_bytes) {
            return Err(Error::Editor(format!("Cannot replace binary file: {rel}")));
        }
        let original_text = std::str::from_utf8(&original_bytes)
            .map_err(|_| Error::Editor(format!("File is not valid UTF-8: {rel}")))?;
        let (new_content, replaced_count) = replace_in_text_with_matcher(
            original_text,
            &matcher,
            options.is_regex,
            replacement,
            single_match,
        );
        if replaced_count == 0 {
            continue;
        }
        if new_content.len() as u64 > max_bytes {
            return Err(Error::Editor(format!(
                "Replaced content exceeds size limit: {rel}"
            )));
        }
        prepared.push(PreparedWrite {
            rel_path: rel.clone(),
            full_path,
            permissions: meta.permissions(),
            original_bytes,
            new_content,
            replaced_count,
        });
    }

    // Phase 2: persist atomically, rolling back prior writes if any file fails.
    let mut written: Vec<usize> = Vec::new();
    for (idx, item) in prepared.iter().enumerate() {
        if let Err(err) = write_atomic_bytes(
            &item.full_path,
            &item.permissions,
            item.new_content.as_bytes(),
        ) {
            for prev_idx in written.into_iter().rev() {
                let prev = &prepared[prev_idx];
                crate::diag::best_effort(
                    "rollback replaced file",
                    write_atomic_bytes(&prev.full_path, &prev.permissions, &prev.original_bytes),
                );
            }
            return Err(err);
        }
        written.push(idx);
    }

    let mut result = ReplaceResult::default();
    for item in prepared {
        result.total_replaced += item.replaced_count;
        result.files.push(FileReplaceOutcome {
            path: item.rel_path,
            replaced_count: item.replaced_count,
        });
    }
    Ok(result)
}

impl Core {
    /// Bounded, path-confined content search inside a Project's checkout.
    pub fn search_project_files(
        &self,
        project_id: u32,
        options: &SearchOptions,
        cancel: Option<&SearchCancel>,
    ) -> Result<SearchResults> {
        search_in_dir(Path::new(&self.checkout_path(project_id)?), options, cancel)
    }

    /// Bounded, path-confined content search inside an absolute folder.
    pub fn search_folder_files(
        &self,
        folder: &str,
        options: &SearchOptions,
        cancel: Option<&SearchCancel>,
    ) -> Result<SearchResults> {
        let root = resolve_folder_root(folder)?;
        search_in_dir(&root, options, cancel)
    }

    /// Bounded, path-confined content search over an SSH host via SFTP (ADR-0038).
    pub fn search_ssh_files(
        &self,
        connection_key: &str,
        folder: &str,
        options: SearchOptions,
        cancel: SearchCancel,
    ) -> Result<SearchResults> {
        let folder = folder.to_owned();
        self.with_ssh_sftp(connection_key, |sftp| async move {
            crate::sftp_files::search_sftp_files(&sftp, &folder, &options, &cancel).await
        })
    }

    /// Atomically replaces matches in files inside a Project's checkout with rollback on failure.
    pub fn replace_project_files(
        &self,
        project_id: u32,
        paths: &[String],
        options: &SearchOptions,
        replacement: &str,
        single_match: Option<(u32, u32)>,
    ) -> Result<ReplaceResult> {
        let root = PathBuf::from(self.checkout_path(project_id)?);
        self.git.mutate(&root, || {
            replace_in_files(&root, paths, options, replacement, single_match)
        })
    }

    /// Atomically replaces matches in files inside an absolute folder with rollback on failure.
    pub fn replace_folder_files(
        &self,
        folder: &str,
        paths: &[String],
        options: &SearchOptions,
        replacement: &str,
        single_match: Option<(u32, u32)>,
    ) -> Result<ReplaceResult> {
        let root = resolve_folder_root(folder)?;
        self.git.mutate(&root, || {
            replace_in_files(&root, paths, options, replacement, single_match)
        })
    }

    /// Atomically replaces matches in remote files over SFTP with rollback on failure.
    pub fn replace_ssh_files(
        &self,
        connection_key: &str,
        folder: &str,
        paths: Vec<String>,
        options: SearchOptions,
        replacement: String,
        single_match: Option<(u32, u32)>,
    ) -> Result<ReplaceResult> {
        let folder = folder.to_owned();
        self.with_ssh_sftp(connection_key, |sftp| async move {
            crate::sftp_files::replace_sftp_files(
                &sftp,
                &folder,
                &paths,
                &options,
                &replacement,
                single_match,
            )
            .await
        })
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "a failed unwrap is a test failure")]
    use super::*;

    #[test]
    fn literal_case_and_whole_word_search() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std::fs::write(
            root.join("a.rs"),
            "let foo = 1;\nlet foobar = 2;\nlet FOO = 3;\n",
        )
        .unwrap();

        let insensitive = search_in_dir(root, &SearchOptions::new("foo"), None).unwrap();
        assert_eq!(insensitive.total_matches, 3);
        assert_eq!(insensitive.files.len(), 1);
        assert_eq!(insensitive.files[0].path, "a.rs");

        let mut sensitive_opts = SearchOptions::new("foo");
        sensitive_opts.case_sensitive = true;
        let sensitive = search_in_dir(root, &sensitive_opts, None).unwrap();
        assert_eq!(sensitive.total_matches, 2);

        let mut word_opts = SearchOptions::new("foo");
        word_opts.whole_word = true;
        let word = search_in_dir(root, &word_opts, None).unwrap();
        assert_eq!(word.total_matches, 2);
        assert_eq!(word.files[0].matches[0].line, 1);
        assert_eq!(word.files[0].matches[0].col, 4);
        assert_eq!(word.files[0].matches[1].line, 3);
    }

    #[test]
    fn regex_search_and_invalid_regex_error() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std::fs::write(root.join("nums.txt"), "id=12\nid=345\nid=abc\n").unwrap();

        let mut opts = SearchOptions::new(r"id=\d+");
        opts.is_regex = true;
        let res = search_in_dir(root, &opts, None).unwrap();
        assert_eq!(res.total_matches, 2);
        assert_eq!(res.files[0].matches[0].match_len, 5);
        assert_eq!(res.files[0].matches[1].match_len, 6);

        let mut bad = SearchOptions::new("[unclosed");
        bad.is_regex = true;
        let err = search_in_dir(root, &bad, None).unwrap_err();
        assert!(err.to_string().contains("Invalid regular expression"));
    }

    #[test]
    fn respects_gitignore_and_include_ignored_toggle() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std::fs::create_dir_all(root.join(".git")).unwrap();
        std::fs::write(root.join(".git/config"), "needle\n").unwrap();
        std::fs::write(root.join(".gitignore"), "ignored.txt\n").unwrap();
        std::fs::write(root.join("ignored.txt"), "needle\n").unwrap();
        std::fs::write(root.join("tracked.txt"), "needle\n").unwrap();
        std::fs::write(root.join(".hidden"), "needle\n").unwrap();

        let default_res = search_in_dir(root, &SearchOptions::new("needle"), None).unwrap();
        let default_paths: Vec<_> = default_res.files.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(default_paths, vec!["tracked.txt"]);

        let mut inc_opts = SearchOptions::new("needle");
        inc_opts.include_ignored = true;
        let inc_res = search_in_dir(root, &inc_opts, None).unwrap();
        let inc_paths: Vec<_> = inc_res.files.iter().map(|f| f.path.as_str()).collect();
        assert!(inc_paths.contains(&"ignored.txt"));
        assert!(inc_paths.contains(&"tracked.txt"));
        assert!(inc_paths.contains(&".hidden"));
        assert!(!inc_paths.iter().any(|p| p.contains(".git/")));
    }

    #[test]
    fn include_and_exclude_globs_normalize_separators() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::create_dir_all(root.join("tests")).unwrap();
        std::fs::write(root.join("src/main.rs"), "token\n").unwrap();
        std::fs::write(root.join("src/util.py"), "token\n").unwrap();
        std::fs::write(root.join("tests/test.rs"), "token\n").unwrap();

        let mut opts = SearchOptions::new("token");
        opts.include_globs = parse_glob_list("*.rs");
        opts.exclude_globs = parse_glob_list(r"tests\**");
        let res = search_in_dir(root, &opts, None).unwrap();
        let paths: Vec<_> = res.files.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(paths, vec!["src/main.rs"]);
    }

    #[test]
    fn skips_binary_and_oversized_files_and_caps_results() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std::fs::write(root.join("bin.dat"), b"hit\0binary").unwrap();
        std::fs::write(root.join("big.txt"), "hit ".repeat(500)).unwrap();
        std::fs::write(root.join("ok.txt"), "hit\nhit\nhit\nhit\n").unwrap();

        let mut opts = SearchOptions::new("hit");
        opts.max_file_bytes = 64;
        let res = search_in_dir(root, &opts, None).unwrap();
        assert_eq!(res.skipped_binary, 1);
        assert_eq!(res.skipped_large, 1);
        assert_eq!(res.total_matches, 4);
        assert!(!res.truncated);

        opts.max_results = 2;
        let capped = search_in_dir(root, &opts, None).unwrap();
        assert_eq!(capped.total_matches, 2);
        assert!(capped.truncated);
    }

    #[test]
    fn cancellation_stops_search() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std::fs::write(root.join("a.txt"), "needle\n").unwrap();
        let cancel = SearchCancel::new();
        cancel.cancel();
        let res = search_in_dir(root, &SearchOptions::new("needle"), Some(&cancel)).unwrap();
        assert!(res.cancelled);
        assert_eq!(res.total_matches, 0);
    }

    #[test]
    fn rejects_path_traversal_and_symlinks_outside_root() {
        let outer = tempfile::tempdir().unwrap();
        let root = outer.path().join("project");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(outer.path().join("secret.txt"), "secret\n").unwrap();
        std::fs::write(root.join("inside.txt"), "secret\n").unwrap();

        crate::test_support::symlink(&outer.path().join("secret.txt"), &root.join("link.txt"));

        let res = search_in_dir(&root, &SearchOptions::new("secret"), None).unwrap();
        let paths: Vec<_> = res.files.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(paths, vec!["inside.txt"]);

        let err_traversal = replace_in_files(
            &root,
            &["../secret.txt".to_string()],
            &SearchOptions::new("secret"),
            "clean",
            None,
        )
        .unwrap_err();
        assert!(matches!(err_traversal, Error::InvalidPath(_)));

        let err_link = replace_in_files(
            &root,
            &["link.txt".to_string()],
            &SearchOptions::new("secret"),
            "clean",
            None,
        )
        .unwrap_err();
        assert!(matches!(err_link, Error::InvalidPath(_)));
        assert_eq!(
            std::fs::read_to_string(outer.path().join("secret.txt")).unwrap(),
            "secret\n"
        );
    }

    #[test]
    fn replace_supports_single_match_regex_captures_and_crlf() {
        let content = "alpha=1\r\nalpha=2\r\n";
        let mut opts = SearchOptions::new(r"alpha=(\d+)");
        opts.is_regex = true;

        let (single, count) = replace_in_text(content, &opts, "beta=$1", Some((2, 0))).unwrap();
        assert_eq!(count, 1);
        assert_eq!(single, "alpha=1\r\nbeta=2\r\n");

        let (all, count_all) = replace_in_text(content, &opts, "beta=$1", None).unwrap();
        assert_eq!(count_all, 2);
        assert_eq!(all, "beta=1\r\nbeta=2\r\n");
    }

    #[test]
    fn replace_in_files_updates_atomically_and_rejects_failed_batch_without_partial_writes() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std::fs::write(root.join("one.txt"), "old value\n").unwrap();
        std::fs::write(root.join("two.txt"), "old value\n").unwrap();

        let err = replace_in_files(
            root,
            &["one.txt".to_string(), "missing.txt".to_string()],
            &SearchOptions::new("old"),
            "new",
            None,
        )
        .unwrap_err();
        assert!(err.is_not_found());
        assert_eq!(
            std::fs::read_to_string(root.join("one.txt")).unwrap(),
            "old value\n",
            "first file must remain untouched when batch validation fails"
        );

        let ok = replace_in_files(
            root,
            &["one.txt".to_string(), "two.txt".to_string()],
            &SearchOptions::new("old"),
            "new",
            None,
        )
        .unwrap();
        assert_eq!(ok.total_replaced, 2);
        assert_eq!(ok.files.len(), 2);
        assert_eq!(
            std::fs::read_to_string(root.join("one.txt")).unwrap(),
            "new value\n"
        );
        assert_eq!(
            std::fs::read_to_string(root.join("two.txt")).unwrap(),
            "new value\n"
        );
    }

    #[test]
    fn snippet_truncates_long_lines_and_keeps_match_range_accurate() {
        let prefix = "x".repeat(300);
        let suffix = "y".repeat(300);
        let line = format!("{prefix}TARGET{suffix}");
        let matcher = Regex::new("TARGET").unwrap();
        let (matches, _) = search_text(&line, &matcher, 10);
        assert_eq!(matches.len(), 1);
        let m = &matches[0];
        let (s, e) = m.snippet_match_range;
        assert_eq!(&m.line_text[s..e], "TARGET");
        assert!(m.line_text.starts_with('…'));
        assert!(m.line_text.ends_with('…'));
    }

    #[test]
    fn whole_buffer_search_preserves_line_anchors_crlf_and_no_newline_crossing() {
        let content = "start mid\r\nother start\nend\r\nfoo\nbar\n";

        let mut start_opts = SearchOptions::new("^start");
        start_opts.is_regex = true;
        let start_matcher = compile_matcher(&start_opts).unwrap();
        let (start_matches, _) = search_text(content, &start_matcher, 10);
        assert_eq!(start_matches.len(), 1);
        assert_eq!(start_matches[0].line, 1);
        assert_eq!(start_matches[0].col, 0);
        assert_eq!(start_matches[0].line_text, "start mid");

        let mut end_opts = SearchOptions::new("start$");
        end_opts.is_regex = true;
        let end_matcher = compile_matcher(&end_opts).unwrap();
        let (end_matches, _) = search_text("start mid\r\nother start\r\nend\r\n", &end_matcher, 10);
        assert_eq!(end_matches.len(), 1);
        assert_eq!(end_matches[0].line, 2);
        assert_eq!(end_matches[0].col, 6);

        let mut cross_opts = SearchOptions::new(r"foo\nbar");
        cross_opts.is_regex = true;
        let cross_matcher = compile_matcher(&cross_opts).unwrap();
        let (cross_matches, _) = search_text(content, &cross_matcher, 10);
        assert!(
            cross_matches.is_empty(),
            "matches crossing newline must be skipped"
        );
    }
}
