//! The status mark of a sidebar row: a dot that pulses while there is work in progress and stays
//! still once there is something to see.

use std::time::Duration;

use gpui_kit::{
    Animation, AnimationExt as _, AnyElement, ElementId, InteractiveElement as _, IntoElement as _,
    ParentElement as _, Styled as _, TestSupportExt as _, bounce, div, ease_in_out, px,
};

use super::status::TerminalStatus;
use crate::theme::OxidePalette;

const SIZE: f32 = 12.0;
const DOT: f32 = 6.0;

/// `owner` is the Terminal's id, or the Project's for a folded group.
pub fn status_mark(status: TerminalStatus, owner: u32, palette: &OxidePalette) -> AnyElement {
    let (name, color) = match status {
        TerminalStatus::Working => ("terminal-status-working", palette.text_accent),
        TerminalStatus::NeedsInput => ("terminal-status-needs-input", palette.warning),
        TerminalStatus::Done => ("terminal-status-done", palette.success),
        TerminalStatus::Failed => ("terminal-status-failed", palette.error),
    };
    let centred = || div().flex().items_center().justify_center();
    let mark = centred()
        .id((name, owner))
        .test_support()
        .relative()
        .flex_shrink_0()
        .size(px(SIZE));
    let dot = div().size(px(DOT)).rounded_full().bg(color);
    if status != TerminalStatus::Working {
        return mark.child(dot).into_any_element();
    }
    // A halo that grows out of the dot and fades back. Stepped, to repaint a few times a second
    // rather than at every frame.
    let halo = centred().absolute().inset_0().child(
        div().rounded_full().bg(color).with_animation(
            ElementId::from(("terminal-status-pulse", owner)),
            Animation::new(Duration::from_millis(1600))
                .repeat_synced()
                .with_steps(16)
                .with_easing(bounce(ease_in_out)),
            |halo, delta| {
                halo.size(px(DOT + (SIZE - DOT) * delta))
                    .opacity(0.45 - 0.30 * delta)
            },
        ),
    );
    mark.child(halo).child(dot).into_any_element()
}
