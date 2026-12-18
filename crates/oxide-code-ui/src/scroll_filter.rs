//! Intuitive trackpad scroll axis locking and horizontal dampening for the Code editor.
//!
//! `gpui-base`'s `InputBaseState` applies raw `delta.x` and `delta.y` simultaneously without
//! locking to a dominant axis, so slight diagonal finger motion during vertical trackpad
//! scrolling drifts horizontally and sideways gestures feel overly sensitive.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui_kit::{
    AnyElement, App, Bounds, DispatchPhase, Element, ElementId, GlobalElementId, Hitbox,
    HitboxBehavior, InspectorElementId, IntoElement, LayoutId, Pixels, PlatformInput, ScrollDelta,
    ScrollEvent, TouchPhase, Window, point, px,
};
use oxide_core::diag;

const GESTURE_GAP: Duration = Duration::from_millis(150);
const VERTICAL_LOCK_THRESHOLD: f32 = 4.0;
const HORIZONTAL_START_DEADZONE: f32 = 6.0;
const HORIZONTAL_START_RATIO: f32 = 1.5;
const VERTICAL_TO_HORIZONTAL_RATIO: f32 = 2.5;
const VERTICAL_TO_HORIZONTAL_BREAKOUT: f32 = 18.0;
const HORIZONTAL_TO_VERTICAL_RATIO: f32 = 1.5;
const HORIZONTAL_TO_VERTICAL_BREAKOUT: f32 = 10.0;
const HORIZONTAL_SENSITIVITY: f32 = 0.65;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ScrollAxis {
    Vertical,
    Horizontal,
}

/// Pure axis-locking and horizontal-dampening state machine for trackpad pixel scroll deltas.
#[derive(Debug, Default)]
pub struct CodeTrackpadScrollFilter {
    axis: Option<ScrollAxis>,
    accum_x: f32,
    accum_y: f32,
    breakout: f32,
    last_event_at: Option<Instant>,
}

impl CodeTrackpadScrollFilter {
    /// Filters a raw `(dx, dy)` trackpad pixel delta for `touch_phase` at `now`.
    pub fn filter(
        &mut self,
        dx: f32,
        dy: f32,
        touch_phase: TouchPhase,
        now: Instant,
    ) -> (f32, f32) {
        let dx = if dx.is_finite() { dx } else { 0.0 };
        let dy = if dy.is_finite() { dy } else { 0.0 };

        if touch_phase == TouchPhase::Cancelled {
            self.reset();
            return (0.0, 0.0);
        }

        if touch_phase == TouchPhase::Ended {
            // Keep `axis` alive across `Ended`: macOS momentum packets arrive ~8ms later with
            // `TouchPhase::Moved` and carry residual diagonal angle from the lifted fingers.
            self.last_event_at = Some(now);
            return self.apply_axis(dx, dy);
        }

        let timed_out = self
            .last_event_at
            .is_some_and(|prev| now.saturating_duration_since(prev) >= GESTURE_GAP);
        if touch_phase == TouchPhase::Started || timed_out {
            self.axis = None;
            self.accum_x = 0.0;
            self.accum_y = 0.0;
            self.breakout = 0.0;
        }
        self.last_event_at = Some(now);

        if dx == 0.0 && dy == 0.0 {
            return (0.0, 0.0);
        }

        match self.axis {
            None => {
                let ax = dx.abs();
                let ay = dy.abs();
                self.accum_x += ax;
                self.accum_y += ay;

                if ay >= ax {
                    if self.accum_y >= VERTICAL_LOCK_THRESHOLD || ay >= ax * 1.25 {
                        self.axis = Some(ScrollAxis::Vertical);
                    }
                    (0.0, dy)
                } else if self.accum_x >= HORIZONTAL_START_DEADZONE
                    && self.accum_x >= self.accum_y * HORIZONTAL_START_RATIO
                    && ax >= ay * HORIZONTAL_START_RATIO
                {
                    self.axis = Some(ScrollAxis::Horizontal);
                    (dx * HORIZONTAL_SENSITIVITY, 0.0)
                } else if ay > 0.0 && ax < ay * HORIZONTAL_START_RATIO {
                    (0.0, dy)
                } else {
                    (0.0, 0.0)
                }
            }
            Some(ScrollAxis::Vertical) => {
                let ax = dx.abs();
                let ay = dy.abs();
                if ax > ay * VERTICAL_TO_HORIZONTAL_RATIO {
                    self.breakout += ax;
                    if self.breakout >= VERTICAL_TO_HORIZONTAL_BREAKOUT {
                        self.axis = Some(ScrollAxis::Horizontal);
                        self.breakout = 0.0;
                        return (dx * HORIZONTAL_SENSITIVITY, 0.0);
                    }
                } else {
                    self.breakout = 0.0;
                }
                (0.0, dy)
            }
            Some(ScrollAxis::Horizontal) => {
                let ax = dx.abs();
                let ay = dy.abs();
                if ay > ax * HORIZONTAL_TO_VERTICAL_RATIO {
                    self.breakout += ay;
                    if self.breakout >= HORIZONTAL_TO_VERTICAL_BREAKOUT {
                        self.axis = Some(ScrollAxis::Vertical);
                        self.breakout = 0.0;
                        return (0.0, dy);
                    }
                } else {
                    self.breakout = 0.0;
                }
                (dx * HORIZONTAL_SENSITIVITY, 0.0)
            }
        }
    }

    fn apply_axis(&self, dx: f32, dy: f32) -> (f32, f32) {
        match self.axis {
            Some(ScrollAxis::Horizontal) => (dx * HORIZONTAL_SENSITIVITY, 0.0),
            Some(ScrollAxis::Vertical) | None => (0.0, dy),
        }
    }

    fn reset(&mut self) {
        self.axis = None;
        self.accum_x = 0.0;
        self.accum_y = 0.0;
        self.breakout = 0.0;
        self.last_event_at = None;
    }
}

/// Shared per-workbench filter state used by [`CodeScrollFilterElement`].
#[derive(Default)]
pub struct CodeScrollFilterState {
    filter: CodeTrackpadScrollFilter,
    bypassing: bool,
}

/// Element wrapper around the Code `Editor` that filters trackpad `ScrollDelta::Pixels`
/// events before they reach `InputBaseState::on_scroll_wheel`.
pub struct CodeScrollFilterElement {
    child: AnyElement,
    state: Rc<RefCell<CodeScrollFilterState>>,
}

impl CodeScrollFilterElement {
    pub fn new(state: &Rc<RefCell<CodeScrollFilterState>>, child: impl IntoElement) -> Self {
        Self {
            child: child.into_any_element(),
            state: Rc::clone(state),
        }
    }
}

impl Element for CodeScrollFilterElement {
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
        let hitbox_id = hitbox.id;
        let window_handle = window.window_handle();

        window.on_mouse_event(move |event: &ScrollEvent, phase, window, cx| {
            if phase != DispatchPhase::Capture || !hitbox_id.should_handle_scroll(window) {
                return;
            }
            if state.borrow().bypassing {
                return;
            }

            let ScrollDelta::Pixels(delta) = event.delta else {
                return;
            };

            let raw_x = f32::from(delta.x);
            let raw_y = f32::from(delta.y);
            let now = cx.background_executor().now();
            let (fx, fy) = state
                .borrow_mut()
                .filter
                .filter(raw_x, raw_y, event.touch_phase, now);

            if (fx - raw_x).abs() <= f32::EPSILON && (fy - raw_y).abs() <= f32::EPSILON {
                return;
            }

            cx.stop_propagation();

            if fx != 0.0
                || fy != 0.0
                || matches!(event.touch_phase, TouchPhase::Ended | TouchPhase::Cancelled)
            {
                let mut filtered = event.clone();
                filtered.delta = ScrollDelta::Pixels(point(px(fx), px(fy)));
                let state_for_defer = Rc::clone(&state);
                cx.defer(move |cx| {
                    diag::best_effort(
                        "dispatch filtered code scroll",
                        window_handle.update(cx, |_, window, cx| {
                            state_for_defer.borrow_mut().bypassing = true;
                            let _ = window.dispatch_event(PlatformInput::Scroll(filtered), cx);
                            state_for_defer.borrow_mut().bypassing = false;
                        }),
                    );
                });
            }
        });

        self.child.paint(window, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diagonal_vertical_scroll_and_momentum_suppress_horizontal_drift() {
        let mut filter = CodeTrackpadScrollFilter::default();
        let t0 = Instant::now();

        let (x0, y0) = filter.filter(-2.0, -10.0, TouchPhase::Started, t0);
        assert_eq!(x0, 0.0);
        assert_eq!(y0, -10.0);

        for i in 1..=6 {
            let t = t0 + Duration::from_millis(i * 8);
            let (x, y) = filter.filter(-4.5, -14.0, TouchPhase::Moved, t);
            assert_eq!(
                x, 0.0,
                "expected no horizontal drift during vertical scroll"
            );
            assert_eq!(y, -14.0);
        }

        let t_end = t0 + Duration::from_millis(56);
        let (xe, ye) = filter.filter(-1.0, -4.0, TouchPhase::Ended, t_end);
        assert_eq!(xe, 0.0);
        assert_eq!(ye, -4.0);

        // Momentum packets arrive shortly after `Ended` with `Moved` and residual horizontal angle.
        let t_mom = t_end + Duration::from_millis(8);
        let (xm, ym) = filter.filter(-3.0, -9.0, TouchPhase::Moved, t_mom);
        assert_eq!(xm, 0.0, "momentum must preserve vertical lock across Ended");
        assert_eq!(ym, -9.0);
    }

    #[test]
    fn deliberate_horizontal_swipe_unlocks_after_deadzone_and_dampens() {
        let mut filter = CodeTrackpadScrollFilter::default();
        let t0 = Instant::now();

        // Small initial horizontal twitch below deadzone is absorbed.
        let (x0, y0) = filter.filter(-3.0, 0.0, TouchPhase::Started, t0);
        assert_eq!((x0, y0), (0.0, 0.0));

        // Crossing deadzone with clear horizontal intent locks Horizontal and dampens by 0.65.
        let (x1, y1) = filter.filter(-8.0, -1.0, TouchPhase::Moved, t0 + Duration::from_millis(8));
        assert!((x1 - (-8.0 * HORIZONTAL_SENSITIVITY)).abs() < 1e-5);
        assert_eq!(y1, 0.0);
    }

    #[test]
    fn intentional_cross_axis_breakout_switches_axis() {
        let mut filter = CodeTrackpadScrollFilter::default();
        let t0 = Instant::now();

        let _ = filter.filter(0.0, -12.0, TouchPhase::Started, t0);
        let (x1, _) = filter.filter(
            -10.0,
            -1.0,
            TouchPhase::Moved,
            t0 + Duration::from_millis(8),
        );
        assert_eq!(x1, 0.0);

        // Second strong horizontal packet crosses VERTICAL_TO_HORIZONTAL_BREAKOUT (18 px).
        let (x2, y2) = filter.filter(
            -10.0,
            -1.0,
            TouchPhase::Moved,
            t0 + Duration::from_millis(16),
        );
        assert!((x2 - (-10.0 * HORIZONTAL_SENSITIVITY)).abs() < 1e-5);
        assert_eq!(y2, 0.0);
    }

    #[test]
    fn new_gesture_after_gap_resets_axis_lock() {
        let mut filter = CodeTrackpadScrollFilter::default();
        let t0 = Instant::now();

        let _ = filter.filter(0.0, -12.0, TouchPhase::Started, t0);
        let t_later = t0 + Duration::from_millis(200);
        let (x, y) = filter.filter(-10.0, 0.0, TouchPhase::Moved, t_later);
        assert!((x - (-10.0 * HORIZONTAL_SENSITIVITY)).abs() < 1e-5);
        assert_eq!(y, 0.0);
    }

    #[gpui_kit::test]
    async fn code_scroll_filter_element_repaints_filtered_scroll_and_stays_retained_when_idle(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        use std::cell::Cell;

        use gpui_kit::{
            Context, InteractiveElement as _, Modifiers, Render, ScrollSource, Styled as _, div,
        };

        cx.update(|cx| {
            gpui_kit::init(cx);
        });

        struct Harness {
            state: Rc<RefCell<CodeScrollFilterState>>,
            renders: Rc<Cell<usize>>,
            last_delta: Rc<Cell<(f32, f32)>>,
        }

        impl Render for Harness {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                self.renders.set(self.renders.get() + 1);
                let last_delta = Rc::clone(&self.last_delta);
                let child = div()
                    .id("code-scroll-filter-target")
                    .w(px(200.))
                    .h(px(200.))
                    .on_scroll(cx.listener(move |_, event: &ScrollEvent, _, cx| {
                        if let ScrollDelta::Pixels(delta) = event.delta
                            && (f32::from(delta.x) != 0.0 || f32::from(delta.y) != 0.0)
                        {
                            last_delta.set((f32::from(delta.x), f32::from(delta.y)));
                            cx.notify();
                        }
                    }));
                CodeScrollFilterElement::new(&self.state, child)
            }
        }

        let renders = Rc::new(Cell::new(0));
        let last_delta = Rc::new(Cell::new((0.0, 0.0)));
        let (_, window) = cx.add_window_view(|_, _| Harness {
            state: Rc::new(RefCell::new(CodeScrollFilterState::default())),
            renders: Rc::clone(&renders),
            last_delta: Rc::clone(&last_delta),
        });
        window.run_until_parked();
        assert_eq!(renders.get(), 1);
        let retained = window.update(|window, _| window.view_retention());

        // Idle mouse moves and zero-pixel scroll events must not trigger repaints in retained mode.
        window.simulate_mouse_move(point(px(100.), px(100.)), None, Modifiers::default());
        window.simulate_event(ScrollEvent {
            position: point(px(100.), px(100.)),
            delta: ScrollDelta::Pixels(point(px(0.), px(0.))),
            modifiers: Modifiers::default(),
            touch_phase: TouchPhase::Moved,
            source: ScrollSource::default(),
        });
        window.run_until_parked();
        if retained {
            assert_eq!(renders.get(), 1);
        }

        // Diagonal vertical scroll is filtered to vertical-only and repaints the target.
        let before_scroll = renders.get();
        window.simulate_event(ScrollEvent {
            position: point(px(100.), px(100.)),
            delta: ScrollDelta::Pixels(point(px(-2.), px(-10.))),
            modifiers: Modifiers::default(),
            touch_phase: TouchPhase::Started,
            source: ScrollSource::default(),
        });
        window.run_until_parked();
        assert!(
            renders.get() > before_scroll,
            "filtered trackpad scroll must repaint target"
        );
        assert_eq!(last_delta.get(), (0.0, -10.0));

        // Subsequent idle mouse moves must stay retained.
        let after_scroll = renders.get();
        window.simulate_mouse_move(point(px(120.), px(120.)), None, Modifiers::default());
        window.run_until_parked();
        if retained {
            assert_eq!(renders.get(), after_scroll);
        }
    }
}
