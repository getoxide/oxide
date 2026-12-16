//! Native system integration: the browser, the file manager, the Dock and installed fonts.

use crate::imp::system as imp;
use std::path::Path;

/// How the running Oxide binary was packaged, when installed from a release bundle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DetectedBundle {
    App,
    Nsis,
    AppImage,
    Deb,
    Rpm,
}

/// Detects the installed bundle kind for the running executable, or `None` for a bare/dev binary.
pub fn detected_bundle_kind() -> Option<DetectedBundle> {
    imp::detected_bundle_kind()
}

/// Installs a verified update package payload and optionally relaunches the updated app.
///
/// - macOS: unpacks `.app.tar.gz` and atomically replaces the current `.app` bundle. Callers pass `relaunch: false` and reopen through [`relaunch_current_app`] once they have exited.
/// - Linux: atomically replaces `$APPIMAGE` and relaunches if requested.
/// - Windows: writes the verified NSIS installer to a private temp file and launches it with `/P /UPDATE` (and `/R` when `relaunch` is true).
pub fn install_update_package(payload: &[u8], relaunch: bool) -> std::io::Result<()> {
    imp::install_update_package(payload, relaunch)
}

/// Returns the NSIS installer flags for the Windows updater contract (`/P /UPDATE`, plus `/R`
/// only when restarting on "Restart now"; `/NR` is never passed).
#[cfg_attr(
    not(windows),
    allow(dead_code, reason = "used by the Windows implementation")
)]
pub(crate) fn windows_update_args(relaunch: bool) -> &'static [&'static str] {
    if relaunch {
        &["/P", "/UPDATE", "/R"]
    } else {
        &["/P", "/UPDATE"]
    }
}

/// Reopens the currently running application once this process has exited, so two instances never
/// overlap (on macOS an overlap leaves the pinned Dock icon closed next to an extra one). The caller
/// must exit right after. Windows has no caller: its installer relaunches Oxide.
pub fn relaunch_current_app() -> std::io::Result<()> {
    imp::relaunch_current_app()
}

/// Opens `url` in the default browser. Core passes only links it has checked.
pub fn open_url(url: &str) {
    imp::open_url(url);
}

/// Shows `path` in the file manager (selected in Finder and Explorer; a file's folder elsewhere,
/// a folder itself opened).
pub fn reveal_in_file_manager(path: &Path) {
    imp::reveal_in_file_manager(path);
}

/// The file manager's name for menu labels: "Finder", "File Explorer", or "File Manager".
pub fn file_manager_name() -> &'static str {
    imp::file_manager_name()
}

/// Shows the "Oxide Dev" icon in the Dock when running a bare development binary with no bundle,
/// so macOS does not show a generic icon and the dev build can be told from a release.
/// Only macOS has a Dock; elsewhere it does nothing.
pub fn set_dev_dock_icon(png: &[u8]) {
    imp::set_dev_dock_icon(png);
}

/// The installed font families, sorted and deduplicated.
pub fn system_fonts() -> Vec<String> {
    imp::system_fonts()
}

/// Directories where an LLVM installed by the usual package manager keeps `clangd` and the
/// other LLVM tools when they are not on the `PATH` (`winget` on Windows, Homebrew on macOS).
pub fn llvm_dirs() -> Vec<std::path::PathBuf> {
    imp::llvm_dirs()
}

/// Keeps the computer from sleeping on idle while it lives; dropping it lets the computer sleep
/// again, and so does Oxide ending, however it ends. The display may still sleep.
pub struct IdleSleepAssertion {
    _held: imp::IdleSleepAssertion,
}

/// Whether this system can be kept from sleeping: always on macOS and Windows; on Linux only
/// with systemd and `systemd-inhibit`.
pub fn idle_sleep_preventable() -> bool {
    imp::idle_sleep_preventable()
}

/// Takes an idle system sleep assertion (ADR-0031), never a display one.
///
/// - macOS: an IOKit power assertion named after Oxide, which `pmset -g assertions` lists.
/// - Windows: `SetThreadExecutionState` with `ES_SYSTEM_REQUIRED`, held by a thread of its own.
/// - Linux: a `systemd-inhibit --what=sleep` child that ends when its input does.
///
/// It can wait on the system's power service, so call it off the UI thread.
pub fn prevent_idle_sleep() -> std::io::Result<IdleSleepAssertion> {
    imp::prevent_idle_sleep().map(|held| IdleSleepAssertion { _held: held })
}

/// Applies platform-native window chrome and drag-and-drop integrations to open Oxide windows.
///
/// - macOS: attaches an empty unified-compact `NSToolbar` (`titlebarAppearsTransparent`,
///   hidden title) so AppKit keeps native Liquid Glass traffic lights, and registers image /
///   file-promise / file-URL drop handling for screenshots and dragged images.
/// - Linux & Windows: no-op.
pub fn configure_hybrid_window() {
    imp::configure_hybrid_window();
}

/// Subscribes to file paths produced by OS-native drops that bypass GPUI's built-in file-path
/// drop type (such as macOS floating screenshot thumbnails, Preview/browser images, and file
/// promises).
pub fn subscribe_dropped_files() -> crossbeam_channel::Receiver<Vec<std::path::PathBuf>> {
    imp::subscribe_dropped_files()
}

/// Briefly highlights (flashes) the top-level native menu bar item named `title`
/// (such as `"Edit"` or `"File"`) when a matching keyboard shortcut is triggered.
///
/// - macOS: triggers AppKit's native menu bar highlight for the matching menu.
/// - Linux & Windows: no-op.
pub fn flash_menu_bar_title(title: &str) {
    imp::flash_menu_bar_title(title);
}

#[cfg(test)]
mod tests {
    use super::windows_update_args;

    #[test]
    fn windows_update_args_use_passive_update_and_restart_only_when_requested() {
        assert_eq!(windows_update_args(false), &["/P", "/UPDATE"]);
        assert_eq!(windows_update_args(true), &["/P", "/UPDATE", "/R"]);
    }
}
