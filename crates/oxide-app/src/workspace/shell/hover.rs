//! Temporary side panels. Only an explicit toggle changes the workspace layout.
use std::time::{Duration, Instant};

use gpui_kit::component::WindowExt as _;
use gpui_kit::{
    App, Bounds, Context, DispatchPhase, InteractiveElement as _, IntoElement, MouseDownEvent,
    MouseExitEvent, MouseMoveEvent, MouseUpEvent, ParentElement as _, Pixels, Point, Styled as _,
    Task, TestSupportExt as _, Window, canvas, div, px,
};
use oxide_ui::preferences::PanelHover;

use super::WorkspaceShell;
pub(super) use crate::workspace::panel_layout::LayoutPriority as Side;
use crate::workspace::panel_layout::WorkspaceLayout;

const EDGE: f32 = 6.;
const DWELL: Duration = Duration::from_millis(150);
const GRACE: Duration = Duration::from_millis(300);
const OPEN: Duration = Duration::from_millis(180);
const CLOSE: Duration = Duration::from_millis(150);

#[derive(Clone, Copy)]
struct Preview {
    side: Side,
    started: Instant,
    closing: bool,
    from: f32,
}

impl Preview {
    fn fraction(self, now: Instant, reduced: bool) -> f32 {
        let duration = if self.closing { CLOSE } else { OPEN };
        let t = if reduced {
            1.
        } else {
            (now.duration_since(self.started).as_secs_f32() / duration.as_secs_f32()).min(1.)
        };
        if self.closing {
            self.from * (1. - t * t)
        } else {
            1. - (1. - self.from) * (1. - t).powi(3)
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Intent {
    Reveal(Side),
    Dismiss,
}

#[derive(Default)]
pub(super) struct PanelHoverState {
    preview: Option<Preview>,
    pending: Option<(Intent, Task<()>)>,
    /// Resume dismissal after editing or using a menu, even if the pointer stays still.
    deferred_dismissal: bool,
}

impl PanelHoverState {
    pub(super) fn shows(&self, side: Side) -> bool {
        self.preview.is_some_and(|p| p.side == side)
    }
}

fn available(side: Side, layout: WorkspaceLayout, prefs: PanelHover) -> bool {
    match side {
        Side::Sidebar => prefs.sidebar && !layout.sidebar_visible,
        Side::Tools => prefs.dock && !layout.tools_visible,
    }
}

fn width(side: Side, layout: WorkspaceLayout) -> f32 {
    match side {
        Side::Sidebar => layout.sidebar.value,
        Side::Tools => layout.tools.value,
    }
}

impl WorkspaceShell {
    /// Observe the workspace without adding a hitbox over the scrollbar or resize handles.
    pub(super) fn edge_listener(
        &self,
        layout: WorkspaceLayout,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let shell = cx.entity().downgrade();
        let prefs = PanelHover::read(cx);
        let preview = self.hover.preview;
        canvas(
            |_, _, _| {},
            move |bounds: Bounds<Pixels>, _, window, _| {
                if !available(Side::Sidebar, layout, prefs)
                    && !available(Side::Tools, layout, prefs)
                {
                    return;
                }
                let pointer = move |position: Option<Point<Pixels>>,
                                    pressed: bool,
                                    window: &mut Window,
                                    cx: &mut App| {
                    let inside = position.filter(|p| bounds.contains(p));
                    let target = inside.and_then(|p| {
                        [Side::Sidebar, Side::Tools].into_iter().find(|&side| {
                            if !available(side, layout, prefs) {
                                return false;
                            }
                            let distance = match side {
                                Side::Sidebar => p.x - bounds.left(),
                                Side::Tools => bounds.right() - p.x,
                            };
                            let limit = if preview.is_some_and(|v| v.side == side) {
                                width(side, layout)
                            } else {
                                EDGE
                            };
                            distance <= px(limit)
                        })
                    });
                    let _updated = shell.update(cx, |shell, cx| {
                        shell.hover_target(target, pressed, window, cx);
                    });
                };
                let moved = pointer.clone();
                window.on_mouse_event(move |ev: &MouseMoveEvent, phase, window, cx| {
                    if phase == DispatchPhase::Capture {
                        moved(Some(ev.position), ev.pressed_button.is_some(), window, cx);
                    }
                });
                let down = pointer.clone();
                window.on_mouse_event(move |ev: &MouseDownEvent, phase, window, cx| {
                    if phase == DispatchPhase::Capture {
                        down(Some(ev.position), true, window, cx);
                    }
                });
                let up = pointer.clone();
                window.on_mouse_event(move |ev: &MouseUpEvent, phase, window, cx| {
                    if phase == DispatchPhase::Capture {
                        up(Some(ev.position), false, window, cx);
                    }
                });
                window.on_mouse_event(move |_: &MouseExitEvent, phase, window, cx| {
                    if phase == DispatchPhase::Capture {
                        pointer(None, false, window, cx);
                    }
                });
            },
        )
        .absolute()
        .inset_0()
    }

    pub(super) fn resume_hover_dismissal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.hover.deferred_dismissal && self.window_handle == window.window_handle() {
            self.hover_target(None, false, window, cx);
        }
    }

    fn hover_target(
        &mut self,
        target: Option<Side>,
        pressed: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let preview = self.hover.preview;
        self.hover.deferred_dismissal = false;
        let intent = if pressed {
            None
        } else if let Some(side) = target {
            if let Some(p) = preview.filter(|p| p.side == side) {
                if p.closing {
                    let now = cx.background_executor().now();
                    self.hover.preview = Some(Preview {
                        side,
                        started: now,
                        closing: false,
                        from: p.fraction(now, cx.reduce_motion()),
                    });
                    cx.notify();
                }
                None
            } else {
                Some(Intent::Reveal(side))
            }
        } else {
            preview.filter(|p| !p.closing).map(|_| Intent::Dismiss)
        };
        if self.hover.pending.as_ref().map(|(i, _)| *i) == intent {
            return;
        }
        // Dropping the previous task cancels a stale dwell or dismissal.
        self.hover.pending = intent.map(|intent| {
            let task = cx.spawn_in(window, async move |this, cx| {
                let delay = match intent {
                    Intent::Reveal(_) => DWELL,
                    Intent::Dismiss => GRACE,
                };
                cx.background_executor().timer(delay).await;
                let _updated = this.update_in(cx, |shell, window, cx| {
                    shell.hover.pending = None;
                    shell.apply_hover(intent, window, cx);
                });
            });
            (intent, task)
        });
    }

    fn apply_hover(&mut self, intent: Intent, window: &mut Window, cx: &mut Context<Self>) {
        let contexts = window.context_stack();
        if cx.has_active_drag() {
            return;
        }
        if window.has_active_dialog(cx)
            || self.focus_before_palette.is_some()
            || contexts.iter().any(|c| c.contains("PopupMenu"))
            || (contexts.iter().any(|c| c.contains("PanelPreview"))
                && contexts.iter().any(|c| c.contains("Input")))
        {
            self.hover.deferred_dismissal = self.hover.preview.is_some();
            return;
        }
        let now = cx.background_executor().now();
        match intent {
            Intent::Reveal(side) => {
                let m = self.model.read(cx);
                let layout = m.panel_layout(window.viewport_size().width.into());
                if m.show_settings || !available(side, layout, PanelHover::read(cx)) {
                    return;
                }
                self.hover.preview = Some(Preview {
                    side,
                    started: now,
                    closing: false,
                    from: 0.,
                });
                self.sync_children(window, cx);
            }
            Intent::Dismiss => {
                if let Some(p) = self.hover.preview {
                    self.hover.preview = Some(Preview {
                        closing: true,
                        started: now,
                        from: p.fraction(now, cx.reduce_motion()),
                        ..p
                    });
                }
            }
        }
        cx.notify();
    }

    pub(super) fn prepare_preview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.hover.preview.is_none() && self.hover.pending.is_none() {
            return;
        }
        let m = self.model.read(cx);
        let layout = m.panel_layout(window.viewport_size().width.into());
        let prefs = PanelHover::read(cx);
        if m.show_settings || self.hover.pending.as_ref().is_some_and(|(intent, _)| {
            matches!(intent, Intent::Reveal(side) if !available(*side, layout, prefs))
        }) {
            self.hover.pending = None;
        }
        let Some(p) = self.hover.preview else { return };
        let progress = p.fraction(cx.background_executor().now(), cx.reduce_motion());
        if m.show_settings || !available(p.side, layout, prefs) || (p.closing && progress <= 0.) {
            self.hover.preview = None;
            self.hover.deferred_dismissal = false;
            self.sync_children(window, cx);
        } else if p.closing || progress < 1. {
            window.request_animation_frame();
        }
    }

    pub(super) fn panel_preview(
        &self,
        layout: WorkspaceLayout,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement> {
        let preview = self.hover.preview?;
        let fraction = preview.fraction(cx.background_executor().now(), cx.reduce_motion());
        let width = width(preview.side, layout);
        let offset = px((fraction - 1.) * width);
        let layer = div()
            .id("panel-preview")
            .test_support()
            .key_context("PanelPreview")
            .absolute()
            .top_0()
            .h_full()
            .w(px(width))
            .occlude()
            .shadow_lg();
        Some(match preview.side {
            Side::Sidebar => layer
                .left(offset)
                .child(self.render_sidebar(width, window, cx)),
            Side::Tools => layer
                .right(offset)
                .child(self.render_right_dock(width, window, cx)),
        })
    }
}
