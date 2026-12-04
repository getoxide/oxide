//! The main window's size, position and fullscreen state, kept across launches.
//!
//! [`WorkspaceShell`](super::shell::WorkspaceShell) records the window's placement every time
//! it changes, and [`crate::run`] reopens the window where it was. A first launch, or a saved
//! placement whose display is gone, opens the window maximized on the primary display.

use gpui_kit::{Bounds, Pixels, Size, WindowBounds, point, px, size};
use serde::{Deserialize, Serialize};

/// How the window was shown when its placement was saved.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WindowMode {
    Windowed,
    Maximized,
    Fullscreen,
}

/// The window placement stored under [`crate::storage::keys::WINDOW`].
///
/// The bounds are relative to the display identified by `display`, as GPUI reports them; in
/// maximized and fullscreen mode they are the bounds the window returns to when it leaves it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SavedWindow {
    pub mode: WindowMode,
    /// The UUID of the display the window was on, when the platform reports one.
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

    fn rect(&self) -> Bounds<Pixels> {
        Bounds::new(
            point(px(self.x), px(self.y)),
            size(px(self.width), px(self.height)),
        )
    }
}

/// The bounds the main window opens with.
///
/// `display` is the size of the display the window opens on, and `on_saved_display` whether
/// that display is the one `saved` was recorded on. A saved placement is reused only on its own
/// display and only when it is still a usable window there; otherwise the window opens maximized,
/// returning to `default_size` centred on the display when the user leaves maximized mode.
pub fn initial_bounds(
    saved: Option<&SavedWindow>,
    display: Option<Size<Pixels>>,
    on_saved_display: bool,
    default_size: Size<Pixels>,
    min_size: Size<Pixels>,
) -> WindowBounds {
    let centred = |display: Option<Size<Pixels>>| {
        let Some(display) = display else {
            return Bounds::new(point(px(0.), px(0.)), default_size);
        };
        let fitted = default_size.min(&display);
        Bounds::new(
            point(
                px((display.width - fitted.width).as_f32() / 2.),
                px((display.height - fitted.height).as_f32() / 2.),
            ),
            fitted,
        )
    };
    let Some(saved) = saved.filter(|s| on_saved_display && is_usable(s, display, min_size)) else {
        return WindowBounds::Maximized(centred(display));
    };
    let rect = saved.rect();
    match saved.mode {
        WindowMode::Windowed => WindowBounds::Windowed(rect),
        WindowMode::Maximized => WindowBounds::Maximized(rect),
        WindowMode::Fullscreen => WindowBounds::Fullscreen(rect),
    }
}

/// Whether a saved placement still gives a reachable window of at least the minimum size.
fn is_usable(saved: &SavedWindow, display: Option<Size<Pixels>>, min_size: Size<Pixels>) -> bool {
    let finite = [saved.x, saved.y, saved.width, saved.height]
        .iter()
        .all(|v| v.is_finite());
    if !finite || saved.width < min_size.width.as_f32() || saved.height < min_size.height.as_f32() {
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

    fn default_size() -> Size<Pixels> {
        size(px(1280.), px(800.))
    }

    fn min_size() -> Size<Pixels> {
        size(px(1064.), px(560.))
    }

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
            initial_bounds(None, Some(display()), false, default_size(), min_size()),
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
                initial_bounds(Some(&s), Some(display()), true, default_size(), min_size()),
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
                    initial_bounds(
                        Some(&s),
                        Some(display()),
                        same_display,
                        default_size(),
                        min_size()
                    ),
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
        assert_eq!(
            initial_bounds(
                Some(&back),
                Some(display()),
                true,
                default_size(),
                min_size()
            ),
            bounds
        );
    }
}
