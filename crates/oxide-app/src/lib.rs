//! Oxide native GPUI application shell.

pub mod assets;
pub mod bridge;
pub mod editor;
pub mod issues;
pub mod platform_ui;
pub mod projects;
pub mod pull_requests;
pub mod settings;
pub mod shared;
pub mod shortcuts;
pub mod storage;
mod system;
pub mod terminal;
pub mod theme;
pub mod updates;
pub mod workspace;

use std::path::PathBuf;
use std::sync::Arc;

use gpui_kit::component::TitleBar;
use gpui_kit::{
    App, AppContext as _, Bounds, TitlebarOptions, WindowBackgroundAppearance, WindowBounds,
    WindowDecorations, WindowOptions, point, px, size,
};
use oxide_core::{Core, diag};

use crate::assets::{OxideAssets, register_bundled_fonts};
use crate::bridge::CoreGlobal;
use crate::shared::github_cache::GithubProjectCache;
use crate::shared::images::GithubImageCache;
use crate::shortcuts::{ShortcutsGlobal, apply_keybindings_and_menus};
use crate::storage::UiStorage;
use crate::system::HostSystem;
use crate::theme::{Appearance, apply_theme};
use crate::workspace::shell::WorkspaceShell;

const DEFAULT_WINDOW_WIDTH: f32 = 1280.0;
const DEFAULT_WINDOW_HEIGHT: f32 = 800.0;
const MIN_WINDOW_WIDTH: f32 = 1064.0;
const MIN_WINDOW_HEIGHT: f32 = 560.0;

/// The folder an installed Oxide keeps its data in.
const INSTALLED_HOME: &str = ".oxide";
/// The folder a development build keeps its data in, so it never touches the installed Oxide's.
const DEVELOPMENT_HOME: &str = ".oxide-dev";
/// Debug builds only: use this absolute folder as the data folder for one run.
const HOME_OVERRIDE_VAR: &str = "OXIDE_HOME";

fn oxide_home_dir() -> PathBuf {
    let base = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    resolve_home(
        &base,
        cfg!(debug_assertions),
        std::env::var_os(HOME_OVERRIDE_VAR),
    )
}

/// Where Oxide keeps its data. A release build always uses `~/.oxide` and ignores the override
/// (ADR-0016); a development build (`development`) uses `~/.oxide-dev`, or the absolute folder
/// in `OXIDE_HOME`. A relative override is ignored: it would depend on where the build started.
fn resolve_home(
    user_home: &std::path::Path,
    development: bool,
    home_override: Option<std::ffi::OsString>,
) -> PathBuf {
    if !development {
        return user_home.join(INSTALLED_HOME);
    }
    home_override
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .unwrap_or_else(|| user_home.join(DEVELOPMENT_HOME))
}

/// Initializes `gpui-kit`, bundled fonts, Oxide globals, theme, shortcuts, and the updater.
pub fn init_app(core: &Arc<Core>, storage: UiStorage, cx: &mut App) {
    gpui_kit::init(cx);
    register_bundled_fonts(cx);

    let appearance = Appearance::load(&storage);
    let shortcuts = ShortcutsGlobal::load(&storage);

    cx.set_global(CoreGlobal {
        core: Arc::clone(core),
        storage,
    });
    let image_cache = GithubImageCache::init(cx);
    cx.set_global(image_cache);
    let github_cache = GithubProjectCache::init(cx);
    cx.set_global(github_cache);
    cx.set_global(shortcuts);

    apply_theme(appearance, cx);
    apply_keybindings_and_menus(cx);
    updates::init(core, cx);
}

/// Builds the default [`WindowOptions`] for the main Oxide window across macOS, Windows, and Linux.
///
/// Uses `WindowBackgroundAppearance::Opaque` rather than `Blurred`/`Transparent` so macOS
/// `CAMetalLayer` keeps direct-to-display scanout for 120Hz ProMotion and avoids contrast loss.
pub fn main_window_options() -> WindowOptions {
    let base = TitleBar::window_options();
    let (titlebar, window_decorations) = if cfg!(target_os = "macos") {
        (
            Some(TitlebarOptions {
                title: None,
                appears_transparent: true,
                // Vertically centered inside `TitleBar::TITLE_BAR_HEIGHT` (34px) and inset 12px
                // within the 80px left padding reserved by `TitleBar`.
                traffic_light_position: Some(point(px(12.0), px(9.0))),
            }),
            None,
        )
    } else if cfg!(target_os = "windows") {
        (
            Some(TitlebarOptions {
                title: None,
                appears_transparent: true,
                traffic_light_position: None,
            }),
            None,
        )
    } else {
        // Explicit `Client` decorations enable CSD shadows, corner radii, resize hit zones, and
        // `TitleBar` controls on X11 and SSD-capable Wayland compositors (KDE/Sway/Hyprland).
        (
            Some(TitlebarOptions {
                title: None,
                appears_transparent: true,
                traffic_light_position: None,
            }),
            Some(WindowDecorations::Client),
        )
    };

    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
            Default::default(),
            size(px(DEFAULT_WINDOW_WIDTH), px(DEFAULT_WINDOW_HEIGHT)),
        ))),
        window_min_size: Some(size(px(MIN_WINDOW_WIDTH), px(MIN_WINDOW_HEIGHT))),
        titlebar,
        window_decorations,
        window_background: WindowBackgroundAppearance::Opaque,
        app_id: Some("com.getoxide.oxide".to_string()),
        ..base
    }
}

/// Launches the Oxide desktop application.
pub fn run() {
    // Inherit the login shell's PATH on macOS before spawning any worker threads (ADR-0022).
    oxide_platform::env::inherit_login_shell_path();

    let home = oxide_home_dir();
    let core = match Core::open(&home) {
        Ok(core) => Arc::new(core),
        Err(err) => {
            diag::best_effort("open oxide core", Err::<(), _>(err));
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
                oxide_platform::system::set_dev_dock_icon(OxideAssets::dev_dock_icon_png());
            }

            init_app(&core_for_run, storage, cx);

            let core_on_quit = Arc::clone(&core_for_run);
            cx.on_app_quit(move |cx| {
                core_on_quit.quit();
                updates::run_staged_install(&core_on_quit, cx);
                async {}
            })
            .detach();

            diag::best_effort(
                "open main window",
                gpui_kit::open_window(main_window_options(), cx, |window, cx| {
                    cx.new(|cx| WorkspaceShell::new(window, cx))
                }),
            );
        });
}

#[cfg(test)]
mod tests {
    use super::resolve_home;
    use std::path::{Path, PathBuf};

    #[test]
    fn a_release_build_uses_the_installed_home_and_ignores_the_override() {
        let user = Path::new("/home/me");
        let other = Some(std::env::temp_dir().into_os_string());
        assert_eq!(resolve_home(user, false, None), user.join(".oxide"));
        assert_eq!(resolve_home(user, false, other), user.join(".oxide"));
    }

    #[test]
    fn a_development_build_has_its_own_home_or_the_absolute_override() {
        let user = Path::new("/home/me");
        assert_eq!(resolve_home(user, true, None), user.join(".oxide-dev"));
        let chosen = std::env::temp_dir().join("first-launch");
        assert_eq!(
            resolve_home(user, true, Some(chosen.clone().into_os_string())),
            chosen
        );
        for bad in ["", "relative/dir"] {
            assert_eq!(
                resolve_home(user, true, Some(PathBuf::from(bad).into_os_string())),
                user.join(".oxide-dev"),
                "{bad:?}"
            );
        }
    }

    use super::*;

    #[test]
    fn main_window_options_configure_platform_titlebar_and_decorations() {
        let opts = main_window_options();
        assert_eq!(opts.app_id.as_deref(), Some("com.getoxide.oxide"));
        assert_eq!(
            opts.window_min_size,
            Some(size(px(MIN_WINDOW_WIDTH), px(MIN_WINDOW_HEIGHT)))
        );
        assert_eq!(opts.window_background, WindowBackgroundAppearance::Opaque);
        assert!(opts.app_owns_titlebar_drag);

        let tb = opts.titlebar.expect("titlebar options should be set");
        assert!(tb.appears_transparent);

        if cfg!(target_os = "macos") {
            assert_eq!(tb.traffic_light_position, Some(point(px(12.0), px(9.0))));
            assert_eq!(opts.window_decorations, None);
        } else if cfg!(target_os = "windows") {
            assert_eq!(tb.traffic_light_position, None);
            assert_eq!(opts.window_decorations, None);
        } else {
            assert_eq!(tb.traffic_light_position, None);
            assert_eq!(opts.window_decorations, Some(WindowDecorations::Client));
        }
    }
}
