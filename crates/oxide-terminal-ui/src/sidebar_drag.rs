//! Drag-and-drop reordering visuals and spring/easing animations for the sidebar Terminals view.

use std::collections::HashMap;
use std::time::Duration;

use gpui_kit::component::{Icon, IconName, StyledExt as _, h_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    Animation, AnimationExt as _, AnyElement, Bounds, Context, InteractiveElement as _,
    IntoElement, ParentElement as _, Pixels, Render, SharedString, SpringAnimation, SpringConfig,
    SpringPlayback, Styled as _, TestSupportExt as _, Window, div, ease_out_quint, img, px,
};

use super::agent_icons::CliAgent;
use super::sidebar_entries::{SidebarTopKey, SlotSpan};
use oxide_ui::assets::LucideIcon;
use oxide_ui::theme::{OxidePalette, OxideTheme};

pub const PART_GAP_PX: f32 = 8.0;
pub const INDICATOR_HEIGHT_PX: f32 = 12.0;
pub const DROP_FLASH_DURATION: Duration = Duration::from_millis(280);

pub const SLIDE_SPRING: SpringConfig = SpringConfig::new(520.0, 42.0, 1.0);
pub const PART_SPRING: SpringConfig = SpringConfig::new(480.0, 40.0, 1.0);
pub const FADE_SPRING: SpringConfig = SpringConfig::new(420.0, 36.0, 1.0);

/// Identifies what is being reordered in the sidebar Terminals view.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SidebarDragItem {
    TopLevel(SidebarTopKey),
    ProjectTerminal { project_id: u32, tab_id: u32 },
    SshTerminal { host_key: u64, tab_id: u32 },
}

/// Drag payload carried by GPUI's active drag session.
#[derive(Clone)]
pub struct SidebarDragPayload {
    pub item: SidebarDragItem,
    pub label: SharedString,
    pub subtitle: Option<SharedString>,
    pub agent: Option<CliAgent>,
    pub group_count: Option<usize>,
    pub is_ssh: bool,
}

/// Active sidebar drag tracking state owned by `WorkspaceShell`.
#[derive(Debug, Clone)]
pub struct SidebarDragState {
    pub item: SidebarDragItem,
    pub source_ix: usize,
    pub rest_spans: Vec<SlotSpan>,
    pub target_slot: Option<usize>,
    pub last_indicator_y: Option<f32>,
    pub pointer_in_viewport: bool,
}

/// Tracks the most recently dropped item so its row can play a one-shot arrival highlight.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SidebarDropFlash {
    pub item: SidebarDragItem,
    pub generation: u64,
}

/// Cached rest-layout bounds (recorded only when idle) so spring-parted gaps never cause oscillation.
#[derive(Default)]
pub struct SidebarLayoutCache {
    pub top_spans: Vec<SlotSpan>,
    pub group_spans: HashMap<u32, Vec<SlotSpan>>,
    pub ssh_group_spans: HashMap<u64, Vec<SlotSpan>>,
}

/// Converts prepainted child bounds into container-local [`SlotSpan`]s relative to `bounds[0].top()`.
pub fn spans_from_bounds(bounds: &[Bounds<Pixels>]) -> Vec<SlotSpan> {
    let Some(first) = bounds.first() else {
        return Vec::new();
    };
    let origin_y = f32::from(first.top());
    bounds
        .iter()
        .map(|b| SlotSpan {
            top: f32::from(b.top()) - origin_y,
            bottom: f32::from(b.bottom()) - origin_y,
        })
        .collect()
}

/// Fallback slot geometry when a drag starts before `on_children_prepainted` has populated cache.
pub fn fallback_spans(count: usize, row_height: f32, gap: f32) -> Vec<SlotSpan> {
    (0..count)
        .map(|ix| {
            let top = ix as f32 * (row_height + gap);
            SlotSpan {
                top,
                bottom: top + row_height,
            }
        })
        .collect()
}

/// Floating Oxide Titanium card rendered under the cursor while dragging a sidebar item.
pub struct SidebarDragGhost {
    payload: SidebarDragPayload,
}

impl SidebarDragGhost {
    pub fn new(payload: SidebarDragPayload) -> Self {
        Self { payload }
    }
}

impl Render for SidebarDragGhost {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = OxideTheme::read(cx).palette;
        let is_group = self.payload.group_count.is_some();

        let leading = if is_group {
            Icon::new(if self.payload.is_ssh {
                LucideIcon::Server
            } else {
                LucideIcon::FolderGit2
            })
            .size(px(16.0))
            .flex_shrink_0()
            .text_color(palette.text_accent)
            .into_any_element()
        } else if let Some(agent) = self.payload.agent {
            img(agent.asset_path)
                .size(px(16.0))
                .flex_shrink_0()
                .into_any_element()
        } else if self.payload.is_ssh {
            Icon::new(LucideIcon::Server)
                .size(px(16.0))
                .flex_shrink_0()
                .text_color(palette.text_accent)
                .into_any_element()
        } else {
            Icon::new(IconName::SquareTerminal)
                .size(px(16.0))
                .flex_shrink_0()
                .text_color(palette.text_bright)
                .into_any_element()
        };

        h_flex()
            .max_w(px(236.0))
            .px(px(10.0))
            .py(px(6.0))
            .gap(px(8.0))
            .items_center()
            .rounded(px(6.0))
            .border_1()
            .border_color(palette.accent.opacity(0.65))
            .bg(palette.elevated)
            .shadow_lg()
            .opacity(0.96)
            .cursor_grabbing()
            .child(leading)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .when_some(self.payload.subtitle.clone(), |col, subtitle| {
                        col.child(
                            div()
                                .text_size(px(11.0))
                                .line_height(px(14.0))
                                .truncate()
                                .text_color(palette.text_muted)
                                .child(subtitle),
                        )
                    })
                    .child(
                        div()
                            .text_size(px(13.0))
                            .line_height(px(18.0))
                            .font_semibold()
                            .truncate()
                            .text_color(palette.text_bright)
                            .child(self.payload.label.clone()),
                    ),
            )
            .when_some(self.payload.group_count, |row, count| {
                row.child(
                    div()
                        .px(px(6.0))
                        .py(px(1.0))
                        .rounded(px(99.0))
                        .bg(palette.tint(palette.accent, 0.22))
                        .text_size(px(11.0))
                        .font_semibold()
                        .text_color(palette.text_accent)
                        .child(format!("{count}")),
                )
            })
    }
}

/// Renders the spring-gliding Oxide insertion rail (`6px` dot + `2px` accent bar inside a soft lane).
pub fn render_drop_indicator(
    scope_id: u64,
    target_y: f32,
    visible: bool,
    palette: &OxidePalette,
) -> AnyElement {
    let top_px = px(target_y - INDICATOR_HEIGHT_PX * 0.5);
    let accent = palette.accent;
    let dot_color = palette.text_accent;
    let lane_bg = palette.tint(accent, 0.14);

    let rail = h_flex()
        .relative()
        .size_full()
        .px(px(2.0))
        .items_center()
        .rounded(px(4.0))
        .bg(lane_bg)
        .when(visible, |el| {
            el.child(
                div()
                    .id("sidebar-drop-indicator")
                    .test_support()
                    .absolute()
                    .inset_0(),
            )
        })
        .child(
            div()
                .size(px(6.0))
                .flex_shrink_0()
                .rounded_full()
                .bg(dot_color),
        )
        .child(div().flex_1().h(px(2.0)).rounded_r(px(2.0)).bg(accent))
        .with_spring(
            ("sidebar-drop-indicator-opacity", scope_id),
            SpringAnimation::new(FADE_SPRING).to(visible).from(false),
            |el, phase| el.opacity(phase.0.clamp(0.0, 1.0)),
        );

    div()
        .absolute()
        .left_0()
        .right_0()
        .h(px(INDICATOR_HEIGHT_PX))
        .child(rail)
        .with_spring(
            ("sidebar-drop-indicator-y", scope_id),
            SpringAnimation::new(SLIDE_SPRING)
                .to(top_px)
                .from(top_px)
                .with_epsilon(0.25),
            |el, top| el.top(top),
        )
        .into_any_element()
}

/// Renders a crisp one-shot accent arrival wash on the newly landed row or group header.
pub fn render_drop_flash(generation: u64, palette: &OxidePalette) -> AnyElement {
    div()
        .absolute()
        .inset_0()
        .rounded(px(6.0))
        .bg(palette.tint(palette.accent, 0.24))
        .border_1()
        .border_color(palette.accent.opacity(0.55))
        .with_animation(
            ("sidebar-drop-flash", generation),
            Animation::new(DROP_FLASH_DURATION).with_easing(ease_out_quint()),
            |el, delta| el.opacity((1.0 - delta).clamp(0.0, 1.0)),
        )
        .into_any_element()
}

/// Wraps a sidebar row or group in spring-animated top/bottom margins that part open
/// around `active_slot` during a drag and snap closed when the drag ends.
#[allow(clippy::too_many_arguments)]
pub fn wrap_parting_slot(
    mt_prefix: &'static str,
    mb_prefix: &'static str,
    item_key: u64,
    index: usize,
    count: usize,
    active_slot: Option<usize>,
    is_scope_dragging: bool,
    child: AnyElement,
) -> AnyElement {
    let (target_mt, target_mb) = match active_slot {
        Some(slot) if slot == index => (PART_GAP_PX, 0.0),
        Some(slot) if slot == count && index + 1 == count => (0.0, PART_GAP_PX),
        _ => (0.0, 0.0),
    };
    let playback = if is_scope_dragging {
        SpringPlayback::Running
    } else {
        SpringPlayback::Completed
    };

    let inner = div().w_full().child(child).with_spring(
        (mb_prefix, item_key),
        SpringAnimation::new(PART_SPRING)
            .to(px(target_mb))
            .from(px(0.0))
            .with_epsilon(0.25)
            .playback(playback),
        |el, mb| el.mb(mb),
    );

    div()
        .w_full()
        .child(inner)
        .with_spring(
            (mt_prefix, item_key),
            SpringAnimation::new(PART_SPRING)
                .to(px(target_mt))
                .from(px(0.0))
                .with_epsilon(0.25)
                .playback(playback),
            |el, mt| el.mt(mt),
        )
        .into_any_element()
}
