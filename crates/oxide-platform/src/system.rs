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
/// - macOS: unpacks `.app.tar.gz`, atomically replaces the current `.app` bundle, and relaunches if requested.
/// - Linux: atomically replaces `$APPIMAGE` and relaunches if requested.
/// - Windows: writes the verified NSIS installer to a private temp file and launches it with `/S`.
pub fn install_update_package(payload: &[u8], relaunch: bool) -> std::io::Result<()> {
    imp::install_update_package(payload, relaunch)
}

/// Spawns a fresh instance of the currently running application.
pub fn relaunch_current_app() -> std::io::Result<()> {
    imp::relaunch_current_app()
}

/// Opens `url` in the default browser. Core passes only links it has checked.
pub fn open_url(url: &str) {
    imp::open_url(url);
}

/// Shows `path` in the file manager (selected in Finder and Explorer; its folder elsewhere).
pub fn reveal_in_file_manager(path: &Path) {
    imp::reveal_in_file_manager(path);
}

/// Shows the "Oxide Dev" icon in the Dock. `tauri dev` runs a bare binary with no bundle, so
/// macOS would otherwise show a generic icon and the dev build could not be told from a release.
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
