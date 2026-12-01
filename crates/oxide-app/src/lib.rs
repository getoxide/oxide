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
use gpui_kit::{App, AppContext as _, Bounds, WindowBounds, WindowOptions, px, size};
use oxide_core::{Core, diag};

use crate::assets::{OxideAssets, register_bundled_fonts};
use crate::bridge::CoreGlobal;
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

fn oxide_home_dir() -> PathBuf {
    let base = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    base.join(".oxide")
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
    cx.set_global(shortcuts);

    apply_theme(appearance, cx);
    apply_keybindings_and_menus(cx);
    updates::init(core, cx);
}

/// Builds the default [`WindowOptions`] for the main Oxide window.
pub fn main_window_options() -> WindowOptions {
    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
            Default::default(),
            size(px(DEFAULT_WINDOW_WIDTH), px(DEFAULT_WINDOW_HEIGHT)),
        ))),
        window_min_size: Some(size(px(MIN_WINDOW_WIDTH), px(MIN_WINDOW_HEIGHT))),
        ..TitleBar::window_options()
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
