//! The shared UI foundation of the Oxide desktop app (ADR-0036): what every capability draws with,
//! and the small services capabilities talk through.
//!
//! # Owns
//!
//! - [`theme`] and [`assets`]: the Oxide themes, the embedded icons and the bundled fonts.
//! - [`bridge`]: the GPUI <-> `oxide-core` bridge (the global [`bridge::CoreGlobal`], background
//!   work and channel streams).
//! - [`storage`] and [`preferences`]: UI state on disk and the typed preferences read from it.
//! - [`shortcuts`]: keyboard actions, custom bindings, Terminal priority and the native menu bar.
//! - [`links`]: opening web links, asking first for hosts Core does not list (ADR-0016).
//! - [`updates`]: the window's side of in-app updates; Core does the work.
//! - [`widgets`]: Markdown, images and image inspection, loading, menus, the resize handle and
//!   smooth scrolling.
//! - [`drag`] and [`paths`]: drag payloads a Terminal accepts, and display of paths.
//!
//! # Does not own
//!
//! Any capability: Terminals, the Code workspace, the GitHub Surfaces, Settings and the Footer live
//! above this crate, as do windows and the shell that composes them. It depends on `gpui-kit`, Core
//! and the platform layer only, never on a capability or on `oxide-app`.
//!
//! # Entry points
//!
//! [`init`] once at start-up, before opening a window; [`assets::OxideAssets`] as the GPUI asset
//! source; [`bridge::run_core`] and [`bridge::bridge_channel`] to reach Core from a view.

pub mod assets;
pub mod bridge;
pub mod drag;
pub mod links;
pub mod paths;
pub mod preferences;
pub mod shortcuts;
pub mod storage;
#[cfg(any(test, feature = "test-support"))]
pub mod test_support;
pub mod theme;
pub mod updates;
pub mod widgets;

use std::sync::Arc;

use gpui_kit::App;
use oxide_core::Core;

use crate::bridge::CoreGlobal;
use crate::shortcuts::{ShortcutsGlobal, apply_keybindings_and_menus, install_menu_flash_observer};
use crate::storage::UiStorage;
use crate::widgets::images::GithubImageCache;
use crate::widgets::release_tags::ReleaseTags;

/// Initializes `gpui-kit`, bundled fonts, the foundation's globals, theme, shortcuts, menus and the
/// updater. `restart` is how a restart to update asks the windows to quit.
pub fn init(core: &Arc<Core>, storage: UiStorage, restart: updates::RestartHook, cx: &mut App) {
    gpui_kit::init(cx);
    gpui_kit::base::Root::register_plugin(cx, widgets::smooth_scroll::SmoothWheelPlugin::new);
    assets::register_bundled_fonts(cx);

    let appearance = preferences::appearance(&storage);
    let shortcuts = ShortcutsGlobal::load(&storage);
    preferences::init_footer_shown(&storage, cx);
    preferences::init_cursor_movement(&storage, cx);

    cx.set_global(CoreGlobal {
        core: Arc::clone(core),
        storage,
    });
    let image_cache = GithubImageCache::init(cx);
    cx.set_global(image_cache);
    ReleaseTags::init(cx);
    cx.set_global(shortcuts);

    theme::apply_theme(appearance, cx);
    apply_keybindings_and_menus(cx);
    install_menu_flash_observer(cx);
    updates::init(core, restart, cx);
}
