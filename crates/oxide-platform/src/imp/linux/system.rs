//! Native system integration on Linux: `xdg-open`. Linux has no Dock icon.

use crate::diag;
use crate::system::DetectedBundle;
use std::io::Write as _;
use std::path::Path;
use std::sync::OnceLock;

/// The AppImage path captured before an update swap, so relaunching never loses it.
static CACHED_APPIMAGE_PATH: OnceLock<std::path::PathBuf> = OnceLock::new();

/// The AppImage path, resolved against the working directory so a bare `$APPIMAGE` name is
/// absolute before it is cached, staged next to the install, or handed to the after-exit relaunch.
fn appimage_path() -> Option<std::path::PathBuf> {
    let raw = std::env::var_os("APPIMAGE").filter(|value| !value.is_empty())?;
    let cwd = std::env::current_dir().ok();
    Some(crate::system::resolve_appimage_path(
        std::path::PathBuf::from(raw),
        cwd.as_deref(),
    ))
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
    // Capture the AppImage path before replacing it so a later `relaunch_current_app()` never
    // resolves a moved or replaced file.
    let _cached = CACHED_APPIMAGE_PATH.get_or_init(|| target.clone());
    let parent = crate::system::appimage_parent_dir(&target)?;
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
    let target = match crate::system::resolve_relaunch_bundle(
        CACHED_APPIMAGE_PATH.get().cloned(),
        appimage_path(),
    ) {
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

/// Encodes `paths` as an RFC 2483 `text/uri-list` payload (`file://...` URIs separated by CRLF
/// with a trailing CRLF), percent-encoding bytes that are not unreserved URI path characters.
fn encode_uri_list(paths: &[std::path::PathBuf]) -> String {
    let mut out = String::new();
    for path in paths {
        out.push_str("file://");
        for byte in path.as_os_str().as_encoded_bytes() {
            let unreserved = byte.is_ascii_alphanumeric()
                || matches!(byte, b'-' | b'_' | b'.' | b'~' | b'/' | b':');
            if unreserved {
                out.push(*byte as char);
            } else {
                out.push_str(&format!("%{byte:02X}"));
            }
        }
        out.push_str("\r\n");
    }
    out
}

/// Starts an external file drag for `paths` (see [`crate::system::start_external_file_drag`]).
///
/// Uses X11 XDND via `x11rb` when `DISPLAY` is set (works on X11 and XWayland). On a pure
/// Wayland session without XWayland, returns an honest `Unsupported` error rather than
/// pretending the drag started.
pub fn start_external_file_drag(paths: &[std::path::PathBuf]) -> std::io::Result<()> {
    use std::time::{Duration, Instant};
    use x11rb::connection::Connection as _;
    use x11rb::protocol::Event;
    use x11rb::protocol::xproto::{
        Atom, AtomEnum, ClientMessageData, ClientMessageEvent, ConnectionExt as _, CreateWindowAux,
        EventMask, GrabMode, GrabStatus, PropMode, SelectionNotifyEvent, Window, WindowClass,
    };

    if std::env::var_os("DISPLAY").is_none_or(|d| d.is_empty()) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "starting an external file drag on Linux requires DISPLAY (X11/XWayland) for XDND",
        ));
    }

    let (conn, screen_num) = x11rb::connect(None).map_err(|err| {
        std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            format!("could not connect to X11 display for XDND drag: {err}"),
        )
    })?;
    let screen = &conn.setup().roots[screen_num];
    let root = screen.root;

    let intern = |name: &[u8]| -> std::io::Result<Atom> {
        conn.intern_atom(false, name)
            .map_err(|e| std::io::Error::other(format!("X11 intern_atom failed: {e}")))?
            .reply()
            .map(|r| r.atom)
            .map_err(|e| std::io::Error::other(format!("X11 intern_atom reply failed: {e}")))
    };

    let xdnd_selection = intern(b"XdndSelection")?;
    let xdnd_aware = intern(b"XdndAware")?;
    let xdnd_enter = intern(b"XdndEnter")?;
    let xdnd_position = intern(b"XdndPosition")?;
    let xdnd_drop = intern(b"XdndDrop")?;
    let xdnd_leave = intern(b"XdndLeave")?;
    let xdnd_action_copy = intern(b"XdndActionCopy")?;
    let uri_list_atom = intern(b"text/uri-list")?;

    let src_win: Window = conn
        .generate_id()
        .map_err(|e| std::io::Error::other(format!("X11 generate_id failed: {e}")))?;
    conn.create_window(
        x11rb::COPY_DEPTH_FROM_PARENT,
        src_win,
        root,
        0,
        0,
        1,
        1,
        0,
        WindowClass::INPUT_ONLY,
        x11rb::COPY_FROM_PARENT,
        &CreateWindowAux::new(),
    )
    .map_err(|e| std::io::Error::other(format!("X11 create_window failed: {e}")))?;

    let payload = encode_uri_list(paths);
    drop(conn.set_selection_owner(src_win, xdnd_selection, x11rb::CURRENT_TIME));
    let grab = conn
        .grab_pointer(
            false,
            root,
            EventMask::BUTTON_RELEASE | EventMask::POINTER_MOTION | EventMask::KEY_PRESS,
            GrabMode::ASYNC,
            GrabMode::ASYNC,
            x11rb::NONE,
            x11rb::NONE,
            x11rb::CURRENT_TIME,
        )
        .map_err(|e| std::io::Error::other(format!("X11 grab_pointer failed: {e}")))?
        .reply()
        .map_err(|e| std::io::Error::other(format!("X11 grab_pointer reply failed: {e}")))?;
    if grab.status != GrabStatus::SUCCESS {
        drop(conn.destroy_window(src_win));
        drop(conn.flush());
        return Err(std::io::Error::other(
            "X11 pointer grab refused for XDND drag",
        ));
    }
    drop(conn.flush());

    let send_client_msg = |target: Window, msg_type: Atom, data: [u32; 5]| {
        let event = ClientMessageEvent {
            response_type: x11rb::protocol::xproto::CLIENT_MESSAGE_EVENT,
            format: 32,
            sequence: 0,
            window: target,
            type_: msg_type,
            data: ClientMessageData::from(data),
        };
        drop(conn.send_event(false, target, EventMask::NO_EVENT, event));
        drop(conn.flush());
    };

    let find_xdnd_target = |root_x: i16, root_y: i16| -> Option<(Window, u32)> {
        let mut current = root;
        for _ in 0..32 {
            let reply = conn
                .translate_coordinates(root, current, root_x, root_y)
                .ok()?
                .reply()
                .ok()?;
            let child = reply.child;
            if child == x11rb::NONE || child == src_win {
                break;
            }
            if let Ok(cookie) = conn.get_property(false, child, xdnd_aware, AtomEnum::ATOM, 0, 1)
                && let Ok(prop) = cookie.reply()
                && let Some(ver) = prop.value32().and_then(|mut it| it.next())
                && ver > 0
            {
                return Some((child, ver.min(5)));
            }
            current = child;
        }
        None
    };

    let mut current_target: Option<(Window, u32)> = None;
    let mut dropped = false;
    let mut deadline = Instant::now() + Duration::from_secs(30);

    while Instant::now() < deadline {
        let Some(event) = conn.poll_for_event().ok().flatten() else {
            std::thread::sleep(Duration::from_millis(8));
            continue;
        };
        match event {
            Event::MotionNotify(ev) => {
                if dropped {
                    continue;
                }
                let next = find_xdnd_target(ev.root_x, ev.root_y);
                if next.map(|(w, _)| w) != current_target.map(|(w, _)| w) {
                    if let Some((old_win, _)) = current_target.take() {
                        send_client_msg(old_win, xdnd_leave, [src_win, 0, 0, 0, 0]);
                    }
                    if let Some((new_win, ver)) = next {
                        send_client_msg(
                            new_win,
                            xdnd_enter,
                            [src_win, ver << 24, uri_list_atom, 0, 0],
                        );
                        current_target = Some((new_win, ver));
                    }
                }
                if let Some((target, _)) = current_target {
                    let coords = ((ev.root_x as u16 as u32) << 16) | (ev.root_y as u16 as u32);
                    send_client_msg(
                        target,
                        xdnd_position,
                        [src_win, 0, coords, ev.time, xdnd_action_copy],
                    );
                }
            }
            Event::ButtonRelease(ev) => {
                if dropped {
                    continue;
                }
                drop(conn.ungrab_pointer(x11rb::CURRENT_TIME));
                drop(conn.flush());
                if let Some((target, _)) = current_target {
                    send_client_msg(target, xdnd_drop, [src_win, 0, ev.time, 0, 0]);
                    dropped = true;
                    deadline = Instant::now() + Duration::from_secs(2);
                } else {
                    break;
                }
            }
            Event::SelectionRequest(req) => {
                let property = if req.property == x11rb::NONE {
                    req.target
                } else {
                    req.property
                };
                let delivered_prop =
                    if req.selection == xdnd_selection && req.target == uri_list_atom {
                        drop(conn.change_property(
                            PropMode::REPLACE,
                            req.requestor,
                            property,
                            uri_list_atom,
                            8,
                            payload.len() as u32,
                            payload.as_bytes(),
                        ));
                        property
                    } else {
                        x11rb::NONE
                    };
                let notify = SelectionNotifyEvent {
                    response_type: x11rb::protocol::xproto::SELECTION_NOTIFY_EVENT,
                    sequence: 0,
                    time: req.time,
                    requestor: req.requestor,
                    selection: req.selection,
                    target: req.target,
                    property: delivered_prop,
                };
                drop(conn.send_event(false, req.requestor, EventMask::NO_EVENT, notify));
                drop(conn.flush());
            }
            Event::ClientMessage(msg) if msg.type_ == xdnd_action_copy || dropped => {
                // Target finished reading selection; stop looping on XdndFinished.
                if let Ok(finished) = intern(b"XdndFinished")
                    && msg.type_ == finished
                {
                    break;
                }
            }
            Event::KeyPress(_) if !dropped => {
                if let Some((old_win, _)) = current_target.take() {
                    send_client_msg(old_win, xdnd_leave, [src_win, 0, 0, 0, 0]);
                }
                break;
            }
            _ => {}
        }
    }

    drop(conn.ungrab_pointer(x11rb::CURRENT_TIME));
    drop(conn.destroy_window(src_win));
    drop(conn.flush());
    Ok(())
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
    use super::{encode_uri_list, inhibit_what};
    use std::path::PathBuf;

    #[test]
    fn inhibit_what_adds_idle_when_keeping_the_display_on() {
        assert_eq!(inhibit_what(false), "--what=sleep");
        assert_eq!(inhibit_what(true), "--what=sleep:idle");
    }

    #[test]
    fn encode_uri_list_percent_encodes_spaces_and_separates_with_crlf() {
        let paths = vec![
            PathBuf::from("/tmp/hello world.txt"),
            PathBuf::from("/tmp/a#b%c.rs"),
        ];
        assert_eq!(
            encode_uri_list(&paths),
            "file:///tmp/hello%20world.txt\r\nfile:///tmp/a%23b%25c.rs\r\n"
        );
    }
}
