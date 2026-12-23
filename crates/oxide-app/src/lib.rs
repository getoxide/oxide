//! The Oxide desktop app's shell (ADR-0036).
//!
//! # Owns
//!
//! Start-up, the main window and its placement, the workspace that composes the Terminals, the Code
//! workspace, the Surfaces, Settings and the Footer ([`workspace`]), the command palette and the
//! platform window chrome ([`platform_ui`]).
//!
//! # Does not own
//!
//! Any capability's state, rules or views, except the Terminals sidebar (`workspace/shell/sidebar.rs`: row drawing, drag and keyboard reorder), which still lives in the shell and which a follow-up moves into `oxide-terminal-ui`:
//! those are in the capability crates (`oxide-terminal-ui`,
//! `oxide-code-ui`, `oxide-github-ui`, `oxide-settings-ui`, `oxide-footer-ui`). The theme, assets,
//! Core bridge, UI storage, shortcuts and generic widgets are `oxide-ui`'s.
//!
//! # Entry points
//!
//! [`run`] launches the app; [`init_app`] sets up the foundation and the capabilities.

pub mod platform_ui;
pub mod shared;
mod system;
pub mod workspace;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use gpui_kit::component::TitleBar;
use gpui_kit::{
    App, AppContext as _, DisplayId, TitlebarOptions, WindowBackgroundAppearance, WindowBounds,
    WindowDecorations, WindowOptions,
};
use oxide_core::{Core, diag};
use oxide_platform::log;

use crate::system::HostSystem;
use crate::workspace::shell::WorkspaceShell;
use crate::workspace::window_state::{self, SavedWindow};
use oxide_ui::assets::OxideAssets;
use oxide_ui::bridge::CoreGlobal;
use oxide_ui::storage::UiStorage;

/// The folder an installed Oxide keeps its data in.
const INSTALLED_HOME: &str = ".oxide";
/// The folder a development build keeps its data in, so it never touches the installed Oxide's.
const DEVELOPMENT_HOME: &str = ".oxide-dev";

/// The Dock icon of a macOS development build.
const DEV_DOCK_ICON_PNG: &[u8] = include_bytes!("../icons-dev/128x128@2x.png");

/// Ready line printed to stdout when `OXIDE_STARTUP_CHECK=1` opens the first window.
pub const STARTUP_READY_LINE: &str = "OXIDE_STARTUP_READY";

/// Returns whether an `OXIDE_STARTUP_CHECK` value enables startup-check mode.
///
/// Honoured in both debug and release builds (ADR-0016) because its only effect is to quit
/// through the normal quit path after opening the first window.
fn is_startup_check_value(value: Option<&std::ffi::OsStr>) -> bool {
    value == Some(std::ffi::OsStr::new("1"))
}

fn startup_check_enabled() -> bool {
    is_startup_check_value(std::env::var_os("OXIDE_STARTUP_CHECK").as_deref())
}

/// Schedules the startup-check ready callback and normal quit on the GPUI event loop.
///
/// When `enabled` is `false`, does nothing and leaves normal app behavior untouched.
pub fn schedule_startup_check(enabled: bool, cx: &mut App, on_ready: impl FnOnce() + 'static) {
    if !enabled {
        return;
    }
    cx.defer(move |cx| {
        on_ready();
        cx.quit();
    });
}

/// Debug builds only: `OXIDE_HOME` names the data folder for one run. This module does not exist
/// in a release build, and `tests/home_override_is_debug_only.rs` keeps it that way (ADR-0016).
#[cfg(debug_assertions)]
mod debug_home_override {
    pub(super) fn read() -> Option<std::ffi::OsString> {
        std::env::var_os("OXIDE_HOME")
    }
}

#[cfg(debug_assertions)]
fn home_override() -> Option<std::ffi::OsString> {
    debug_home_override::read()
}

#[cfg(not(debug_assertions))]
fn home_override() -> Option<std::ffi::OsString> {
    None
}

fn oxide_home_dir() -> PathBuf {
    let base = if cfg!(windows) {
        std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME"))
    } else {
        std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"))
    }
    .map(PathBuf::from)
    .unwrap_or_else(std::env::temp_dir);
    resolve_home(&base, cfg!(debug_assertions), home_override())
}

/// Where Oxide keeps its data. A release build always uses `~/.oxide` and ignores the override
/// (ADR-0016); a development build (`development`) uses `~/.oxide-dev`, or the folder in
/// `OXIDE_HOME` when it is usable as one (see [`usable_home_override`]).
fn resolve_home(
    user_home: &Path,
    development: bool,
    home_override: Option<std::ffi::OsString>,
) -> PathBuf {
    if !development {
        return user_home.join(INSTALLED_HOME);
    }
    let installed = user_home.join(INSTALLED_HOME);
    home_override
        .map(PathBuf::from)
        .filter(|path| usable_home_override(path) && !same_folder(path, &installed))
        .unwrap_or_else(|| user_home.join(DEVELOPMENT_HOME))
}

/// Whether two paths name one folder, through links too when both exist.
fn same_folder(a: &Path, b: &Path) -> bool {
    a == b
        || matches!(
            (std::fs::canonicalize(a), std::fs::canonicalize(b)),
            (Ok(a), Ok(b)) if a == b
        )
}

/// Opening a home makes the whole folder private to the user, so an override must not name a
/// folder holding anything but Oxide's data (a typo such as `OXIDE_HOME=$HOME`): it must be
/// absolute (a relative one would depend on where the build started) and missing, empty, or an
/// Oxide data folder already.
fn usable_home_override(path: &Path) -> bool {
    if !path.is_absolute() {
        return false;
    }
    match std::fs::read_dir(path) {
        Ok(mut entries) => entries.next().is_none() || path.join("oxide.db").is_file(),
        Err(error) => error.kind() == std::io::ErrorKind::NotFound,
    }
}

/// Initializes the UI foundation, then what the capabilities add to it.
pub fn init_app(core: &Arc<Core>, storage: UiStorage, cx: &mut App) {
    oxide_ui::init(core, storage, workspace::shell::quit_for_restart, cx);
    oxide_code_ui::init(cx);
    oxide_github_ui::init(cx);
}

/// Builds the [`WindowOptions`] for the main Oxide window across macOS, Windows, and Linux,
/// opening it with `window_bounds` on `display_id` (see [`main_window_placement`]).
///
/// Uses `WindowBackgroundAppearance::Opaque` rather than `Blurred`/`Transparent` so macOS
/// `CAMetalLayer` keeps direct-to-display scanout for 120Hz ProMotion and avoids contrast loss.
pub fn main_window_options(
    window_bounds: WindowBounds,
    display_id: Option<DisplayId>,
) -> WindowOptions {
    let base = TitleBar::window_options();
    let titlebar = Some(TitlebarOptions {
        title: Some("Oxide".into()),
        appears_transparent: true,
        // AppKit owns native traffic light placement inside the unified-compact toolbar
        // so macOS 26/27 renders standard Liquid Glass window controls and transitions.
        traffic_light_position: None,
    });
    let window_decorations = if cfg!(target_os = "macos") || cfg!(target_os = "windows") {
        None
    } else {
        // Explicit `Client` decorations enable CSD shadows, corner radii, resize hit zones, and
        // `TitleBar` controls on X11 and SSD-capable Wayland compositors (KDE/Sway/Hyprland).
        Some(WindowDecorations::Client)
    };

    WindowOptions {
        window_bounds: Some(window_bounds),
        display_id,
        window_min_size: Some(window_state::min_size()),
        titlebar,
        window_decorations,
        window_background: WindowBackgroundAppearance::Opaque,
        app_id: Some("com.getoxide.oxide".to_string()),
        ..base
    }
}

/// Where the main window opens: as it was when last saved, or maximized on the primary display
/// on a first launch or when its saved display is gone.
pub fn main_window_placement(cx: &App) -> (WindowBounds, Option<DisplayId>) {
    let saved: Option<SavedWindow> = CoreGlobal::read(cx)
        .storage
        .read(oxide_ui::storage::keys::WINDOW);
    let saved_display = saved
        .as_ref()
        .and_then(|s| s.display.as_deref())
        .and_then(|uuid| {
            cx.displays()
                .into_iter()
                .find(|d| d.uuid().is_ok_and(|u| u.to_string() == uuid))
        });
    // A placement saved without a display UUID belongs to the primary display.
    let on_saved_display =
        saved_display.is_some() || saved.as_ref().is_some_and(|s| s.display.is_none());
    let display = saved_display.or_else(|| cx.primary_display());
    let bounds = window_state::initial_bounds(
        saved.as_ref(),
        display.as_ref().map(|d| window_state::area(d.as_ref())),
        on_saved_display,
    );
    (bounds, display.map(|d| d.id()))
}

/// Launches the Oxide desktop application.
pub fn run() {
    // Inherit the login shell's PATH on macOS before spawning any worker threads (ADR-0022).
    oxide_platform::env::inherit_login_shell_path();

    let startup_check = startup_check_enabled();
    let home = oxide_home_dir();
    diag::best_effort(
        "initialize the file log",
        log::init(&home.join("logs"), env!("CARGO_PKG_VERSION"), &home),
    );
    log::install_panic_hook();
    log::info(
        "app",
        &format!(
            "Oxide {} starting ({} {}, {} build)",
            env!("CARGO_PKG_VERSION"),
            std::env::consts::OS,
            std::env::consts::ARCH,
            if cfg!(debug_assertions) {
                "debug"
            } else {
                "release"
            },
        ),
    );
    let core = match Core::open(&home) {
        Ok(core) => Arc::new(core),
        Err(err) => {
            log::error("app", &format!("the core failed to open: {err}"));
            diag::best_effort("open oxide core", Err::<(), _>(err));
            log::shutdown();
            if startup_check {
                std::process::exit(1);
            }
            return;
        }
    };
    core.set_system(Arc::new(HostSystem));
    let storage = UiStorage::open(&home);

    let core_for_run = Arc::clone(&core);
    gpui_kit::application()
        .with_assets(OxideAssets)
        .run(move |cx| {
            // After GPUI registers its NSApplication subclass: calling
            // `sharedApplication` earlier creates a plain NSApplication and GPUI panics.
            if cfg!(debug_assertions) {
                oxide_platform::system::set_dev_dock_icon(DEV_DOCK_ICON_PNG);
            }

            init_app(&core_for_run, storage, cx);

            let core_on_quit = Arc::clone(&core_for_run);
            cx.on_app_quit(move |cx| {
                CoreGlobal::read(cx).storage.flush_sync();
                log::info("app", "clean shutdown requested");
                core_on_quit.quit();
                let restart = core_on_quit.take_update_restart_request();
                core_on_quit.run_staged_update_install();
                // Windows relaunches through its installer; elsewhere Oxide reopens itself once
                // this process is gone, so the Dock shows a single icon.
                if restart && !cfg!(windows) {
                    diag::best_effort(
                        "relaunch app",
                        oxide_platform::system::relaunch_current_app(),
                    );
                }
                log::shutdown();
                async {}
            })
            .detach();

            let (window_bounds, display_id) = main_window_placement(cx);
            let options = main_window_options(window_bounds, display_id);
            let open_task = gpui_kit::open_window(options, cx, |window, cx| {
                cx.new(|cx| WorkspaceShell::new(window, cx))
            });
            cx.spawn(async move |cx| {
                let window_result = open_task.await;
                cx.update(|cx| {
                    if window_result.is_ok() {
                        oxide_platform::system::configure_hybrid_window();
                    }
                    match &window_result {
                        Ok(_) => log::info("window", "the main window opened"),
                        Err(err) => log::error(
                            "window",
                            &format!("the main window failed to open: {err:#}"),
                        ),
                    }
                    if startup_check {
                        match window_result {
                            Ok(_) => {
                                schedule_startup_check(true, cx, || {
                                    use std::io::Write as _;
                                    println!("{STARTUP_READY_LINE}");
                                    diag::best_effort(
                                        "flush startup ready line",
                                        std::io::stdout().flush(),
                                    );
                                });
                            }
                            Err(err) => {
                                eprintln!(
                                    "oxide startup check failed to open main window: {err:#}"
                                );
                                log::shutdown();
                                std::process::exit(1);
                            }
                        }
                    } else {
                        diag::best_effort("open main window", window_result);
                    }
                });
            })
            .detach();
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_release_build_uses_the_installed_home_and_ignores_the_override() {
        let user = Path::new("/home/me");
        let other = Some(std::env::temp_dir().into_os_string());
        assert_eq!(resolve_home(user, false, None), user.join(".oxide"));
        assert_eq!(resolve_home(user, false, other), user.join(".oxide"));
    }

    #[test]
    fn a_development_build_has_its_own_home_or_a_usable_override() {
        let user = Path::new("/home/me");
        let dev = user.join(".oxide-dev");
        assert_eq!(resolve_home(user, true, None), dev);
        let dir = tempfile::tempdir().expect("temp dir");
        let choose = |path: &Path| resolve_home(user, true, Some(path.as_os_str().to_owned()));

        let missing = dir.path().join("first-launch");
        assert_eq!(choose(&missing), missing, "a folder still to create");
        let empty = dir.path().join("empty");
        std::fs::create_dir(&empty).expect("dir");
        assert_eq!(choose(&empty), empty, "an empty folder");
        let copy = dir.path().join("user-state");
        std::fs::create_dir(&copy).expect("dir");
        std::fs::write(copy.join("oxide.db"), b"").expect("db");
        assert_eq!(choose(&copy), copy, "a copy of someone's Oxide data");

        let unrelated = dir.path().join("documents");
        std::fs::create_dir(&unrelated).expect("dir");
        std::fs::write(unrelated.join("notes.txt"), b"mine").expect("file");
        assert_eq!(
            choose(&unrelated),
            dev,
            "a folder of other files stays untouched"
        );
        let installed_user = dir.path().join("me");
        let installed = installed_user.join(".oxide");
        std::fs::create_dir_all(&installed).expect("dir");
        std::fs::write(installed.join("oxide.db"), b"").expect("db");
        assert_eq!(
            resolve_home(&installed_user, true, Some(installed.into_os_string())),
            installed_user.join(".oxide-dev"),
            "the installed Oxide's own folder is never a development home"
        );
        for bad in ["", "relative/dir"] {
            assert_eq!(choose(Path::new(bad)), dev, "{bad:?}");
        }
    }

    #[test]
    fn main_window_options_configure_platform_titlebar_and_decorations() {
        let bounds = WindowBounds::Maximized(gpui_kit::Bounds::default());
        let opts = main_window_options(bounds, None);
        assert_eq!(opts.window_bounds, Some(bounds));
        assert_eq!(opts.app_id.as_deref(), Some("com.getoxide.oxide"));
        assert_eq!(opts.window_min_size, Some(window_state::min_size()));
        assert_eq!(opts.window_background, WindowBackgroundAppearance::Opaque);
        assert!(opts.app_owns_titlebar_drag);

        let tb = opts.titlebar.expect("titlebar options should be set");
        assert_eq!(tb.title.as_deref(), Some("Oxide"));
        assert!(tb.appears_transparent);

        if cfg!(target_os = "macos") || cfg!(target_os = "windows") {
            assert_eq!(tb.traffic_light_position, None);
            assert_eq!(opts.window_decorations, None);
        } else {
            assert_eq!(tb.traffic_light_position, None);
            assert_eq!(opts.window_decorations, Some(WindowDecorations::Client));
        }
    }

    #[test]
    fn startup_check_switch_requires_exact_one() {
        use std::ffi::OsStr;
        assert!(!is_startup_check_value(None));
        assert!(!is_startup_check_value(Some(OsStr::new(""))));
        assert!(!is_startup_check_value(Some(OsStr::new("0"))));
        assert!(!is_startup_check_value(Some(OsStr::new("true"))));
        assert!(is_startup_check_value(Some(OsStr::new("1"))));
    }
}
