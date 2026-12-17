//! The GitHub Surfaces of the Oxide desktop app (ADR-0036): the Issues and Pull requests tools of
//! the right dock.
//!
//! # Owns
//!
//! - [`issues`] and [`pull_requests`]: each Surface, split into its state and rules (the model) and
//!   its drawing and input (the view).
//! - [`github_cache`]: what was last fetched from GitHub for each Project.
//! - The widgets only these Surfaces use: Activity Timeline, people card, reactions, avatars, state
//!   badges, detail tabs, split button, search field, back swipe, Markdown editor and the drag of an
//!   issue or pull request link.
//!
//! # Does not own
//!
//! The window, the right dock and the Terminals: the shell places the Surfaces and connects them to
//! the rest. Talking to GitHub is Core's work, and the generic widgets, the theme and the drag
//! payloads are `oxide-ui`'s. It depends on `gpui-kit`, `oxide-ui` and Core only,
//! never on another capability or on `oxide-app`.
//!
//! # Entry points
//!
//! [`init`] once at start-up, after `oxide_ui::init`; then [`issues::surface::IssuesSurface`] and
//! [`pull_requests::surface::PullRequestsSurface`].

pub mod github_cache;
pub mod issues;
pub mod pull_requests;
pub mod widgets;

use gpui_kit::component::input::TextareaState;
use gpui_kit::{AnyWindowHandle, App, Entity};

use crate::github_cache::GithubProjectCache;

/// Initializes what the GitHub Surfaces share: the Project cache.
pub fn init(cx: &mut App) {
    let cache = GithubProjectCache::init(cx);
    cx.set_global(cache);
}

/// Clears a [`TextareaState`] via a captured window handle, ignoring if the window closed while
/// the async request was in flight.
pub(crate) fn clear_textarea_in_window(
    window_handle: AnyWindowHandle,
    input: &Entity<TextareaState>,
    cx: &mut App,
) {
    if window_handle
        .update(cx, |_, window, cx| {
            input.update(cx, |s, cx| s.set_value("", window, cx));
        })
        .is_err()
    {
        // Window closed while the request was in flight.
    }
}

/// What the crate's tests start from.
#[cfg(test)]
mod test_support {
    use std::sync::Arc;

    use gpui_kit::App;
    use oxide_core::Core;
    use oxide_ui::storage::UiStorage;

    pub(crate) fn init_app(core: &Arc<Core>, storage: UiStorage, cx: &mut App) {
        oxide_ui::init(core, storage, |_| false, cx);
        crate::init(cx);
    }
}
