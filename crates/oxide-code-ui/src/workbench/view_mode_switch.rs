//! The Code | Preview | Split switch in the tab bar: a recessed track with one raised thumb that
//! slides under the active mode.
//!
//! Not the kit's segmented `TabBar`: it fills the thumb with the theme's background, which in the
//! dark theme is darker than any track, and it exposes tabs where these are toggles in a toolbar.

use std::cell::RefCell;
use std::rc::Rc;

use gpui_kit::base::{ElementExt as _, Toggle, ToggleGroup, spring};
use gpui_kit::{BoxShadow, RenderOnce};

use super::*;

type SelectCallback = Rc<dyn Fn(FileViewMode, &mut Window, &mut App)>;

/// Where each mode was laid out in the last frame, which is where the thumb goes.
type ModeBounds = Rc<RefCell<Vec<Bounds<Pixels>>>>;

#[derive(IntoElement)]
pub(super) struct ViewModeSwitch {
    modes: &'static [FileViewMode],
    active: Option<FileViewMode>,
    on_select: SelectCallback,
}

impl ViewModeSwitch {
    /// Split is offered only while the Code half is maximized.
    pub(super) fn new(
        active: Option<FileViewMode>,
        with_split: bool,
        on_select: impl Fn(FileViewMode, &mut Window, &mut App) + 'static,
    ) -> Self {
        const MODES: &[FileViewMode] = &[
            FileViewMode::Code,
            FileViewMode::Preview,
            FileViewMode::Split,
        ];
        Self {
            modes: if with_split { MODES } else { &MODES[..2] },
            active,
            on_select: Rc::new(on_select),
        }
    }
}

fn id_and_label(mode: FileViewMode) -> (&'static str, &'static str) {
    match mode {
        FileViewMode::Code => ("code-view-mode", "Code"),
        FileViewMode::Preview => ("preview-view-mode", "Preview"),
        FileViewMode::Split => ("split-view-mode", "Split"),
    }
}

impl RenderOnce for ViewModeSwitch {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let palette = OxideTheme::read(cx).palette;
        let radius = cx.theme().radius;
        let ring = cx.theme().ring;
        // Concentric with the track, whose padding (`p_0p5`) scales with the UI font.
        let inner_radius = (radius - rems(0.125).to_pixels(window.rem_size())).max(px(0.));

        let measured = window
            .use_keyed_state("file-view-mode-bounds", cx, |_, _| ModeBounds::default())
            .read(cx)
            .clone();
        measured
            .borrow_mut()
            .resize(self.modes.len(), Bounds::default());

        let target = self.active.and_then(|active| {
            let ix = self.modes.iter().position(|mode| *mode == active)?;
            let measured = measured.borrow();
            let bounds = measured[ix];
            (bounds.size.width > px(0.))
                .then(|| (bounds.origin.x - measured[0].origin.x, bounds.size.width))
        });
        let thumb = target.map(|(left, width)| {
            // Without overshoot: the thumb must not leave the track.
            let policy = cx.theme().motion_tokens().spring_move.with_damping(1.);
            let left = spring("file-view-mode-thumb-left", left, policy, window, cx);
            let width = spring("file-view-mode-thumb-width", width, policy, window, cx);
            div()
                .id("file-view-mode-thumb")
                .test_support()
                .absolute()
                .top_0()
                .bottom_0()
                .left(left)
                .w(width)
                .rounded(inner_radius)
                .bg(palette.segmented_thumb())
                .shadow_xs()
        });
        let has_thumb = thumb.is_some();

        let modes = self.modes.iter().enumerate().map(|(ix, &mode)| {
            let (id, label) = id_and_label(mode);
            let is_active = self.active == Some(mode);
            let on_select = self.on_select.clone();
            let measured = measured.clone();
            Toggle::new(id)
                .pressed(is_active)
                .accessibility_label(label)
                .relative()
                .h_5()
                .px_2p5()
                .rounded(inner_radius)
                .text_xs()
                .line_height(relative(1.25))
                .font_weight(FontWeight::MEDIUM)
                .text_color(if is_active {
                    palette.text_bright
                } else {
                    palette.text_muted
                })
                // The first frame has no measured thumb yet.
                .when(is_active && !has_thumb, |this| {
                    this.bg(palette.segmented_thumb())
                })
                .hover(|style| style.text_color(palette.text_bright))
                .focus_visible(|style| {
                    style.shadow(vec![BoxShadow {
                        color: ring,
                        offset: point(px(0.), px(0.)),
                        blur_radius: px(0.),
                        spread_radius: px(2.),
                        inset: true,
                    }])
                })
                .on_change(move |pressed, _, window, cx| {
                    if pressed {
                        on_select(mode, window, cx);
                    }
                })
                .on_prepaint(move |bounds, window, _| {
                    let mut measured = measured.borrow_mut();
                    if let Some(slot) = measured.get_mut(ix)
                        && *slot != bounds
                    {
                        *slot = bounds;
                        window.on_next_frame(|window, _| window.refresh());
                    }
                })
                .child(label)
        });

        div()
            .id("file-view-mode-toggle")
            .test_support()
            .p_0p5()
            .rounded(radius)
            .bg(palette.segmented_track())
            .child(
                ToggleGroup::new("file-view-mode-toggle-group")
                    .aria_label("File view mode")
                    .accessibility_id("file-view-mode-toggle-group")
                    .relative()
                    .flex()
                    .items_center()
                    .children(thumb)
                    .children(modes),
            )
    }
}
