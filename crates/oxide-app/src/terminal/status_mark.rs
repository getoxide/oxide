//! How a sidebar row shows its status: an arc that turns while there is work in progress, and a
//! glyph of its own shape once there is something to see.

use std::time::Duration;

use gpui_kit::component::{Icon, Sizable as _};
use gpui_kit::{
    Animation, AnimationExt as _, AnyElement, ElementId, Hsla, InteractiveElement as _,
    IntoElement as _, ParentElement as _, Styled as _, TestSupportExt as _, Transformation, div,
    percentage, px, svg,
};

use super::status::TerminalStatus;
use crate::assets::LucideIcon;
use crate::theme::OxidePalette;

const SIZE: f32 = 14.0;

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
    let ring = |path: &'static str| svg().path(path).absolute().size(px(SIZE));
    // Stepped, to repaint at a fixed 10 frames a second rather than at every frame.
    let arc = ring("status-icons/arc.svg")
        .text_color(color)
        .with_animation(
            ElementId::from(("terminal-status-spin", owner)),
            Animation::new(Duration::from_millis(1200))
                .repeat_synced()
                .with_steps(12),
            |arc, delta| arc.with_transformation(Transformation::rotate(percentage(delta))),
        );
    mark.child(ring("status-icons/track.svg").text_color(color.opacity(0.25)))
        .child(arc)
        .into_any_element()
}
