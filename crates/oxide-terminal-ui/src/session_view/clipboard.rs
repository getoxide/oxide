//! Copy, paste and drop.

use std::path::PathBuf;

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::{
    App, ClipboardEntry, ClipboardItem, Context, ExternalPaths, Focusable as _, Image, ImageFormat,
    StyleRefinement, Styled as _, Window,
};
use oxide_core::{SshUploadItem, diag};

use super::TerminalSessionView;
use super::input::set_command_line;
use crate::grid_element::selected_text;
use crate::model::{
    block_command_and_output, block_output_text, encode_pty_paste, now_ms, visible_screen,
};
use oxide_ui::drag::DraggedFilePath;
use oxide_ui::drag::DraggedGithubLink;

pub(super) const PTY_PASTE_CHUNK_BYTES: usize = 4096;
static NEXT_CLIPBOARD_DROP_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum TerminalOs {
    MacOs,
    Linux,
    Windows,
}

impl TerminalOs {
    pub(super) const fn current() -> Self {
        if cfg!(target_os = "macos") {
            Self::MacOs
        } else if cfg!(windows) {
            Self::Windows
        } else {
            Self::Linux
        }
    }

    pub(super) const fn is_windows(self) -> bool {
        matches!(self, Self::Windows)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PasteShortcut {
    /// `Cmd+V` on macOS.
    PlatformV,
    /// `Ctrl+Shift+V` or `Shift+Insert`.
    Explicit,
    /// Bare `Ctrl+V` on Windows and Linux.
    BareCtrlV,
}

pub(super) fn image_extension(format: ImageFormat) -> &'static str {
    match format {
        ImageFormat::Png => "png",
        ImageFormat::Jpeg => "jpg",
        ImageFormat::Webp => "webp",
        ImageFormat::Gif => "gif",
        ImageFormat::Bmp => "bmp",
        ImageFormat::Tiff => "tiff",
        ImageFormat::Svg => "svg",
        ImageFormat::Ico => "ico",
        ImageFormat::Pnm => "pnm",
    }
}

pub(super) fn materialize_clipboard_image(img: &Image) -> Option<PathBuf> {
    let dir = std::env::temp_dir().join("oxide-drops");
    if let Err(err) = oxide_platform::fs::create_private_dir_all(&dir) {
        diag::best_effort("terminal.paste: create image dir", Err::<(), _>(err));
        return None;
    }
    let seq = NEXT_CLIPBOARD_DROP_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let path = dir.join(format!(
        "pasted-{}-{seq}.{}",
        now_ms(),
        image_extension(img.format)
    ));
    let mut file = match oxide_platform::fs::create_private_file(&path) {
        Ok(file) => file,
        Err(err) => {
            diag::best_effort("terminal.paste: create image file", Err::<(), _>(err));
            return None;
        }
    };
    if let Err(err) = std::io::Write::write_all(&mut file, &img.bytes) {
        diag::best_effort("terminal.paste: write image file", Err::<(), _>(err));
        return None;
    }
    Some(path)
}

/// Extracts file or image upload items from clipboard entries before falling back to plain text,
/// marking materialized clipboard images for cleanup after transfer.
pub(super) fn clipboard_upload_items_from_entries(
    entries: &[ClipboardEntry],
) -> Vec<SshUploadItem> {
    let mut external_paths = Vec::new();
    for entry in entries {
        if let ClipboardEntry::ExternalPaths(external) = entry {
            external_paths.extend(external.paths().iter().cloned());
        }
    }
    if !external_paths.is_empty() {
        return external_paths
            .into_iter()
            .map(|path| SshUploadItem {
                path,
                remove_after: false,
            })
            .collect();
    }

    let mut image_items = Vec::new();
    for entry in entries {
        if let ClipboardEntry::Image(img) = entry
            && let Some(path) = materialize_clipboard_image(img)
        {
            image_items.push(SshUploadItem {
                path,
                remove_after: true,
            });
        }
    }
    image_items
}

/// Extracts file or image paths from clipboard entries before falling back to plain text,
/// since OS file/image copies often include the filename as a companion string entry.
#[cfg(test)]
pub(super) fn clipboard_paths_from_entries(entries: &[ClipboardEntry]) -> Vec<PathBuf> {
    clipboard_upload_items_from_entries(entries)
        .into_iter()
        .map(|item| item.path)
        .collect()
}

pub(super) fn is_bare_ctrl_v(keystroke: &gpui_kit::Keystroke) -> bool {
    let m = &keystroke.modifiers;
    m.control && !m.shift && !m.alt && !m.platform && keystroke.key.eq_ignore_ascii_case("v")
}

pub(super) fn classify_paste_keystroke(
    os: TerminalOs,
    keystroke: &gpui_kit::Keystroke,
) -> Option<PasteShortcut> {
    let m = &keystroke.modifiers;
    let key = keystroke.key.as_str();
    if m.alt {
        return None;
    }
    if os == TerminalOs::MacOs
        && m.platform
        && !m.control
        && !m.shift
        && key.eq_ignore_ascii_case("v")
    {
        return Some(PasteShortcut::PlatformV);
    }
    if (m.control && m.shift && !m.platform && key.eq_ignore_ascii_case("v"))
        || (m.shift && !m.control && !m.platform && key == "insert")
    {
        return Some(PasteShortcut::Explicit);
    }
    if os != TerminalOs::MacOs && is_bare_ctrl_v(keystroke) {
        return Some(PasteShortcut::BareCtrlV);
    }
    None
}

pub(super) fn is_shell_safe_posix_path(raw: &str) -> bool {
    !raw.is_empty()
        && !raw.starts_with('-')
        && !raw.starts_with('~')
        && raw.bytes().all(|b| {
            b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'/' | b'-' | b'+' | b':' | b'@')
        })
}

/// Formats a single uploaded/materialized clipboard image path for PTY bracketed paste.
///
/// Agent CLIs recognize bare shell-safe POSIX paths as image attachments, whereas single-quoted
/// paths with trailing spaces are often treated as plain text strings. Paths with spaces or shell
/// metacharacters remain quoted for safety.
pub(super) fn format_clipboard_image_path_for_pty(path: &std::path::Path, windows: bool) -> String {
    let raw = path.to_string_lossy();
    if !windows && is_shell_safe_posix_path(&raw) {
        return raw.into_owned();
    }
    quote_shell_path(path, windows)
}

pub(super) fn clipboard_has_uploadable_media(item: &ClipboardItem) -> bool {
    item.entries().iter().any(|entry| {
        matches!(
            entry,
            ClipboardEntry::ExternalPaths(_) | ClipboardEntry::Image(_)
        )
    })
}

pub(super) fn quote_shell_path(path: &std::path::Path, windows: bool) -> String {
    let raw = path.to_string_lossy();
    if windows {
        format!("'{}'", raw.replace('\'', "''"))
    } else {
        format!("'{}'", raw.replace('\'', "'\\''"))
    }
}

pub(super) fn format_dropped_paths_text(paths: &[PathBuf], windows: bool) -> Option<String> {
    if paths.is_empty() {
        return None;
    }
    let quoted: Vec<String> = paths.iter().map(|p| quote_shell_path(p, windows)).collect();
    Some(format!("{} ", quoted.join(" ")))
}

pub(super) fn merge_composer_dropped_text(current: &str, dropped_text: &str) -> String {
    if current.is_empty() || current.ends_with([' ', '\n', '\t']) {
        format!("{current}{dropped_text}")
    } else {
        format!("{current} {dropped_text}")
    }
}

/// The border that shows the Terminal takes what is being dragged over it.
pub(super) fn drop_target_style(style: StyleRefinement, cx: &App) -> StyleRefinement {
    style.border_2().border_color(cx.theme().primary)
}

impl TerminalSessionView {
    pub fn paste_from_clipboard(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        allow_composer_text: bool,
    ) -> bool {
        self.paste_from_clipboard_for_os(TerminalOs::current(), window, cx, allow_composer_text)
    }

    pub(super) fn paste_from_clipboard_for_os(
        &mut self,
        os: TerminalOs,
        window: &mut Window,
        cx: &mut Context<Self>,
        allow_composer_text: bool,
    ) -> bool {
        let Some(item) = cx.read_from_clipboard() else {
            return false;
        };
        self.note_user_input(cx);
        if self.model.ssh.is_some() || self.model.ssh_session.is_some() {
            let items = clipboard_upload_items_from_entries(item.entries());
            if !items.is_empty() {
                self.start_ssh_upload(items, window, cx);
                return true;
            }
        } else {
            let items = clipboard_upload_items_from_entries(item.entries());
            if !items.is_empty() {
                let pty_active = self.model.running || self.model.fullscreen_parser_active();
                if pty_active && items.len() == 1 && items[0].remove_after {
                    let text = format_clipboard_image_path_for_pty(&items[0].path, os.is_windows());
                    self.paste_to_pty(&text, cx);
                } else {
                    let paths: Vec<PathBuf> = items.into_iter().map(|i| i.path).collect();
                    self.insert_dropped_paths_for_os(&paths, os, window, cx);
                }
                return true;
            }
        }
        let pty_active = self.model.running || self.model.fullscreen_parser_active();
        if let Some(text) = item.text().filter(|text| !text.is_empty()) {
            if pty_active {
                self.paste_to_pty(&text, cx);
                return true;
            }
            if allow_composer_text {
                self.composer.update(cx, |input, cx| {
                    input.insert(&text, window, cx);
                });
                return true;
            }
            return false;
        }
        false
    }

    /// Dispatches a Terminal paste shortcut (`Cmd+V` on macOS, `Ctrl+V` / `Ctrl+Shift+V` on
    /// Windows and Linux, `Shift+Insert`) using one OS-parameterized priority pipeline:
    /// external file paths -> clipboard images -> plain text.
    ///
    /// On Windows and Linux, bare `Ctrl+V` returns `false` when the clipboard is empty so `0x16`
    /// reaches the PTY, and returns `false` when idle with the composer already focused so
    /// `Textarea`'s `InputPaste` binding handles it once without double-pasting.
    pub(super) fn handle_paste_keystroke_for_os(
        &mut self,
        os: TerminalOs,
        keystroke: &gpui_kit::Keystroke,
        pty_active: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(shortcut) = classify_paste_keystroke(os, keystroke) else {
            return false;
        };
        let allow_composer_text = match shortcut {
            PasteShortcut::Explicit => true,
            PasteShortcut::PlatformV | PasteShortcut::BareCtrlV => {
                !self.composer.read(cx).focus_handle(cx).is_focused(window)
            }
        };
        if self.paste_from_clipboard_for_os(os, window, cx, allow_composer_text) {
            return true;
        }
        match shortcut {
            PasteShortcut::PlatformV | PasteShortcut::Explicit => pty_active,
            PasteShortcut::BareCtrlV => false,
        }
    }

    pub fn insert_dropped_paths(
        &mut self,
        paths: &[PathBuf],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.insert_dropped_paths_for_os(paths, TerminalOs::current(), window, cx);
    }

    pub(super) fn insert_dropped_paths_for_os(
        &mut self,
        paths: &[PathBuf],
        os: TerminalOs,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.note_user_input(cx);
        if self.model.ssh.is_some() || self.model.ssh_session.is_some() {
            let items: Vec<SshUploadItem> = paths
                .iter()
                .cloned()
                .map(|path| SshUploadItem {
                    path,
                    remove_after: false,
                })
                .collect();
            self.start_ssh_upload(items, window, cx);
            return;
        }
        let Some(text) = format_dropped_paths_text(paths, os.is_windows()) else {
            return;
        };
        self.insert_dropped_text(&text, window, cx);
    }

    /// Types dropped text into the running program, or into the command line at the prompt.
    pub(super) fn insert_dropped_text(
        &mut self,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.note_user_input(cx);
        if self.model.running || self.model.fullscreen_parser_active() {
            self.paste_to_pty(text, cx);
            self.focus_handle.focus(window, cx);
        } else {
            let current = self.composer.read(cx).value().to_string();
            let next = merge_composer_dropped_text(&current, text);
            self.composer.update(cx, |input, cx| {
                set_command_line(input, next, window, cx);
            });
            self.focus_composer(window, cx);
        }
    }

    pub(super) fn on_drop_paths(
        &mut self,
        paths: &ExternalPaths,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.insert_dropped_paths(paths.paths(), window, cx);
    }

    pub(super) fn on_drop_sidebar_file(
        &mut self,
        dragged: &DraggedFilePath,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(conn_key) = dragged.ssh_connection_key.as_deref() {
            let same_host = self
                .model
                .ssh
                .as_ref()
                .is_some_and(|ssh| ssh.connection_key == conn_key);
            if !same_host {
                return;
            }
            if let Some(text) =
                format_dropped_paths_text(std::slice::from_ref(&dragged.full_path), false)
            {
                self.insert_dropped_text(&text, window, cx);
            }
            return;
        }
        self.insert_dropped_paths(std::slice::from_ref(&dragged.full_path), window, cx);
    }

    pub(super) fn on_drop_github_link(
        &mut self,
        link: &DraggedGithubLink,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.insert_dropped_text(&format!("{} ", link.url()), window, cx);
    }

    pub(super) fn paste_to_pty(&mut self, text: &str, cx: &mut Context<Self>) {
        self.cancel_scroll_animations();
        self.snap_fullscreen_to_bottom(cx);
        self.model.mark_ssh_user_interacted();
        let bytes = encode_pty_paste(text, self.model.active_bracketed_paste());
        for chunk in bytes.chunks(PTY_PASTE_CHUNK_BYTES) {
            self.write_bytes(chunk.to_vec(), cx);
        }
    }

    pub(super) fn set_block_selection(
        &mut self,
        block_ix: usize,
        next_sel: Option<((u32, u16), (u32, u16))>,
        cx: &mut Context<Self>,
    ) {
        if next_sel.is_none() {
            for b in &mut self.model.blocks {
                b.selection = None;
            }
            cx.notify();
            return;
        }
        self.fullscreen_selection = None;
        for (ix, b) in self.model.blocks.iter_mut().enumerate() {
            b.selection = if ix == block_ix { next_sel } else { None };
        }
        // Collapse any stale selection in the command line so Ctrl+C copies the newly
        // selected command output rather than the composer text.
        if !self.composer.read(cx).selected_range().is_empty() {
            self.composer.update(cx, |s, cx| {
                let c = s.cursor();
                s.set_selected_range(c..c, cx);
            });
        }
        cx.notify();
    }

    pub(super) fn clear_terminal_selection(&mut self, cx: &mut Context<Self>) {
        let mut changed = self.fullscreen_selection.take().is_some();
        for b in &mut self.model.blocks {
            changed |= b.selection.take().is_some();
        }
        if changed {
            cx.notify();
        }
    }

    pub(super) fn copy_selection(&self, cx: &mut App) -> bool {
        if self.model.is_fullscreen_viewport() {
            if let Some(sel) = self.fullscreen_selection {
                let parser = oxide_core::LockExt::lock_recover(&*self.model.fullscreen_parser);
                let mut screen = visible_screen(&parser).clone();
                let text = selected_text(&mut screen, sel);
                if !text.is_empty() {
                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                    return true;
                }
            }
            return false;
        }
        for block in &self.model.blocks {
            if let Some(sel) = block.selection {
                let parser = oxide_core::LockExt::lock_recover(&*block.parser);
                let mut screen = visible_screen(&parser).clone();
                let text = selected_text(&mut screen, sel);
                if !text.is_empty() {
                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                    return true;
                }
            }
        }
        false
    }

    pub(super) fn copy_block(&self, token: &str, cx: &mut App) {
        if let Some(block) = self.model.blocks.iter().find(|b| b.token == token) {
            let text = block_command_and_output(block);
            if !text.is_empty() {
                cx.write_to_clipboard(ClipboardItem::new_string(text));
            }
        }
    }

    pub(super) fn copy_block_output(&self, token: &str, cx: &mut App) {
        if let Some(block) = self.model.blocks.iter().find(|b| b.token == token) {
            let text = block_output_text(block);
            if !text.is_empty() {
                cx.write_to_clipboard(ClipboardItem::new_string(text));
            }
        }
    }
}
