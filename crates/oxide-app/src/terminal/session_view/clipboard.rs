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
use crate::shared::file_path_drag::DraggedFilePath;
use crate::shared::github_link_drag::DraggedGithubLink;
use crate::terminal::grid_element::selected_text;
use crate::terminal::model::{
    block_command_and_output, block_output_text, encode_pty_paste, now_ms,
};

pub(super) const PTY_PASTE_CHUNK_BYTES: usize = 4096;
static NEXT_CLIPBOARD_DROP_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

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

/// Returns the clipboard text only when the clipboard holds plain text without any image or
/// external file entries alongside it.
pub(super) fn clipboard_text_only(item: &ClipboardItem) -> Option<String> {
    let has_non_text = item.entries().iter().any(|entry| {
        matches!(
            entry,
            ClipboardEntry::Image(_) | ClipboardEntry::ExternalPaths(_)
        )
    });
    if has_non_text {
        return None;
    }
    item.text().filter(|text| !text.is_empty())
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
    pub(super) fn paste_from_clipboard(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        allow_composer_text: bool,
    ) -> bool {
        let Some(item) = cx.read_from_clipboard() else {
            return false;
        };
        if self.model.ssh_session.is_some() {
            let items = clipboard_upload_items_from_entries(item.entries());
            if !items.is_empty() {
                self.start_ssh_upload(items, window, cx);
                return true;
            }
        } else {
            let paths = clipboard_paths_from_entries(item.entries());
            if !paths.is_empty() {
                self.insert_dropped_paths(&paths, window, cx);
                return true;
            }
        }
        let pty_active = self.model.running || self.model.fullscreen_parser_active();
        if let Some(text) = item.text() {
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

    /// On Windows, pastes a text-only clipboard on bare `Ctrl+V` instead of letting `0x16` go to
    /// the PTY (while still passing `0x16` through when the clipboard has an image, file paths, or
    /// is empty). When idle and the composer is already focused, returns `false` so `Textarea`'s
    /// own `InputPaste` binding handles it once without double-pasting.
    pub(super) fn handle_windows_ctrl_v(
        &mut self,
        windows: bool,
        keystroke: &gpui_kit::Keystroke,
        pty_active: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !windows || !is_bare_ctrl_v(keystroke) {
            return false;
        }
        let Some(item) = cx.read_from_clipboard() else {
            return false;
        };
        let Some(text) = clipboard_text_only(&item) else {
            return false;
        };
        if pty_active {
            self.paste_to_pty(&text, cx);
            return true;
        }
        if !self.composer.read(cx).focus_handle(cx).is_focused(window) {
            self.composer.update(cx, |input, cx| {
                input.insert(&text, window, cx);
            });
            return true;
        }
        false
    }

    pub(crate) fn insert_dropped_paths(
        &mut self,
        paths: &[PathBuf],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.model.ssh_session.is_some() {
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
        let Some(text) = format_dropped_paths_text(paths, cfg!(windows)) else {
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

    pub(super) fn copy_selection(&self, cx: &mut App) -> bool {
        if self.model.is_fullscreen_viewport() {
            if let Some(sel) = self.fullscreen_selection {
                let mut screen = self.model.fullscreen_parser.screen().clone();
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
                let mut screen = oxide_core::LockExt::lock_recover(&*block.parser)
                    .screen()
                    .clone();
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
