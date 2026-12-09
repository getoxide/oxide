//! Native system integration on Linux: `xdg-open`. Linux has no Dock icon.

use crate::diag;
use crate::system::DetectedBundle;
use std::io::Write as _;
use std::path::Path;

fn appimage_path() -> Option<std::path::PathBuf> {
    std::env::var_os("APPIMAGE")
        .filter(|value| !value.is_empty())
        .map(std::path::PathBuf::from)
}

fn clear_appimage_env(command: &mut std::process::Command) {
    if std::env::var_os("APPIMAGE").is_some() || std::env::var_os("APPDIR").is_some() {
        command
            .env_remove("APPIMAGE")
            .env_remove("APPDIR")
            .env_remove("LD_LIBRARY_PATH")
            .env_remove("ARGV0");
    }
}

fn spawn_detached_reaped(label: &'static str, mut command: std::process::Command) {
    command
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    match command.spawn() {
        Ok(mut child) => {
            std::thread::spawn(move || {
                diag::best_effort(label, child.wait());
            });
        }
        Err(err) => diag::best_effort::<(), _>(label, Err(err)),
    }
}

pub fn detected_bundle_kind() -> Option<DetectedBundle> {
    if appimage_path().is_some() {
        return Some(DetectedBundle::AppImage);
    }
    let exe = std::env::current_exe().ok()?;
    if !exe.starts_with("/usr/bin") {
        return None;
    }
    if Path::new("/usr/share/oxide/repository/oxide-repository.gpg").exists()
        || Path::new("/var/lib/dpkg/info/oxide.list").exists()
    {
        return Some(DetectedBundle::Deb);
    }
    if Path::new("/etc/yum.repos.d/oxide.repo").exists() || Path::new("/var/lib/rpm").exists() {
        return Some(DetectedBundle::Rpm);
    }
    None
}

pub fn install_update_package(payload: &[u8], relaunch: bool) -> std::io::Result<()> {
    let target = appimage_path().ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "in-app updates are only supported for AppImage builds on Linux",
        )
    })?;
    let parent = target.parent().ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "AppImage path has no parent directory",
        )
    })?;
    let mut temp = tempfile::Builder::new()
        .prefix(".oxide-update-")
        .tempfile_in(parent)?;
    temp.write_all(payload)?;
    temp.as_file().sync_all()?;
    crate::fs::make_executable(temp.path())?;
    temp.persist(&target).map_err(|err| err.error)?;
    if relaunch {
        crate::posix::process::spawn_after_exit(std::process::id(), &target, &[])?;
    }
    Ok(())
}

pub fn relaunch_current_app() -> std::io::Result<()> {
    let target = match appimage_path() {
        Some(path) => path,
        None => std::env::current_exe()?,
    };
    crate::posix::process::spawn_after_exit(std::process::id(), &target, &[])
}

/// `xdg-open`.
pub fn open_url(url: &str) {
    let mut cmd = crate::command::os_command("xdg-open");
    clear_appimage_env(&mut cmd);
    cmd.arg(url);
    spawn_detached_reaped("xdg-open", cmd);
}

/// There is no one file manager on Linux.
pub fn file_manager_name() -> &'static str {
    "File Manager"
}

/// Opens the file manager at `path`, or at the folder of a file: `xdg-open` on a file would
/// launch its application instead.
pub fn reveal_in_file_manager(path: &Path) {
    let folder = if path.is_dir() {
        path
    } else {
        match path.parent() {
            Some(parent) if !parent.as_os_str().is_empty() => parent,
            _ => Path::new("."),
        }
    };
    let mut cmd = crate::command::os_command("xdg-open");
    clear_appimage_env(&mut cmd);
    cmd.arg(folder);
    spawn_detached_reaped("xdg-open", cmd);
}

/// Linux shows no Dock icon.
pub fn set_dev_dock_icon(_png: &[u8]) {}

/// Returns a sorted, deduplicated list of installed font family names via `fc-list`.
pub fn system_fonts() -> Vec<String> {
    let mut command = crate::command::os_command("fc-list");
    command.args([":", "family"]);
    crate::fonts::run_bounded_font_command(command, |lines| {
        let mut families = Vec::new();
        for line in lines {
            for part in line.split(',') {
                families.push(part.to_string());
            }
        }
        families
    })
}

/// Distributions put LLVM on the `PATH`.
pub fn llvm_dirs() -> Vec<std::path::PathBuf> {
    Vec::new()
}

/// Linux uses GPUI's client/server decorations directly.
pub fn configure_hybrid_window() {}

/// Linux delivers external file drops directly through GPUI.
pub fn subscribe_dropped_files() -> crossbeam_channel::Receiver<Vec<std::path::PathBuf>> {
    let (_tx, rx) = crossbeam_channel::bounded(0);
    rx
}

/// Linux does not flash a global macOS-style menu bar.
pub fn flash_menu_bar_title(_title: &str) {}
