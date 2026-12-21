//! How a sidebar row shows its status: an arc that turns while there is work in progress, and a
//! glyph of its own shape once there is something to see.

use std::time::Duration;

use gpui_kit::component::{Icon, Sizable as _};
use gpui_kit::{
    Animation, AnimationExt as _, AnyElement, Bounds, ElementId, Hsla, InteractiveElement as _,
    IntoElement as _, ParentElement as _, PathBuilder, Pixels, Styled as _, TestSupportExt as _,
    Transformation, Window, canvas, div, percentage, point, px, svg,
};

use super::status::TerminalStatus;
use oxide_ui::assets::LucideIcon;
use oxide_ui::theme::OxidePalette;

const SIZE: f32 = 14.0;
const STROKE_WIDTH: f32 = 1.75;
const RADIUS: f32 = 4.75;
const SPIN_PERIOD: Duration = Duration::from_millis(900);

/// The colour of the mark, and of the tint of a row that carries an alert.
pub fn status_color(status: TerminalStatus, palette: &OxidePalette) -> Hsla {
    match status {
        TerminalStatus::Working => palette.text_accent,
        TerminalStatus::NeedsInput => palette.warning,
        TerminalStatus::Done => palette.success,
        TerminalStatus::Failed => palette.error,
    }
}

/// `owner` is the Terminal's id, or the Project's for a folded group.
pub fn status_mark(status: TerminalStatus, owner: u32, palette: &OxidePalette) -> AnyElement {
    let color = status_color(status, palette);
    let (name, glyph) = match status {
        TerminalStatus::Working => ("terminal-status-working", None),
        TerminalStatus::NeedsInput => (
            "terminal-status-needs-input",
            Some(LucideIcon::MessageSquareWarning),
        ),
        TerminalStatus::Done => ("terminal-status-done", Some(LucideIcon::Check)),
        TerminalStatus::Failed => ("terminal-status-failed", Some(LucideIcon::TriangleAlert)),
    };
    let mark = div()
        .id((name, owner))
        .test_support()
        .relative()
        .flex_shrink_0()
        .size(px(SIZE));
    if let Some(glyph) = glyph {
        return mark
            .child(Icon::new(glyph).with_size(px(SIZE)).text_color(color))
            .into_any_element();
    }
    // Draw the static track as a vector path and rotate the 1:1 arc with `with_animation` (the
    // same clock `MaterialSpinner` uses) so the mark keeps spinning smoothly while the active
    // Terminal is selected and automatically respects `reduce_motion`.
    let track = canvas(
        |_, _, _| {},
        move |bounds, _, window, _| paint_track(bounds, color, window),
    )
    .absolute()
    .size(px(SIZE));
    let arc = svg()
        .path("status-icons/arc.svg")
        .absolute()
        .size(px(SIZE))
        .text_color(color)
        .with_animation(
            ElementId::from(("terminal-status-spin", owner)),
            Animation::new(SPIN_PERIOD).repeat_synced(),
            |arc, delta| arc.with_transformation(Transformation::rotate(percentage(delta))),
        );
    mark.child(track).child(arc).into_any_element()
}

fn paint_track(bounds: Bounds<Pixels>, color: Hsla, window: &mut Window) {
    let center = bounds.center();
    let radius = px(RADIUS);

    let mut track = PathBuilder::stroke(px(STROKE_WIDTH));
    let top = point(center.x, center.y - radius);
    let bottom = point(center.x, center.y + radius);
    track.move_to(top);
    track.arc_to(point(radius, radius), px(0.0), false, true, bottom);
    track.arc_to(point(radius, radius), px(0.0), false, true, top);
    track.close();
    if let Ok(path) = track.build() {
        window.paint_path(path, color.opacity(0.25));
    }
}
