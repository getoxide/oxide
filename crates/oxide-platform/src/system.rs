//! Native system integration: the browser, the file manager, the Dock and installed fonts.

use crate::imp::system as imp;
use crate::sync::LockExt as _;
use std::io::Write as _;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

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

/// Finds the extracted `.app` bundle directory inside `extract_dir`, skipping AppleDouble
/// `._`-prefixed files (like a `._Oxide.app` entry from an archive created without
/// `COPYFILE_DISABLE`) and entries that are not directories.
#[cfg_attr(
    not(target_os = "macos"),
    allow(dead_code, reason = "used by the macOS update installation")
)]
pub(crate) fn find_extracted_app_bundle(
    extract_dir: &Path,
) -> std::io::Result<Option<std::path::PathBuf>> {
    for entry in std::fs::read_dir(extract_dir)? {
        let path = entry?.path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("app") {
            continue;
        }
        if path
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.starts_with("._"))
        {
            continue;
        }
        if path.is_dir() {
            return Ok(Some(path));
        }
    }
    Ok(None)
}

/// Environment variables injected by the AppImage runtime that must be stripped before spawning
/// child processes or relaunching a replaced AppImage so stale FUSE mount library paths are not
/// inherited.
#[cfg_attr(
    not(target_os = "linux"),
    allow(dead_code, reason = "used by the Linux AppImage implementation")
)]
pub(crate) const APPIMAGE_ENV_VARS: &[&str] =
    &["APPIMAGE", "APPDIR", "LD_LIBRARY_PATH", "ARGV0", "OWD"];

/// The directory the AppImage lives in, for staging an update next to it. `$APPIMAGE` is often a
/// bare relative name (`Oxide.AppImage`), whose `parent()` is the empty path and cannot be used as
/// a staging directory; that means the current directory.
#[cfg_attr(
    not(target_os = "linux"),
    allow(dead_code, reason = "used by the Linux AppImage implementation")
)]
pub(crate) fn appimage_parent_dir(target: &Path) -> std::io::Result<&Path> {
    match target.parent() {
        Some(parent) if parent.as_os_str().is_empty() => Ok(Path::new(".")),
        Some(parent) => Ok(parent),
        None => Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "AppImage path has no parent directory",
        )),
    }
}

/// Resolves a possibly relative `$APPIMAGE` path against `cwd`, so a bare name like
/// `Oxide.AppImage` becomes an absolute path before it is cached, staged, or handed to the
/// after-exit relaunch helper (`exec "$@"` would otherwise resolve it against the helper's own
/// working directory, not Oxide's). An absolute path is kept as it is. When `cwd` is unknown, a
/// bare name (empty parent) gets an explicit `./` prefix; a relative path with a parent is kept.
#[cfg_attr(
    not(target_os = "linux"),
    allow(dead_code, reason = "used by the Linux AppImage implementation")
)]
pub(crate) fn resolve_appimage_path(
    path: std::path::PathBuf,
    cwd: Option<&Path>,
) -> std::path::PathBuf {
    if path.is_absolute() {
        return path;
    }
    match cwd {
        Some(cwd) => cwd.join(path),
        None if path
            .parent()
            .is_some_and(|parent| parent.as_os_str().is_empty()) =>
        {
            let mut prefixed = std::ffi::OsString::from("./");
            prefixed.push(path);
            std::path::PathBuf::from(prefixed)
        }
        None => path,
    }
}

/// Strips AppImage runtime environment variables from `command` when `is_appimage` is true.
#[cfg_attr(
    not(target_os = "linux"),
    allow(dead_code, reason = "used by the Linux AppImage implementation")
)]
pub(crate) fn strip_appimage_env(command: &mut std::process::Command, is_appimage: bool) {
    if is_appimage {
        for key in APPIMAGE_ENV_VARS {
            command.env_remove(key);
        }
    }
}

/// Prefers a bundle path captured before an atomic update swap over a live lookup that could
/// resolve to the moved/deleted backup bundle after replacement.
#[cfg_attr(
    not(target_os = "macos"),
    allow(dead_code, reason = "used by the macOS bundle relaunch implementation")
)]
pub(crate) fn resolve_relaunch_bundle(
    cached: Option<std::path::PathBuf>,
    live: Option<std::path::PathBuf>,
) -> Option<std::path::PathBuf> {
    cached.or(live)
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

/// Starts an OS-level external file drag session for `paths`, so other applications (browsers,
/// file managers, the desktop) can accept the dropped files.
///
/// - macOS: begins an AppKit dragging session from the key window's content view, with each path
///   as a `file://` URL on the drag pasteboard. Fails when there is no key window, no content
///   view, or no current event.
/// - Linux: fails with `Unsupported`. Starting an outgoing drag needs an XDND (X11) selection
///   transfer or a Wayland data-control session, neither of which the display server
///   integration exposes.
/// - Windows: fails with `Unsupported`. Starting an outgoing drag needs an OLE drag-and-drop
///   session (`DoDragDrop` with an `IDataObject` carrying `CF_HDROP`), which this platform
///   layer's COM bindings cannot construct.
///
/// Fails with `InvalidInput` when `paths` is empty.
pub fn start_external_file_drag(paths: &[std::path::PathBuf]) -> std::io::Result<()> {
    if paths.is_empty() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "cannot start an external file drag with no paths",
        ));
    }
    imp::start_external_file_drag(paths)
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

/// Takes an idle system sleep assertion (ADR-0034). To also keep the display on, call
/// [`prevent_idle_sleep_with_display`] with `true`.
///
/// It can wait on the system's power service, so call it off the UI thread.
pub fn prevent_idle_sleep() -> std::io::Result<IdleSleepAssertion> {
    imp::prevent_idle_sleep().map(|held| IdleSleepAssertion { _held: held })
}

/// Takes an idle system sleep assertion (ADR-0034), keeping the display awake as well when
/// `keep_display_on` is true. Dropping it lets the computer sleep again, and so does Oxide
/// ending, however it ends.
///
/// - macOS: an IOKit power assertion named after Oxide, which `pmset -g assertions` lists:
///   `PreventUserIdleSystemSleep`, or `PreventUserIdleDisplaySleep` when `keep_display_on`.
/// - Windows: `SetThreadExecutionState` with `ES_SYSTEM_REQUIRED`, plus `ES_DISPLAY_REQUIRED`
///   when `keep_display_on`, held by a thread of its own.
/// - Linux: a `systemd-inhibit` child that ends when its input does: `--what=sleep`, or
///   `--what=sleep:idle` when `keep_display_on`.
///
/// It can wait on the system's power service, so call it off the UI thread.
pub fn prevent_idle_sleep_with_display(
    keep_display_on: bool,
) -> std::io::Result<IdleSleepAssertion> {
    imp::prevent_idle_sleep_with_display(keep_display_on)
        .map(|held| IdleSleepAssertion { _held: held })
}

/// Applies platform-native window chrome and drag-and-drop integrations to open Oxide windows.
///
/// - macOS: attaches an empty unified-compact `NSToolbar` (`titlebarAppearsTransparent`,
///   hidden title) so AppKit keeps native Liquid Glass traffic lights, takes it off in full
///   screen, where it would cover Oxide's titlebar, and registers image / file-promise /
///   file-URL drop handling for screenshots and dragged images.
/// - Linux & Windows: no-op.
pub fn configure_hybrid_window() {
    imp::configure_hybrid_window();
}

static DROP_SENDERS: OnceLock<Mutex<Vec<crossbeam_channel::Sender<Vec<std::path::PathBuf>>>>> =
    OnceLock::new();

#[cfg_attr(
    not(target_os = "macos"),
    allow(dead_code, reason = "used by macOS native drop hooks")
)]
static DROP_SEQ: AtomicU64 = AtomicU64::new(1);

fn drop_senders() -> &'static Mutex<Vec<crossbeam_channel::Sender<Vec<std::path::PathBuf>>>> {
    DROP_SENDERS.get_or_init(|| Mutex::new(Vec::new()))
}

#[cfg_attr(
    not(target_os = "macos"),
    allow(dead_code, reason = "used by macOS native drop hooks")
)]
pub(crate) fn emit_dropped_paths(paths: &[std::path::PathBuf]) {
    if paths.is_empty() {
        return;
    }
    let mut guard = drop_senders().lock_recover();
    guard.retain(|tx| tx.send(paths.to_owned()).is_ok());
}

#[cfg_attr(
    not(target_os = "macos"),
    allow(dead_code, reason = "used by macOS native drop hooks")
)]
pub(crate) fn drops_dir() -> std::io::Result<std::path::PathBuf> {
    let dir = std::env::temp_dir().join("oxide-drops");
    crate::fs::create_private_dir_all(&dir)?;
    Ok(dir)
}

#[cfg_attr(
    not(target_os = "macos"),
    allow(dead_code, reason = "used by macOS native drop hooks")
)]
pub(crate) fn write_dropped_image_bytes(bytes: &[u8], ext: &str) -> Option<std::path::PathBuf> {
    let dir = drops_dir().ok()?;
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let seq = DROP_SEQ.fetch_add(1, Ordering::Relaxed);
    let path = dir.join(format!("dropped-image-{ts}-{seq}.{ext}"));
    let mut file = crate::fs::create_private_file(&path).ok()?;
    file.write_all(bytes).ok()?;
    file.sync_all().ok()?;
    Some(path)
}

/// Subscribes to file paths produced by OS-native drops that bypass GPUI's built-in file-path
/// drop type (such as macOS floating screenshot thumbnails, Preview/browser images, and file
/// promises).
pub fn subscribe_dropped_files() -> crossbeam_channel::Receiver<Vec<std::path::PathBuf>> {
    let (tx, rx) = crossbeam_channel::unbounded();
    drop_senders().lock_recover().push(tx);
    rx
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
    use super::{
        APPIMAGE_ENV_VARS, appimage_parent_dir, emit_dropped_paths, find_extracted_app_bundle,
        resolve_appimage_path, resolve_relaunch_bundle, start_external_file_drag,
        strip_appimage_env, subscribe_dropped_files, windows_update_args,
        write_dropped_image_bytes,
    };
    use std::path::{Path, PathBuf};

    #[test]
    fn appimage_env_vars_include_the_working_directory() {
        assert!(APPIMAGE_ENV_VARS.contains(&"OWD"));
    }

    #[test]
    fn appimage_parent_dir_falls_back_to_the_current_directory_for_a_bare_name() {
        assert_eq!(
            appimage_parent_dir(Path::new("Oxide.AppImage")).expect("parent dir"),
            Path::new(".")
        );
        assert_eq!(
            appimage_parent_dir(Path::new("/opt/Oxide.AppImage")).expect("parent dir"),
            Path::new("/opt")
        );
        assert_eq!(
            appimage_parent_dir(Path::new("/"))
                .expect_err("root has no parent")
                .kind(),
            std::io::ErrorKind::NotFound
        );
    }

    #[test]
    fn resolve_appimage_path_makes_a_relative_appimage_path_absolute() {
        let cwd = Path::new("/home/ada");
        // A bare name resolves against the working directory.
        assert_eq!(
            resolve_appimage_path(PathBuf::from("Oxide.AppImage"), Some(cwd)),
            PathBuf::from("/home/ada/Oxide.AppImage")
        );
        // A relative path with a parent resolves against it too.
        assert_eq!(
            resolve_appimage_path(PathBuf::from("bin/Oxide.AppImage"), Some(cwd)),
            PathBuf::from("/home/ada/bin/Oxide.AppImage")
        );
        // An absolute path is kept as it is, whatever the cwd.
        assert_eq!(
            resolve_appimage_path(PathBuf::from("/opt/Oxide.AppImage"), Some(cwd)),
            PathBuf::from("/opt/Oxide.AppImage")
        );
        assert_eq!(
            resolve_appimage_path(PathBuf::from("/opt/Oxide.AppImage"), None),
            PathBuf::from("/opt/Oxide.AppImage")
        );
        // Without a cwd a bare name still gets an unambiguous ./ prefix.
        assert_eq!(
            resolve_appimage_path(PathBuf::from("Oxide.AppImage"), None),
            PathBuf::from("./Oxide.AppImage")
        );
        // Without a cwd a path with a parent is kept as it is.
        assert_eq!(
            resolve_appimage_path(PathBuf::from("bin/Oxide.AppImage"), None),
            PathBuf::from("bin/Oxide.AppImage")
        );
    }

    #[test]
    fn find_extracted_app_bundle_skips_appledouble_files_and_non_directories() {
        let dir = tempfile::tempdir().expect("create temp dir");
        std::fs::write(dir.path().join("._Oxide.app"), b"appledouble")
            .expect("write AppleDouble file");
        std::fs::write(dir.path().join("fake.app"), b"plain file").expect("write fake .app file");
        std::fs::create_dir(dir.path().join("Oxide.app")).expect("create app bundle dir");

        assert_eq!(
            find_extracted_app_bundle(dir.path()).expect("find extracted bundle"),
            Some(dir.path().join("Oxide.app"))
        );
    }

    #[test]
    fn windows_update_args_use_passive_update_and_restart_only_when_requested() {
        assert_eq!(windows_update_args(false), &["/P", "/UPDATE"]);
        assert_eq!(windows_update_args(true), &["/P", "/UPDATE", "/R"]);
    }

    #[test]
    fn start_external_file_drag_rejects_empty_paths() {
        let err = start_external_file_drag(&[]).expect_err("empty paths must be rejected");
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidInput);
    }

    #[test]
    fn strip_appimage_env_removes_runtime_vars_only_for_appimage() {
        let mut plain = crate::command::os_command("true");
        strip_appimage_env(&mut plain, false);
        assert!(plain.get_envs().next().is_none());

        let mut appimage = crate::command::os_command("true");
        strip_appimage_env(&mut appimage, true);
        let removed: Vec<&std::ffi::OsStr> = appimage
            .get_envs()
            .filter_map(|(key, val)| val.is_none().then_some(key))
            .collect();
        for expected in APPIMAGE_ENV_VARS {
            assert!(
                removed.iter().any(|k| *k == std::ffi::OsStr::new(expected)),
                "expected {expected} to be removed"
            );
        }
    }

    #[test]
    fn resolve_relaunch_bundle_prefers_pre_swap_cached_path() {
        let cached = PathBuf::from("/Applications/Oxide.app");
        let moved = PathBuf::from("/Applications/.oxide-update-123/previous.app");
        assert_eq!(
            resolve_relaunch_bundle(Some(cached.clone()), Some(moved)),
            Some(cached)
        );
        let live = PathBuf::from("/Applications/Oxide.app");
        assert_eq!(
            resolve_relaunch_bundle(None, Some(live.clone())),
            Some(live)
        );
        assert_eq!(resolve_relaunch_bundle(None, None), None);
    }

    #[test]
    fn emit_dropped_paths_delivers_to_live_subscribers_and_ignores_empty() {
        let rx1 = subscribe_dropped_files();
        let rx2 = subscribe_dropped_files();
        drop(rx2);

        emit_dropped_paths(&[]);
        assert!(matches!(
            rx1.try_recv(),
            Err(crossbeam_channel::TryRecvError::Empty)
        ));

        let expected = vec![PathBuf::from("/tmp/example.png")];
        emit_dropped_paths(&expected);
        assert_eq!(rx1.try_recv(), Ok(expected));
    }

    #[test]
    fn write_dropped_image_bytes_creates_private_temp_file() {
        let bytes = b"\x89PNG\r\n\x1a\ntest";
        let path = write_dropped_image_bytes(bytes, "png").expect("write dropped image");
        assert!(path.starts_with(std::env::temp_dir().join("oxide-drops")));
        assert_eq!(path.extension().and_then(|e| e.to_str()), Some("png"));
        assert_eq!(std::fs::read(&path).expect("read image"), bytes);
        assert!(std::fs::remove_file(&path).is_ok());
    }
}
