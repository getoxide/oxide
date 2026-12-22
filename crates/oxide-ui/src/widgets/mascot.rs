//! The Oxide mark as a mascot: its two bars are eyes, open, closed or squeezed shut. A still
//! picture.

use gpui_kit::component::{StyledExt as _, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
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
    /// Eyes squeezed shut, with an exclamation mark over its head in the warning colour.
    Alarmed,
}

const FACE_SIZE: f32 = 88.0;
/// Room for the Zs and the exclamation mark, which `oxide-mark-asleep.svg` and
/// `oxide-mark-alarm.svg` include in their view box. It is the same on both sides, so the face
/// stays centred, and every mood keeps it, so the face stays in place.
const SIDE_ROOM: f32 = 48.0;
const TOP_ROOM: f32 = 40.0;

/// Draws the mascot. It is decoration: the text beside it says what it means.
pub fn render_mascot(mood: MascotMood, cx: &App) -> AnyElement {
    let palette = OxideTheme::read(cx).palette;
    let picture = |path: &'static str| svg().absolute().text_color(palette.text_muted).path(path);
    let face = |path: &'static str| {
        picture(path)
            .left(px(SIDE_ROOM))
            .top(px(TOP_ROOM))
            .size(px(FACE_SIZE))
    };
    let (id, picture) = match mood {
        MascotMood::Awake => ("mascot-awake", face("status-icons/oxide-mark.svg")),
        MascotMood::Asleep => (
            "mascot-asleep",
            picture("status-icons/oxide-mark-asleep.svg")
                .inset_0()
                .size_full(),
        ),
        MascotMood::Alarmed => (
            "mascot-alarmed",
            face("status-icons/oxide-mark-alarmed.svg"),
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
        // An SVG takes one colour, so the exclamation mark is a picture of its own.
        .when(mood == MascotMood::Alarmed, |mascot| {
            mascot.child(
                svg()
                    .absolute()
                    .inset_0()
                    .size_full()
                    .path("status-icons/oxide-mark-alarm.svg")
                    .text_color(palette.warning),
            )
        })
        .into_any_element()
}

/// Fills a view that has nothing to list: the mascot centred over a title and a line of text.
pub fn render_mascot_message(
    id: &'static str,
    mood: MascotMood,
    title: &'static str,
    body: &'static str,
    cx: &App,
) -> impl IntoElement {
    let palette = OxideTheme::read(cx).palette;
    v_flex()
        .id(id)
        .test_support()
        .w_full()
        .flex_1()
        .flex_shrink_0()
        .px_4()
        // Above the middle, where the eye looks for it.
        .pb_16()
        .items_center()
        .justify_center()
        .text_center()
        .child(render_mascot(mood, cx))
        .child(
            div()
                .mt_4()
                .text_base()
                .font_semibold()
                .text_color(palette.text_bright)
                .child(title),
        )
        .child(
            div()
                .mt_1()
                .max_w_72()
                .text_sm()
                .text_color(palette.text_muted)
                .child(body),
        )
}
