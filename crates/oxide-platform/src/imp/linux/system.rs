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
    let is_appimage =
        std::env::var_os("APPIMAGE").is_some() || std::env::var_os("APPDIR").is_some();
    crate::system::strip_appimage_env(command, is_appimage);
}

fn spawn_detached_reaped(label: &'static str, mut command: std::process::Command) {
    command
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    let spawned =
        std::thread::Builder::new()
            .name("oxide-open".into())
            .spawn(move || match command.spawn() {
                Ok(mut child) => {
                    diag::best_effort(label, child.wait());
                }
                Err(err) => diag::best_effort::<(), _>(label, Err(err)),
            });
    diag::best_effort(label, spawned);
}

/// A running `systemd-inhibit`, which holds the lock for as long as its child runs. The child is
/// `cat` on a pipe from Oxide: closing the pipe ends both, and the OS closes it when Oxide ends.
pub struct IdleSleepAssertion(std::process::Child);

pub fn idle_sleep_preventable() -> bool {
    let tool = crate::command::os_tool("systemd-inhibit");
    let path = std::env::var_os("PATH").unwrap_or_default();
    Path::new("/run/systemd/system").is_dir()
        && crate::command::find_in(&path, tool.as_os_str(), None).is_some()
}

/// The `--what` argument for `systemd-inhibit`: `sleep:idle` also keeps the display awake.
fn inhibit_what(keep_display_on: bool) -> &'static str {
    if keep_display_on {
        "--what=sleep:idle"
    } else {
        "--what=sleep"
    }
}

pub fn prevent_idle_sleep_with_display(
    keep_display_on: bool,
) -> std::io::Result<IdleSleepAssertion> {
    let mut command = crate::command::os_command("systemd-inhibit");
    command
        .args([
            inhibit_what(keep_display_on),
            "--who=Oxide",
            "--why=Oxygen is on",
            "--mode=block",
            "/bin/cat",
        ])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null());
    clear_appimage_env(&mut command);
    let mut held = IdleSleepAssertion(command.spawn()?);
    // `cat` starts only once the lock is taken, so its echo says it is held.
    let echoed = match (held.0.stdin.as_mut(), held.0.stdout.as_mut()) {
        (Some(input), Some(output)) => input
            .write_all(b"\n")
            .and_then(|()| std::io::Read::read_exact(output, &mut [0])),
        _ => Err(std::io::Error::other("systemd-inhibit has no pipes")),
    };
    echoed.map(|()| held)
}

pub fn prevent_idle_sleep() -> std::io::Result<IdleSleepAssertion> {
    prevent_idle_sleep_with_display(false)
}

impl Drop for IdleSleepAssertion {
    fn drop(&mut self) {
        drop(self.0.stdin.take());
        diag::best_effort("wait for systemd-inhibit", self.0.wait());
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
        crate::posix::process::spawn_after_exit_with_env(
            std::process::id(),
            &target,
            &[],
            crate::system::APPIMAGE_ENV_VARS,
        )?;
    }
    Ok(())
}

pub fn relaunch_current_app() -> std::io::Result<()> {
    let is_appimage =
        std::env::var_os("APPIMAGE").is_some() || std::env::var_os("APPDIR").is_some();
    let target = match appimage_path() {
        Some(path) => path,
        None => std::env::current_exe()?,
    };
    let env_remove = if is_appimage {
        crate::system::APPIMAGE_ENV_VARS
    } else {
        &[]
    };
    crate::posix::process::spawn_after_exit_with_env(std::process::id(), &target, &[], env_remove)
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

/// Starts an external file drag for `paths` (see [`crate::system::start_external_file_drag`]).
///
/// Linux has no outgoing drag session available: starting one needs an XDND selection transfer
/// on X11 (drag messages sent over the X server selection protocol) or a Wayland
/// `data_device`/`data_control` session offered by the compositor, and neither the X11 nor the
/// Wayland integration GPUI uses exposes drag-out. Writing a `text/uri-list` to the clipboard
/// with `wl-copy`/`xclip` is not a drag session either, so this returns an honest error rather
/// than pretending the drag started.
pub fn start_external_file_drag(_paths: &[std::path::PathBuf]) -> std::io::Result<()> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "starting an external file drag on Linux requires an XDND (X11) or Wayland \
         data-control drag session, which is not available",
    ))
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

/// Linux does not flash a global macOS-style menu bar.
pub fn flash_menu_bar_title(_title: &str) {}

#[cfg(test)]
mod tests {
    use super::inhibit_what;

    #[test]
    fn inhibit_what_asks_for_idle_sleep_only_when_the_display_is_not_kept() {
        assert_eq!(inhibit_what(false), "--what=sleep");
        assert_eq!(inhibit_what(true), "--what=sleep:idle");
    }
}
