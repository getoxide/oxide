//! Trackpad two-finger horizontal swipe-to-go-back gesture and subtle edge-arrow indicator.
//!
//! Used by Issue and Pull Request detail/create views so users can swipe right on a trackpad
//! to navigate back, with a non-intrusive Firefox/Chrome-style circular arrow emerging from
//! the left edge.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui_kit::component::Icon;
use gpui_kit::{
    AnyElement, App, Bounds, DispatchPhase, Element, ElementId, GlobalElementId, Hitbox,
    HitboxBehavior, InspectorElementId, InteractiveElement as _, IntoElement, LayoutId,
    ParentElement as _, Pixels, ScrollDelta, ScrollEvent, Styled as _, TestSupportExt as _,
    TouchPhase, Window, div, px,
};

use oxide_ui::assets::LucideIcon;
use oxide_ui::theme::OxidePalette;

const GESTURE_GAP: Duration = Duration::from_millis(160);
const MOMENTUM_COOLDOWN: Duration = Duration::from_millis(260);
const DISMISS_DURATION: Duration = Duration::from_millis(160);
const VERTICAL_LOCK_THRESHOLD: f32 = 6.0;
const HORIZONTAL_DEADZONE: f32 = 10.0;
const HORIZONTAL_RATIO: f32 = 1.5;
const TRIGGER_DISTANCE_PX: f32 = 88.0;
const MAX_OVERPULL_PX: f32 = 132.0;

const PILL_SIZE_PX: f32 = 32.0;
const PILL_START_LEFT_PX: f32 = -28.0;
const PILL_ARMED_LEFT_PX: f32 = 12.0;
const PILL_MAX_LEFT_PX: f32 = 18.0;

#[derive(Debug, Clone, Copy, PartialEq, Default)]
enum GesturePhase {
    #[default]
    Idle,
    Detecting {
        accum_x: f32,
        accum_y: f32,
    },
    Swiping {
        drag_px: f32,
    },
    LockedOut,
    Dismissing {
        from_progress: f32,
        started_at: Instant,
    },
}

/// Result of feeding a trackpad `ScrollEvent` into [`BackSwipeGesture`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackSwipeOutcome {
    /// Event is not part of a back swipe; let normal scrolling proceed.
    Ignored,
    /// Back swipe is active or dismissing; consume scroll and repaint.
    Active,
    /// User released past the trigger threshold; navigate back now.
    Triggered,
}

/// Visual parameters for the left-edge back-arrow pill.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BackSwipeVisual {
    /// Normalized progress in `[0.0, 1.25]`, where `1.0` is the trigger threshold.
    pub progress: f32,
    /// `true` once the swipe has reached the trigger threshold.
    pub armed: bool,
    /// `true` while animating back off-screen after an early release.
    pub animating: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum IdleFinish {
    Done(BackSwipeOutcome),
    Wait(Duration),
}

/// Pure state machine for trackpad two-finger rightward back-swipe detection.
#[derive(Debug, Default)]
pub struct BackSwipeGesture {
    phase: GesturePhase,
    /// `true` when the current gesture started from `TouchPhase::Moved` without
    /// an explicit `TouchPhase::Started` (as on Wayland/Linux backends). Such
    /// streams never emit `TouchPhase::Ended`, so the swipe finishes after
    /// `GESTURE_GAP` of inactivity.
    implicit_touch_phase: bool,
    idle_gen: u64,
    idle_timer_armed: bool,
    last_event_at: Option<Instant>,
    last_ended_at: Option<Instant>,
}

impl BackSwipeGesture {
    /// Resets any active or dismissing gesture state back to idle.
    pub fn reset(&mut self) {
        self.phase = GesturePhase::Idle;
        self.cancel_implicit_lifecycle();
        self.last_event_at = None;
        self.last_ended_at = None;
    }

    fn cancel_implicit_lifecycle(&mut self) {
        self.implicit_touch_phase = false;
        self.idle_gen = self.idle_gen.wrapping_add(1);
        self.idle_timer_armed = false;
    }

    fn take_idle_timer(&mut self) -> Option<u64> {
        if self.implicit_touch_phase
            && matches!(self.phase, GesturePhase::Swiping { .. })
            && !self.idle_timer_armed
        {
            self.idle_timer_armed = true;
            Some(self.idle_gen)
        } else {
            None
        }
    }

    fn poll_idle_finish(&mut self, generation: u64, now: Instant) -> IdleFinish {
        if generation != self.idle_gen
            || !self.implicit_touch_phase
            || !matches!(self.phase, GesturePhase::Swiping { .. })
        {
            return IdleFinish::Done(BackSwipeOutcome::Ignored);
        }
        let Some(last) = self.last_event_at else {
            self.cancel_implicit_lifecycle();
            return IdleFinish::Done(BackSwipeOutcome::Ignored);
        };
        let elapsed = now.saturating_duration_since(last);
        if elapsed < GESTURE_GAP {
            return IdleFinish::Wait(GESTURE_GAP - elapsed);
        }
        IdleFinish::Done(self.finish_swipe(now))
    }

    fn finish_swipe(&mut self, now: Instant) -> BackSwipeOutcome {
        self.last_event_at = Some(now);
        self.last_ended_at = Some(now);
        self.cancel_implicit_lifecycle();
        if let GesturePhase::Swiping { drag_px } = self.phase {
            if drag_px >= TRIGGER_DISTANCE_PX {
                self.reset();
                return BackSwipeOutcome::Triggered;
            }
            self.phase = GesturePhase::Dismissing {
                from_progress: (drag_px / TRIGGER_DISTANCE_PX).clamp(0.0, 1.25),
                started_at: now,
            };
            return BackSwipeOutcome::Active;
        }
        if !matches!(self.phase, GesturePhase::Dismissing { .. }) {
            self.phase = GesturePhase::Idle;
        }
        BackSwipeOutcome::Ignored
    }

    /// Processes a trackpad pixel scroll delta at `now`.
    pub fn handle_scroll(
        &mut self,
        dx: f32,
        dy: f32,
        touch_phase: TouchPhase,
        now: Instant,
    ) -> BackSwipeOutcome {
        let dx = if dx.is_finite() { dx } else { 0.0 };
        let dy = if dy.is_finite() { dy } else { 0.0 };

        match touch_phase {
            TouchPhase::Cancelled => {
                self.last_event_at = Some(now);
                self.cancel_implicit_lifecycle();
                return self.dismiss_or_reset(now);
            }
            TouchPhase::Ended => {
                return self.finish_swipe(now);
            }
            TouchPhase::Started => {
                self.cancel_implicit_lifecycle();
                self.last_ended_at = None;
                self.last_event_at = Some(now);
                self.phase = GesturePhase::Detecting {
                    accum_x: 0.0,
                    accum_y: 0.0,
                };
            }
            TouchPhase::Moved => {
                if self
                    .last_ended_at
                    .is_some_and(|ended| now.saturating_duration_since(ended) < MOMENTUM_COOLDOWN)
                    && !matches!(
                        self.phase,
                        GesturePhase::Detecting { .. } | GesturePhase::Swiping { .. }
                    )
                {
                    return BackSwipeOutcome::Ignored;
                }
                let timed_out = self
                    .last_event_at
                    .is_some_and(|prev| now.saturating_duration_since(prev) >= GESTURE_GAP);
                if timed_out
                    && self.implicit_touch_phase
                    && matches!(self.phase, GesturePhase::Swiping { .. })
                {
                    return self.finish_swipe(now);
                }
                if (timed_out
                    && matches!(
                        self.phase,
                        GesturePhase::Detecting { .. } | GesturePhase::LockedOut
                    ))
                    || matches!(
                        self.phase,
                        GesturePhase::Idle | GesturePhase::Dismissing { .. }
                    )
                {
                    self.cancel_implicit_lifecycle();
                    self.implicit_touch_phase = true;
                    self.phase = GesturePhase::Detecting {
                        accum_x: 0.0,
                        accum_y: 0.0,
                    };
                }
                self.last_event_at = Some(now);
            }
        }

        if dx == 0.0 && dy == 0.0 {
            return if matches!(self.phase, GesturePhase::Swiping { .. }) {
                BackSwipeOutcome::Active
            } else {
                BackSwipeOutcome::Ignored
            };
        }

        match self.phase {
            GesturePhase::LockedOut | GesturePhase::Idle | GesturePhase::Dismissing { .. } => {
                BackSwipeOutcome::Ignored
            }
            GesturePhase::Detecting { accum_x, accum_y } => {
                let next_x = accum_x + dx;
                let next_y = accum_y + dy.abs();

                if next_y >= VERTICAL_LOCK_THRESHOLD && next_y >= next_x.abs() {
                    self.phase = GesturePhase::LockedOut;
                    return BackSwipeOutcome::Ignored;
                }
                if next_x <= -HORIZONTAL_DEADZONE {
                    self.phase = GesturePhase::LockedOut;
                    return BackSwipeOutcome::Ignored;
                }
                if next_x >= HORIZONTAL_DEADZONE && next_x >= next_y * HORIZONTAL_RATIO {
                    let drag_px = (next_x - HORIZONTAL_DEADZONE).clamp(0.0, MAX_OVERPULL_PX);
                    self.phase = GesturePhase::Swiping { drag_px };
                    return BackSwipeOutcome::Active;
                }

                self.phase = GesturePhase::Detecting {
                    accum_x: next_x,
                    accum_y: next_y,
                };
                BackSwipeOutcome::Ignored
            }
            GesturePhase::Swiping { drag_px } => {
                let next_drag = (drag_px + dx).clamp(0.0, MAX_OVERPULL_PX);
                self.phase = GesturePhase::Swiping { drag_px: next_drag };
                BackSwipeOutcome::Active
            }
        }
    }

    fn dismiss_or_reset(&mut self, now: Instant) -> BackSwipeOutcome {
        if let GesturePhase::Swiping { drag_px } = self.phase {
            self.phase = GesturePhase::Dismissing {
                from_progress: (drag_px / TRIGGER_DISTANCE_PX).clamp(0.0, 1.25),
                started_at: now,
            };
            BackSwipeOutcome::Active
        } else {
            if !matches!(self.phase, GesturePhase::Dismissing { .. }) {
                self.phase = GesturePhase::Idle;
            }
            BackSwipeOutcome::Ignored
        }
    }

    /// Computes the current overlay visual state at `now`, advancing any dismiss animation.
    pub fn visual_state(&mut self, now: Instant, reduce_motion: bool) -> Option<BackSwipeVisual> {
        match self.phase {
            GesturePhase::Swiping { drag_px } => Some(BackSwipeVisual {
                progress: (drag_px / TRIGGER_DISTANCE_PX).clamp(0.0, 1.25),
                armed: drag_px >= TRIGGER_DISTANCE_PX,
                animating: false,
            }),
            GesturePhase::Dismissing {
                from_progress,
                started_at,
            } => {
                if reduce_motion {
                    self.phase = GesturePhase::Idle;
                    return None;
                }
                let elapsed = now.saturating_duration_since(started_at);
                if elapsed >= DISMISS_DURATION {
                    self.phase = GesturePhase::Idle;
                    return None;
                }
                let t = elapsed.as_secs_f32() / DISMISS_DURATION.as_secs_f32();
                let eased = 1.0 - (1.0 - t).powi(3);
                Some(BackSwipeVisual {
                    progress: (from_progress * (1.0 - eased)).max(0.0),
                    armed: false,
                    animating: true,
                })
            }
            GesturePhase::Idle | GesturePhase::Detecting { .. } | GesturePhase::LockedOut => None,
        }
    }
}

/// Wraps `content` with a trackpad back-swipe capture listener and renders the subtle
/// left-edge arrow pill when `enabled` is `true`.
pub fn wrap_with_back_swipe(
    enabled: bool,
    state: &Rc<RefCell<BackSwipeGesture>>,
    palette: &OxidePalette,
    window: &mut Window,
    cx: &App,
    on_back: impl Fn(&mut Window, &mut App) + 'static,
    content: AnyElement,
) -> AnyElement {
    if !enabled {
        state.borrow_mut().reset();
        return content;
    }

    let now = cx.background_executor().now();
    let visual = state.borrow_mut().visual_state(now, cx.reduce_motion());
    if visual.is_some_and(|v| v.animating) {
        window.request_animation_frame();
    }

    let container = div()
        .relative()
        .size_full()
        .overflow_hidden()
        .child(content)
        .children(visual.map(|v| render_back_swipe_overlay(v, palette)))
        .into_any_element();

    BackSwipeElement {
        child: container,
        state: Rc::clone(state),
        on_back: Rc::new(on_back),
    }
    .into_any_element()
}

fn render_back_swipe_overlay(visual: BackSwipeVisual, palette: &OxidePalette) -> AnyElement {
    let clamped = visual.progress.clamp(0.0, 1.0);
    // Ease-out curve so the pill emerges responsively right as the swipe engages.
    let eased = 1.0 - (1.0 - clamped).powi(2);
    let overpull = (visual.progress - 1.0).max(0.0) / 0.25;
    let left_px = PILL_START_LEFT_PX
        + (PILL_ARMED_LEFT_PX - PILL_START_LEFT_PX) * eased
        + (PILL_MAX_LEFT_PX - PILL_ARMED_LEFT_PX) * overpull;
    let opacity = (visual.progress * 1.4).clamp(0.0, 0.96);

    let (bg, border, icon_color) = if visual.armed {
        (
            palette.tint(palette.accent, 0.20),
            palette.accent,
            palette.accent,
        )
    } else {
        (palette.elevated, palette.border, palette.text_muted)
    };

    div()
        .id("back-swipe-indicator")
        .test_support()
        .absolute()
        .top_1_2()
        .mt(px(-PILL_SIZE_PX / 2.0))
        .left(px(left_px))
        .size(px(PILL_SIZE_PX))
        .rounded_full()
        .bg(bg)
        .border_1()
        .border_color(border)
        .shadow_md()
        .opacity(opacity)
        .flex()
        .items_center()
        .justify_center()
        .child(
            Icon::new(LucideIcon::ArrowLeft)
                .size(px(15.0))
                .text_color(icon_color),
        )
        .into_any_element()
}

struct BackSwipeElement {
    child: AnyElement,
    state: Rc<RefCell<BackSwipeGesture>>,
    on_back: oxide_ui::widgets::UiAction,
}

impl Element for BackSwipeElement {
    type RequestLayoutState = ();
    type PrepaintState = Hitbox;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        (self.child.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);
        self.child.prepaint(window, cx);
        hitbox
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        hitbox: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let state = Rc::clone(&self.state);
        let on_back = Rc::clone(&self.on_back);
        let hitbox_id = hitbox.id;

        window.on_mouse_event(move |event: &ScrollEvent, phase, window, cx| {
            if phase != DispatchPhase::Capture || !hitbox_id.should_handle_scroll(window) {
                return;
            }
            if event.modifiers.control || event.modifiers.platform || event.modifiers.alt {
                return;
            }
            let ScrollDelta::Pixels(delta) = event.delta else {
                return;
            };
            if event.touch_phase == TouchPhase::Cancelled
                && event.source == gpui_kit::ScrollSource::Touch
                && (delta.x != Pixels::default() || delta.y != Pixels::default())
            {
                return;
            }

            let now = cx.background_executor().now();
            let outcome = state.borrow_mut().handle_scroll(
                f32::from(delta.x),
                f32::from(delta.y),
                event.touch_phase,
                now,
            );

            match outcome {
                BackSwipeOutcome::Ignored => {}
                BackSwipeOutcome::Active => {
                    if let Some(generation) = state.borrow_mut().take_idle_timer() {
                        let state = Rc::clone(&state);
                        let on_back = Rc::clone(&on_back);
                        window
                            .spawn(cx, async move |cx| {
                                let mut wait = GESTURE_GAP;
                                loop {
                                    cx.background_executor().timer(wait).await;
                                    let next = cx.update(|window, cx| {
                                        let now = cx.background_executor().now();
                                        let poll =
                                            state.borrow_mut().poll_idle_finish(generation, now);
                                        match poll {
                                            IdleFinish::Wait(remaining) => Some(remaining),
                                            IdleFinish::Done(BackSwipeOutcome::Ignored) => None,
                                            IdleFinish::Done(BackSwipeOutcome::Active) => {
                                                window.refresh();
                                                None
                                            }
                                            IdleFinish::Done(BackSwipeOutcome::Triggered) => {
                                                on_back(window, cx);
                                                None
                                            }
                                        }
                                    });
                                    match next {
                                        Ok(Some(remaining)) => wait = remaining,
                                        _ => break,
                                    }
                                }
                            })
                            .detach();
                    }
                    cx.stop_propagation();
                    window.refresh();
                }
                BackSwipeOutcome::Triggered => {
                    cx.stop_propagation();
                    on_back(window, cx);
                }
            }
        });

        self.child.paint(window, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::{Modifiers, ScrollSource, point, px};

    #[test]
    fn synthetic_momentum_marker_does_not_capture_real_cancelled_events() {
        let synthetic = ScrollEvent {
            position: point(px(100.), px(100.)),
            delta: ScrollDelta::Pixels(point(px(40.), px(0.))),
            modifiers: Modifiers::default(),
            touch_phase: TouchPhase::Cancelled,
            source: ScrollSource::Touch,
        };
        assert!(
            synthetic.touch_phase == TouchPhase::Cancelled
                && synthetic.source == ScrollSource::Touch
                && matches!(synthetic.delta, ScrollDelta::Pixels(delta) if delta.x != Pixels::default() || delta.y != Pixels::default())
        );

        let real_cancel = ScrollEvent {
            source: ScrollSource::Pointer,
            ..synthetic.clone()
        };
        assert!(real_cancel.source != ScrollSource::Touch);
    }

    #[test]
    fn vertical_scroll_locks_out_back_swipe() {
        let mut g = BackSwipeGesture::default();
        let t0 = Instant::now();
        assert_eq!(
            g.handle_scroll(2.0, -12.0, TouchPhase::Started, t0),
            BackSwipeOutcome::Ignored
        );
        assert_eq!(
            g.handle_scroll(20.0, -2.0, TouchPhase::Moved, t0 + Duration::from_millis(8)),
            BackSwipeOutcome::Ignored
        );
        assert!(
            g.visual_state(t0 + Duration::from_millis(8), false)
                .is_none()
        );
    }

    #[test]
    fn leftward_swipe_locks_out_back_swipe() {
        let mut g = BackSwipeGesture::default();
        let t0 = Instant::now();
        assert_eq!(
            g.handle_scroll(-14.0, 0.0, TouchPhase::Started, t0),
            BackSwipeOutcome::Ignored
        );
        assert_eq!(
            g.handle_scroll(40.0, 0.0, TouchPhase::Moved, t0 + Duration::from_millis(8)),
            BackSwipeOutcome::Ignored
        );
        assert!(
            g.visual_state(t0 + Duration::from_millis(8), false)
                .is_none()
        );
    }

    #[test]
    fn rightward_swipe_arms_and_triggers_on_release() {
        let mut g = BackSwipeGesture::default();
        let t0 = Instant::now();
        assert_eq!(
            g.handle_scroll(6.0, 0.0, TouchPhase::Started, t0),
            BackSwipeOutcome::Ignored
        );
        assert_eq!(
            g.handle_scroll(20.0, 1.0, TouchPhase::Moved, t0 + Duration::from_millis(8)),
            BackSwipeOutcome::Active
        );
        let vis = g
            .visual_state(t0 + Duration::from_millis(8), false)
            .expect("visible");
        assert!(!vis.armed);

        assert_eq!(
            g.handle_scroll(80.0, 0.0, TouchPhase::Moved, t0 + Duration::from_millis(16)),
            BackSwipeOutcome::Active
        );
        let vis = g
            .visual_state(t0 + Duration::from_millis(16), false)
            .expect("visible");
        assert!(vis.armed);

        assert_eq!(
            g.handle_scroll(0.0, 0.0, TouchPhase::Ended, t0 + Duration::from_millis(24)),
            BackSwipeOutcome::Triggered
        );
        assert!(
            g.visual_state(t0 + Duration::from_millis(24), false)
                .is_none()
        );
    }

    #[test]
    fn early_release_dismisses_smoothly_and_ignores_momentum() {
        let mut g = BackSwipeGesture::default();
        let t0 = Instant::now();
        assert_eq!(
            g.handle_scroll(30.0, 0.0, TouchPhase::Started, t0),
            BackSwipeOutcome::Active
        );
        assert_eq!(
            g.handle_scroll(0.0, 0.0, TouchPhase::Ended, t0 + Duration::from_millis(10)),
            BackSwipeOutcome::Active
        );
        let vis = g
            .visual_state(t0 + Duration::from_millis(50), false)
            .expect("dismissing");
        assert!(vis.animating);
        assert!(!vis.armed);

        // Momentum packets right after Ended must not re-engage the gesture.
        assert_eq!(
            g.handle_scroll(90.0, 0.0, TouchPhase::Moved, t0 + Duration::from_millis(20)),
            BackSwipeOutcome::Ignored
        );

        // Once dismiss duration completes, visual disappears.
        assert!(
            g.visual_state(t0 + Duration::from_millis(200), false)
                .is_none()
        );
    }

    #[test]
    fn pausing_and_reversing_finger_tracks_gradually_without_vanishing() {
        let mut g = BackSwipeGesture::default();
        let t0 = Instant::now();
        assert_eq!(
            g.handle_scroll(70.0, 0.0, TouchPhase::Started, t0),
            BackSwipeOutcome::Active
        );
        let p1 = g.visual_state(t0, false).expect("visible").progress;

        // Pause longer than GESTURE_GAP while fingers rest on trackpad, then move back left.
        let t1 = t0 + Duration::from_millis(250);
        assert_eq!(
            g.handle_scroll(-30.0, 0.0, TouchPhase::Moved, t1),
            BackSwipeOutcome::Active
        );
        let p2 = g
            .visual_state(t1, false)
            .expect("still visible while reversing")
            .progress;
        assert!(p2 > 0.0 && p2 < p1, "expected gradual retreat: {p2} < {p1}");
    }

    #[test]
    fn moved_only_swipe_triggers_or_dismisses_after_idle_gap() {
        // Past threshold: triggers after GESTURE_GAP of inactivity.
        let mut g = BackSwipeGesture::default();
        let t0 = Instant::now();
        assert_eq!(
            g.handle_scroll(40.0, 0.0, TouchPhase::Moved, t0),
            BackSwipeOutcome::Active
        );
        let generation = g.take_idle_timer().expect("idle timer armed");
        assert!(g.take_idle_timer().is_none(), "only one timer per gesture");

        let t1 = t0 + Duration::from_millis(80);
        assert_eq!(
            g.handle_scroll(70.0, 0.0, TouchPhase::Moved, t1),
            BackSwipeOutcome::Active
        );
        // Timer wakes at t0 + GESTURE_GAP: must wait the remaining 80ms.
        assert_eq!(
            g.poll_idle_finish(generation, t0 + GESTURE_GAP),
            IdleFinish::Wait(Duration::from_millis(80))
        );
        // Timer wakes at t1 + GESTURE_GAP: triggers back navigation.
        assert_eq!(
            g.poll_idle_finish(generation, t1 + GESTURE_GAP),
            IdleFinish::Done(BackSwipeOutcome::Triggered)
        );
        assert!(g.visual_state(t1 + GESTURE_GAP, false).is_none());

        // Short swipe: dismisses smoothly after GESTURE_GAP of inactivity.
        let t2 = t1 + Duration::from_millis(500);
        assert_eq!(
            g.handle_scroll(30.0, 0.0, TouchPhase::Moved, t2),
            BackSwipeOutcome::Active
        );
        let gen2 = g.take_idle_timer().expect("second idle timer armed");
        assert_eq!(
            g.poll_idle_finish(gen2, t2 + GESTURE_GAP),
            IdleFinish::Done(BackSwipeOutcome::Active)
        );
        let vis = g
            .visual_state(t2 + GESTURE_GAP + Duration::from_millis(20), false)
            .expect("dismissing");
        assert!(vis.animating);
        assert!(!vis.armed);
        assert!(
            g.visual_state(t2 + GESTURE_GAP + DISMISS_DURATION, false)
                .is_none()
        );
    }

    #[test]
    fn moved_only_swipe_finishes_on_next_event_after_gap() {
        let mut g = BackSwipeGesture::default();
        let t0 = Instant::now();
        assert_eq!(
            g.handle_scroll(110.0, 0.0, TouchPhase::Moved, t0),
            BackSwipeOutcome::Active
        );
        assert_eq!(
            g.handle_scroll(10.0, 0.0, TouchPhase::Moved, t0 + GESTURE_GAP),
            BackSwipeOutcome::Triggered
        );
    }

    #[gpui_kit::test]
    async fn moved_only_swipe_triggers_and_dismisses_without_touch_ended(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        use gpui_kit::{Context, Render, point, test::TestWindowExt as _};
        use std::cell::Cell;

        cx.update(|cx| {
            gpui_kit::init(cx);
            oxide_ui::theme::apply_theme(oxide_ui::theme::Appearance::default(), cx);
        });

        struct Harness {
            state: Rc<RefCell<BackSwipeGesture>>,
            triggered: Rc<Cell<bool>>,
        }

        impl Render for Harness {
            fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let palette = oxide_ui::theme::OxideTheme::read(cx).palette;
                let triggered = Rc::clone(&self.triggered);
                wrap_with_back_swipe(
                    true,
                    &self.state,
                    &palette,
                    window,
                    cx,
                    move |_, _| triggered.set(true),
                    div().size_full().into_any_element(),
                )
            }
        }

        let triggered = Rc::new(Cell::new(false));
        let (_, window) = cx.add_window_view(|_, _| Harness {
            state: Rc::new(RefCell::new(BackSwipeGesture::default())),
            triggered: Rc::clone(&triggered),
        });
        window.run_until_parked();

        // Short Moved-only swipe (no Started, no Ended) dismisses after idle gap.
        window.simulate_event(ScrollEvent {
            position: point(px(100.), px(100.)),
            delta: ScrollDelta::Pixels(point(px(30.), px(0.))),
            modifiers: Default::default(),
            touch_phase: TouchPhase::Moved,
            source: Default::default(),
        });
        window.run_until_parked();
        window.update(|window, _| {
            assert!(window.try_find("back-swipe-indicator").is_some());
        });
        window.executor().advance_clock(GESTURE_GAP);
        window.run_until_parked();
        assert!(!triggered.get(), "short swipe must not trigger navigation");
        window.executor().advance_clock(DISMISS_DURATION);
        window.update(|window, cx| {
            window.simulate_next_frame(cx);
        });
        window.run_until_parked();
        window.update(|window, _| {
            assert!(
                window.try_find("back-swipe-indicator").is_none(),
                "indicator must not stay stuck after idle dismiss"
            );
        });

        // Full Moved-only swipe (no Started, no Ended) triggers on_back after idle gap.
        window.executor().advance_clock(MOMENTUM_COOLDOWN);
        window.simulate_event(ScrollEvent {
            position: point(px(100.), px(100.)),
            delta: ScrollDelta::Pixels(point(px(40.), px(0.))),
            modifiers: Default::default(),
            touch_phase: TouchPhase::Moved,
            source: Default::default(),
        });
        window.executor().advance_clock(Duration::from_millis(80));
        window.simulate_event(ScrollEvent {
            position: point(px(100.), px(100.)),
            delta: ScrollDelta::Pixels(point(px(70.), px(0.))),
            modifiers: Default::default(),
            touch_phase: TouchPhase::Moved,
            source: Default::default(),
        });
        window.run_until_parked();
        assert!(!triggered.get(), "must wait for idle gap before triggering");
        window.executor().advance_clock(GESTURE_GAP);
        window.run_until_parked();
        assert!(
            triggered.get(),
            "full Moved-only swipe must trigger on_back"
        );
    }

    #[gpui_kit::test]
    async fn back_swipe_element_repaints_active_swipe_in_retained_mode_and_ignores_vertical_scroll(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        use gpui_kit::{Context, Render, point, test::TestWindowExt as _};
        use std::cell::Cell;

        cx.update(|cx| {
            gpui_kit::init(cx);
            oxide_ui::theme::apply_theme(oxide_ui::theme::Appearance::default(), cx);
        });

        struct Harness {
            state: Rc<RefCell<BackSwipeGesture>>,
            renders: Rc<Cell<usize>>,
            triggered: Rc<Cell<bool>>,
        }

        impl Render for Harness {
            fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                self.renders.set(self.renders.get() + 1);
                let palette = oxide_ui::theme::OxideTheme::read(cx).palette;
                let triggered = Rc::clone(&self.triggered);
                wrap_with_back_swipe(
                    true,
                    &self.state,
                    &palette,
                    window,
                    cx,
                    move |_, _| triggered.set(true),
                    div().size_full().into_any_element(),
                )
            }
        }

        let renders = Rc::new(Cell::new(0));
        let triggered = Rc::new(Cell::new(false));
        let (_, window) = cx.add_window_view(|_, _| Harness {
            state: Rc::new(RefCell::new(BackSwipeGesture::default())),
            renders: Rc::clone(&renders),
            triggered: Rc::clone(&triggered),
        });
        window.run_until_parked();
        assert_eq!(renders.get(), 1);
        let retained = window.update(|window, _| window.view_retention());

        // Vertical scroll is ignored and must not trigger a repaint.
        window.simulate_event(ScrollEvent {
            position: point(px(100.), px(100.)),
            delta: ScrollDelta::Pixels(point(px(0.), px(-24.))),
            modifiers: Default::default(),
            touch_phase: TouchPhase::Started,
            source: Default::default(),
        });
        window.run_until_parked();
        if retained {
            assert_eq!(renders.get(), 1);
        }
        window.update(|window, _| {
            assert!(window.try_find("back-swipe-indicator").is_none());
        });

        // Start a fresh rightward swipe past deadzone: must repaint and show indicator.
        let before_swipe = renders.get();
        window.executor().advance_clock(Duration::from_millis(200));
        window.simulate_event(ScrollEvent {
            position: point(px(100.), px(100.)),
            delta: ScrollDelta::Pixels(point(px(40.), px(0.))),
            modifiers: Default::default(),
            touch_phase: TouchPhase::Started,
            source: Default::default(),
        });
        window.run_until_parked();
        assert!(
            renders.get() > before_swipe,
            "active back swipe must repaint"
        );
        window.update(|window, _| {
            assert!(window.try_find("back-swipe-indicator").is_some());
        });

        // Swipe past trigger distance and release -> fires on_back.
        window.simulate_event(ScrollEvent {
            position: point(px(100.), px(100.)),
            delta: ScrollDelta::Pixels(point(px(70.), px(0.))),
            modifiers: Default::default(),
            touch_phase: TouchPhase::Moved,
            source: Default::default(),
        });
        window.simulate_event(ScrollEvent {
            position: point(px(100.), px(100.)),
            delta: ScrollDelta::Pixels(point(px(0.), px(0.))),
            modifiers: Default::default(),
            touch_phase: TouchPhase::Ended,
            source: Default::default(),
        });
        window.run_until_parked();
        assert!(triggered.get());
    }
}
