//! The Oxide mark as a mascot: its two bars are eyes, open or closed. A still picture.

use gpui_kit::{
    AnyElement, App, InteractiveElement as _, IntoElement, ParentElement as _, Styled as _,
    TestSupportExt as _, div, px, svg,
};

use crate::theme::OxideTheme;

/// How the mascot looks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MascotMood {
    /// Eyes open.
    Awake,
    /// Eyes closed, with Zs over its head.
    Asleep,
}

const FACE_SIZE: f32 = 88.0;
/// Room for the Zs, which `oxide-mark-asleep.svg` includes in its view box. It is the same on both
/// sides, so the face stays centred, and both moods keep it, so the face stays in place.
const SIDE_ROOM: f32 = 48.0;
const TOP_ROOM: f32 = 40.0;

/// Draws the mascot. It is decoration: the text beside it says what it means.
pub fn render_mascot(mood: MascotMood, cx: &App) -> AnyElement {
    let picture = svg()
        .absolute()
        .text_color(OxideTheme::read(cx).palette.text_muted);
    let (id, picture) = match mood {
        MascotMood::Awake => (
            "mascot-awake",
            picture
                .path("status-icons/oxide-mark.svg")
                .left(px(SIDE_ROOM))
                .top(px(TOP_ROOM))
                .size(px(FACE_SIZE)),
        ),
        MascotMood::Asleep => (
            "mascot-asleep",
            picture
                .path("status-icons/oxide-mark-asleep.svg")
                .inset_0()
                .size_full(),
        ),
    };
    div()
        .id(id)
        .test_support()
        .relative()
        .flex_shrink_0()
        .w(px(FACE_SIZE + 2.0 * SIDE_ROOM))
        .h(px(FACE_SIZE + TOP_ROOM))
        .child(picture)
        .into_any_element()
}
