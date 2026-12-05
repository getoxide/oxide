//! The main window's size, position and fullscreen state, kept across launches.
//!
//! [`WorkspaceShell`](super::shell::WorkspaceShell) calls [`save`] every time the window's
//! placement changes, and [`crate::run`] reopens the window where it was. A first launch, or a
//! saved placement whose display is gone, opens the window maximized on the primary display.

use gpui_kit::{App, Bounds, Pixels, Size, Window, WindowBounds, point, px, size};
use serde::{Deserialize, Serialize};

use crate::bridge::CoreGlobal;
use crate::storage::keys;

const DEFAULT_WIDTH: f32 = 1280.0;
const DEFAULT_HEIGHT: f32 = 800.0;
const MIN_WIDTH: f32 = 1064.0;
const MIN_HEIGHT: f32 = 560.0;

/// The smallest size the main window can be resized to.
pub fn min_size() -> Size<Pixels> {
    size(px(MIN_WIDTH), px(MIN_HEIGHT))
}

fn default_size() -> Size<Pixels> {
    size(px(DEFAULT_WIDTH), px(DEFAULT_HEIGHT))
}

/// The default window size centred on a display of size `display`.
fn centred(display: Option<Size<Pixels>>) -> Bounds<Pixels> {
    let Some(display) = display else {
        return Bounds::new(point(px(0.), px(0.)), default_size());
    };
    let fitted = default_size().min(&display);
    Bounds::new(
        point(
            px((display.width - fitted.width).as_f32() / 2.),
            px((display.height - fitted.height).as_f32() / 2.),
        ),
        fitted,
    )
}

/// How the window was shown when its placement was saved.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WindowMode {
    Windowed,
    Maximized,
    Fullscreen,
}

/// The window placement stored under [`keys::WINDOW`].
///
/// The bounds are relative to the display identified by `display`, as GPUI reports them; in
/// maximized and fullscreen mode they are the bounds the window returns to when it leaves it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SavedWindow {
    pub mode: WindowMode,
    /// The UUID of the display the window was on, or `None` when the platform has no UUID for
    /// it (an unnamed Wayland output), in which case the placement belongs to the primary display.
    pub display: Option<String>,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl SavedWindow {
    pub fn capture(bounds: WindowBounds, display: Option<String>) -> Self {
        let (mode, rect) = match bounds {
            WindowBounds::Windowed(b) => (WindowMode::Windowed, b),
            WindowBounds::Maximized(b) => (WindowMode::Maximized, b),
            WindowBounds::Fullscreen(b) => (WindowMode::Fullscreen, b),
        };
        Self {
            mode,
            display,
            x: rect.origin.x.as_f32(),
            y: rect.origin.y.as_f32(),
            width: rect.size.width.as_f32(),
            height: rect.size.height.as_f32(),
        }
    }

    /// The placement to store for a window now at `bounds`.
    ///
    /// macOS reports a zoomed (maximized) window as `Windowed` at its zoomed frame, so
    /// `maximized` comes from [`Window::is_maximized`] instead. Such a window is stored as
    /// maximized, returning to the placement stored before it, or to the default size centred on
    /// a display of size `display_size` when there is none.
    pub fn record(
        bounds: WindowBounds,
        maximized: bool,
        display: Option<String>,
        display_size: Option<Size<Pixels>>,
        previous: Option<&SavedWindow>,
    ) -> Self {
        match bounds {
            WindowBounds::Windowed(_) if maximized => {
                let restore = previous.map_or_else(|| centred(display_size), SavedWindow::rect);
                Self::capture(WindowBounds::Maximized(restore), display)
            }
            other => Self::capture(other, display),
        }
    }

    fn rect(&self) -> Bounds<Pixels> {
        Bounds::new(
            point(px(self.x), px(self.y)),
            size(px(self.width), px(self.height)),
        )
    }

    /// The bounds to open with, no larger than a display of size `display`.
    fn window_bounds(&self, display: Option<Size<Pixels>>) -> WindowBounds {
        let mut rect = self.rect();
        if let Some(display) = display {
            rect.size = rect.size.min(&display);
        }
        match self.mode {
            WindowMode::Windowed => WindowBounds::Windowed(rect),
            WindowMode::Maximized => WindowBounds::Maximized(rect),
            WindowMode::Fullscreen => WindowBounds::Fullscreen(rect),
        }
    }
}

/// Records where the main window is, so the next launch reopens it there.
pub fn save(window: &Window, cx: &App) {
    let display = window.display(cx);
    let storage = &CoreGlobal::read(cx).storage;
    let previous: Option<SavedWindow> = storage.read(keys::WINDOW);
    let placement = SavedWindow::record(
        window.window_bounds(),
        window.is_maximized(),
        display
            .as_ref()
            .and_then(|d| d.uuid().ok())
            .map(|uuid| uuid.to_string()),
        display.as_ref().map(|d| d.bounds().size),
        previous.as_ref(),
    );
    if previous.as_ref() != Some(&placement) {
        storage.write(keys::WINDOW, &placement);
    }
}

/// The bounds the main window opens with.
///
/// `display` is the size of the display the window opens on, and `on_saved_display` whether
/// that display is the one `saved` was recorded on. A saved placement is reused only on its own
/// display and only when it is still a usable window there; otherwise the window opens maximized,
/// returning to the default size centred on the display when the user leaves maximized mode.
pub fn initial_bounds(
    saved: Option<&SavedWindow>,
    display: Option<Size<Pixels>>,
    on_saved_display: bool,
) -> WindowBounds {
    match saved.filter(|s| on_saved_display && is_usable(s, display)) {
        Some(saved) => saved.window_bounds(display),
        None => WindowBounds::Maximized(centred(display)),
    }
}

/// Whether a saved placement still gives a reachable window of at least the minimum size.
fn is_usable(saved: &SavedWindow, display: Option<Size<Pixels>>) -> bool {
    let finite = [saved.x, saved.y, saved.width, saved.height]
        .iter()
        .all(|v| v.is_finite());
    if !finite || saved.width < MIN_WIDTH || saved.height < MIN_HEIGHT {
        return false;
    }
    let Some(display) = display else {
        return true;
    };
    // The title bar must stay on the display, or the user could not move the window back.
    let (w, h) = (display.width.as_f32(), display.height.as_f32());
    saved.x < w && saved.x + saved.width > 0. && saved.y >= 0. && saved.y < h
}

#[cfg(test)]
mod tests {
    use super::*;

    fn display() -> Size<Pixels> {
        size(px(1728.), px(1117.))
    }

    fn saved(mode: WindowMode, x: f32, y: f32, width: f32, height: f32) -> SavedWindow {
        SavedWindow {
            mode,
            display: Some("display-1".into()),
            x,
            y,
            width,
            height,
        }
    }

    #[test]
    fn a_first_launch_opens_maximized_returning_to_the_default_size_centred() {
        assert_eq!(
            initial_bounds(None, Some(display()), false),
            WindowBounds::Maximized(Bounds::new(point(px(224.), px(158.5)), default_size()))
        );
    }

    #[test]
    fn a_saved_placement_reopens_as_it_was() {
        for (mode, expected) in [
            (WindowMode::Windowed, WindowBounds::Windowed as fn(_) -> _),
            (WindowMode::Maximized, WindowBounds::Maximized),
            (WindowMode::Fullscreen, WindowBounds::Fullscreen),
        ] {
            let s = saved(mode, 40., 30., 1500., 1000.);
            let rect = Bounds::new(point(px(40.), px(30.)), size(px(1500.), px(1000.)));
            assert_eq!(
                initial_bounds(Some(&s), Some(display()), true),
                expected(rect),
                "{mode:?}"
            );
        }
    }

    #[test]
    fn a_placement_that_no_longer_fits_opens_maximized() {
        let cases = [
            (
                "other display",
                saved(WindowMode::Windowed, 0., 0., 1200., 700.),
                false,
            ),
            (
                "title bar off screen",
                saved(WindowMode::Windowed, 2000., 0., 1200., 700.),
                true,
            ),
            (
                "above the display",
                saved(WindowMode::Windowed, 0., -50., 1200., 700.),
                true,
            ),
            (
                "too small",
                saved(WindowMode::Windowed, 0., 0., 300., 200.),
                true,
            ),
            (
                "not a number",
                saved(WindowMode::Fullscreen, f32::NAN, 0., 1200., 700.),
                true,
            ),
        ];
        for (name, s, same_display) in cases {
            assert!(
                matches!(
                    initial_bounds(Some(&s), Some(display()), same_display),
                    WindowBounds::Maximized(_)
                ),
                "{name}"
            );
        }
    }

    #[test]
    fn the_saved_placement_round_trips_through_storage() {
        let bounds = WindowBounds::Fullscreen(Bounds::new(
            point(px(10.), px(20.)),
            size(px(1300.), px(900.)),
        ));
        let s = SavedWindow::capture(bounds, Some("display-1".into()));
        let json = serde_json::to_value(&s).expect("serialize");
        let back: SavedWindow = serde_json::from_value(json).expect("deserialize");
        assert_eq!(initial_bounds(Some(&back), Some(display()), true), bounds);
    }

    #[test]
    fn a_placement_larger_than_its_display_shrinks_to_fit() {
        let s = saved(WindowMode::Windowed, 0., 0., 3000., 2000.);
        assert_eq!(
            initial_bounds(Some(&s), Some(display()), true),
            WindowBounds::Windowed(Bounds::new(point(px(0.), px(0.)), display()))
        );
    }

    #[test]
    fn a_maximized_window_reported_as_windowed_is_stored_as_maximized() {
        let zoomed = WindowBounds::Windowed(Bounds::new(point(px(0.), px(30.)), display()));
        let before = saved(WindowMode::Windowed, 40., 30., 1200., 700.);
        let stored = SavedWindow::record(
            zoomed,
            true,
            Some("display-1".into()),
            Some(display()),
            Some(&before),
        );
        assert_eq!(
            stored,
            SavedWindow {
                mode: WindowMode::Maximized,
                ..before
            },
            "returns to the placement it had before"
        );

        let first = SavedWindow::record(zoomed, true, None, Some(display()), None);
        assert_eq!(
            initial_bounds(Some(&first), Some(display()), true),
            WindowBounds::Maximized(Bounds::new(point(px(224.), px(158.5)), default_size())),
            "with nothing stored before, returns to the default size centred"
        );

        let unzoomed = WindowBounds::Windowed(Bounds::new(point(px(5.), px(40.)), default_size()));
        assert_eq!(
            SavedWindow::record(unzoomed, false, None, Some(display()), Some(&stored)).mode,
            WindowMode::Windowed
        );
    }
}
