//! Cross-platform smooth scrolling for discrete mouse-wheel events (`ScrollDelta::Lines`).
//!
//! Trackpads emit continuous pixel deltas (`ScrollDelta::Pixels`) and are left untouched;
//! physical mouse wheels on macOS, Windows, and Linux emit `ScrollDelta::Lines` and are
//! eased across frames while preserving exact total line distance.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui_kit::base::{Root, RootPlugin};
use gpui_kit::{
    AnyElement, App, Bounds, Context, DispatchPhase, Element, ElementId, Empty, GlobalElementId,
    InspectorElementId, IntoElement, KeyDownEvent, LayoutId, Modifiers, MouseDownEvent, Pixels,
    PlatformInput, Point, Render, ScrollDelta, ScrollEvent, ScrollSource, TouchPhase, Window,
    point, px,
};

const SMOOTH_TAU_SECS: f32 = 0.070;
const MIN_DT_SECS: f32 = 1.0 / 240.0;
const MAX_DT_SECS: f32 = 0.050;
const SNAP_EPSILON_LINES: f32 = 0.015;
const SNAP_EPSILON_PX: f32 = 0.25;
const MAX_REMAINING_LINES: f32 = 120.0;
const MAX_REMAINING_PX: f32 = 250_000.0;
const INERTIA_IDLE_TIMEOUT: Duration = Duration::from_millis(40);
const INERTIA_DECAY_TAU_SECS: f32 = 0.18;
const INERTIA_STEP_DEADZONE_PX: f32 = 0.25;
const INERTIA_SAMPLE_WINDOW: Duration = Duration::from_millis(80);
const INERTIA_MAX_SAMPLES: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrackpadPlatform {
    Macos,
    Windows,
    Linux,
}

/// Linux trackpad momentum. Real pixel deltas remain visible to normal handlers.
#[derive(Debug)]
pub struct TrackpadInertiaCore {
    platform: TrackpadPlatform,
    samples: Vec<(f32, f32, Instant)>,
    velocity_x: f32,
    velocity_y: f32,
    last_input_at: Option<Instant>,
    released: bool,
    last_frame_at: Option<Instant>,
}

impl TrackpadInertiaCore {
    pub fn new(platform: TrackpadPlatform) -> Self {
        Self {
            platform,
            samples: Vec::new(),
            velocity_x: 0.0,
            velocity_y: 0.0,
            last_input_at: None,
            released: false,
            last_frame_at: None,
        }
    }

    pub fn push_pixels(&mut self, dx: f32, dy: f32, touch_phase: TouchPhase, now: Instant) -> bool {
        if self.platform != TrackpadPlatform::Linux {
            return false;
        }
        match touch_phase {
            TouchPhase::Ended => {
                self.release(now);
                return !self.is_idle();
            }
            TouchPhase::Cancelled => {
                self.cancel();
                return false;
            }
            TouchPhase::Started => self.cancel(),
            TouchPhase::Moved => {}
        }
        if !dx.is_finite() || !dy.is_finite() || (dx == 0.0 && dy == 0.0) {
            return false;
        }
        if self.released || dx * self.velocity_x < 0.0 || dy * self.velocity_y < 0.0 {
            self.cancel();
        }
        self.last_input_at = Some(now);
        self.released = false;
        self.samples.push((dx, dy, now));
        if self.samples.len() > INERTIA_MAX_SAMPLES {
            self.samples.remove(0);
        }
        self.samples
            .retain(|(_, _, at)| now.saturating_duration_since(*at) <= INERTIA_SAMPLE_WINDOW);
        let first_at = self.samples.first().map(|sample| sample.2).unwrap_or(now);
        let elapsed = now.saturating_duration_since(first_at).as_secs_f32();
        let (sum_x, sum_y) = self
            .samples
            .iter()
            .fold((0.0, 0.0), |(x, y), (dx, dy, _)| (x + dx, y + dy));
        let elapsed = if self.samples.len() > 1 {
            elapsed.max(MIN_DT_SECS)
        } else {
            INERTIA_SAMPLE_WINDOW.as_secs_f32()
        };
        self.velocity_x = sum_x / elapsed;
        self.velocity_y = sum_y / elapsed;
        true
    }

    fn release(&mut self, now: Instant) {
        if self.last_input_at.is_none() {
            return;
        }
        if self.velocity_x.abs() < 120.0 && self.velocity_y.abs() < 120.0 {
            self.cancel();
            return;
        }
        self.released = true;
        self.last_frame_at = Some(now);
    }

    pub fn release_after_idle(&mut self, now: Instant) {
        if self.released {
            return;
        }
        let Some(last) = self.last_input_at else {
            return;
        };
        if now.saturating_duration_since(last) >= INERTIA_IDLE_TIMEOUT {
            self.release(last);
        }
    }

    pub fn advance(&mut self, now: Instant) -> Option<(f32, f32)> {
        if !self.released {
            return None;
        }
        let last = self.last_frame_at.unwrap_or(now);
        let dt = now
            .saturating_duration_since(last)
            .as_secs_f32()
            .clamp(MIN_DT_SECS, MAX_DT_SECS);
        let decay = (-dt / INERTIA_DECAY_TAU_SECS).exp();
        let step_x = self.velocity_x * INERTIA_DECAY_TAU_SECS * (1.0 - decay);
        let step_y = self.velocity_y * INERTIA_DECAY_TAU_SECS * (1.0 - decay);
        self.velocity_x *= decay;
        self.velocity_y *= decay;
        self.last_frame_at = Some(now);
        if step_x.abs() < INERTIA_STEP_DEADZONE_PX && step_y.abs() < INERTIA_STEP_DEADZONE_PX {
            self.cancel();
            return None;
        }
        Some((step_x, step_y))
    }

    pub fn cancel(&mut self) {
        self.samples.clear();
        self.velocity_x = 0.0;
        self.velocity_y = 0.0;
        self.last_input_at = None;
        self.released = false;
        self.last_frame_at = None;
    }

    pub fn is_idle(&self) -> bool {
        self.last_input_at.is_none()
            || (!self.released && self.velocity_x == 0.0 && self.velocity_y == 0.0)
            || (self.released && self.velocity_x == 0.0 && self.velocity_y == 0.0)
    }

    pub fn has_samples(&self) -> bool {
        self.last_input_at.is_some()
    }
}

/// Pure exponential-smoothing accumulator for mouse-wheel line deltas.
#[derive(Debug, Default)]
pub struct SmoothWheelCore {
    remaining_x: f32,
    remaining_y: f32,
    last_step_at: Option<Instant>,
}

impl SmoothWheelCore {
    /// Queues a mouse-wheel line delta. Returns `true` when animation frames are needed.
    pub fn push_lines(&mut self, dx: f32, dy: f32, now: Instant) -> bool {
        if !dx.is_finite() || !dy.is_finite() || (dx == 0.0 && dy == 0.0) {
            return !self.is_idle();
        }

        if self.remaining_x != 0.0 && dx != 0.0 && self.remaining_x.signum() != dx.signum() {
            self.remaining_x = 0.0;
        }
        if self.remaining_y != 0.0 && dy != 0.0 && self.remaining_y.signum() != dy.signum() {
            self.remaining_y = 0.0;
        }

        self.remaining_x = (self.remaining_x + dx).clamp(-MAX_REMAINING_LINES, MAX_REMAINING_LINES);
        self.remaining_y = (self.remaining_y + dy).clamp(-MAX_REMAINING_LINES, MAX_REMAINING_LINES);

        if self.last_step_at.is_none() {
            self.last_step_at = Some(now);
        }

        !self.is_idle()
    }

    /// Discards any pending wheel distance and resets the timer.
    pub fn cancel(&mut self) {
        self.remaining_x = 0.0;
        self.remaining_y = 0.0;
        self.last_step_at = None;
    }

    /// Returns `true` when no remaining scroll distance is queued.
    pub fn is_idle(&self) -> bool {
        self.remaining_x == 0.0 && self.remaining_y == 0.0
    }

    /// Drains all remaining scroll distance in a single step (used when reduce-motion is active).
    pub fn drain_all(&mut self) -> Option<(f32, f32)> {
        if self.is_idle() {
            self.last_step_at = None;
            return None;
        }
        let step = (self.remaining_x, self.remaining_y);
        self.cancel();
        Some(step)
    }

    /// Advances the exponential ease by one frame at `now`, returning the line step to emit.
    pub fn advance(&mut self, now: Instant) -> Option<(f32, f32)> {
        if self.is_idle() {
            self.last_step_at = None;
            return None;
        }

        let dt = elapsed_dt(self.last_step_at, now);
        if dt == 0.0 {
            self.last_step_at = Some(now);
            return None;
        }
        let alpha = ease_alpha(dt);

        let step_x = step_axis(&mut self.remaining_x, alpha, SNAP_EPSILON_LINES);
        let step_y = step_axis(&mut self.remaining_y, alpha, SNAP_EPSILON_LINES);

        self.last_step_at = (!self.is_idle()).then_some(now);
        Some((step_x, step_y))
    }
}

/// Pure exponential-smoothing accumulator for pixel-based scroll jumps (e.g. `Shift+PageUp`).
#[derive(Debug, Default)]
pub struct SmoothPixelEase {
    remaining: f32,
    last_step_at: Option<Instant>,
}

impl SmoothPixelEase {
    /// Queues a pixel delta, canceling any opposite-direction remainder immediately.
    pub fn push(&mut self, delta_px: f32, now: Instant) -> bool {
        if !delta_px.is_finite() || delta_px == 0.0 {
            return !self.is_idle();
        }
        if self.remaining != 0.0 && self.remaining.signum() != delta_px.signum() {
            self.remaining = 0.0;
        }
        self.remaining = (self.remaining + delta_px).clamp(-MAX_REMAINING_PX, MAX_REMAINING_PX);
        if self.last_step_at.is_none() {
            self.last_step_at = Some(now);
        }
        !self.is_idle()
    }

    /// Replaces any pending distance with an exact target delta (e.g. `Shift+Home` / `Shift+End`).
    pub fn set_target(&mut self, delta_px: f32, now: Instant) -> bool {
        self.remaining = 0.0;
        self.push(delta_px, now)
    }

    /// Discards any pending scroll distance and resets the timer.
    pub fn cancel(&mut self) {
        self.remaining = 0.0;
        self.last_step_at = None;
    }

    /// Returns `true` when no remaining scroll distance is queued.
    pub fn is_idle(&self) -> bool {
        self.remaining == 0.0
    }

    /// Drains all remaining scroll distance in a single step (used when reduce-motion is active).
    pub fn drain_all(&mut self) -> Option<f32> {
        if self.is_idle() {
            self.last_step_at = None;
            return None;
        }
        let step = self.remaining;
        self.cancel();
        Some(step)
    }

    /// Advances the exponential ease by one frame at `now`, returning the pixel step to apply.
    pub fn advance(&mut self, now: Instant) -> Option<f32> {
        if self.is_idle() {
            self.last_step_at = None;
            return None;
        }
        let dt = elapsed_dt(self.last_step_at, now);
        if dt == 0.0 {
            self.last_step_at = Some(now);
            return None;
        }
        let alpha = ease_alpha(dt);
        let step = step_axis(&mut self.remaining, alpha, SNAP_EPSILON_PX);
        self.last_step_at = (!self.is_idle()).then_some(now);
        Some(step)
    }
}

fn elapsed_dt(last_step_at: Option<Instant>, now: Instant) -> f32 {
    last_step_at
        .map_or(0.0, |prev| {
            now.saturating_duration_since(prev).as_secs_f32()
        })
        .clamp(0.0, MAX_DT_SECS)
}

fn ease_alpha(dt: f32) -> f32 {
    1.0 - (-dt / SMOOTH_TAU_SECS).exp()
}

fn step_axis(remaining: &mut f32, alpha: f32, snap_epsilon: f32) -> f32 {
    if *remaining == 0.0 {
        return 0.0;
    }
    if remaining.abs() <= snap_epsilon {
        let step = *remaining;
        *remaining = 0.0;
        return step;
    }
    let mut step = *remaining * alpha;
    *remaining -= step;
    if remaining.abs() <= snap_epsilon {
        step += *remaining;
        *remaining = 0.0;
    }
    step
}

struct SmoothWheelState {
    core: SmoothWheelCore,
    inertia: TrackpadInertiaCore,
    tick_scheduled: bool,
    dispatching_synthetic: bool,
    position: Point<Pixels>,
    modifiers: Modifiers,
    touch_phase: TouchPhase,
    source: ScrollSource,
}

impl SmoothWheelState {
    fn new(inertia: TrackpadInertiaCore) -> Self {
        Self {
            core: SmoothWheelCore::default(),
            inertia,
            tick_scheduled: false,
            dispatching_synthetic: false,
            position: Point::default(),
            modifiers: Modifiers::default(),
            touch_phase: TouchPhase::Moved,
            source: ScrollSource::Pointer,
        }
    }
}

impl Default for SmoothWheelState {
    fn default() -> Self {
        Self::new(TrackpadInertiaCore::new(platform_trackpad()))
    }
}

fn platform_trackpad() -> TrackpadPlatform {
    if cfg!(target_os = "macos") {
        TrackpadPlatform::Macos
    } else if cfg!(windows) {
        TrackpadPlatform::Windows
    } else {
        TrackpadPlatform::Linux
    }
}

/// Identifies generated Linux trackpad momentum: a cancelled touch with a non-zero pixel delta.
/// The sentinel tradeoff is that a genuine event with the same shape cannot be distinguished;
/// consumers must keep this guard rather than treating every cancelled touch as synthetic.
pub fn is_synthetic_momentum_scroll(event: &ScrollEvent) -> bool {
    event.touch_phase == TouchPhase::Cancelled
        && event.source == ScrollSource::Touch
        && matches!(
            event.delta,
            ScrollDelta::Pixels(delta)
                if delta.x != Pixels::default() || delta.y != Pixels::default()
        )
}

/// Per-window `RootPlugin` that intercepts discrete `ScrollDelta::Lines` events and replays
/// them smoothly across animation frames.
pub struct SmoothWheelPlugin {
    state: Rc<RefCell<SmoothWheelState>>,
    _activation_subscription: gpui_kit::Subscription,
}

impl SmoothWheelPlugin {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let state = Rc::new(RefCell::new(SmoothWheelState::default()));
        let activation_state = Rc::clone(&state);
        let activation_subscription = cx.observe_window_activation(window, move |_, window, _| {
            if !window.is_window_active() {
                let mut state = activation_state.borrow_mut();
                state.core.cancel();
                state.inertia.cancel();
            }
        });
        Self {
            state,
            _activation_subscription: activation_subscription,
        }
    }
}

impl Render for SmoothWheelPlugin {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        Empty
    }
}

impl RootPlugin for SmoothWheelPlugin {
    fn decorate(
        &self,
        surface: AnyElement,
        _root: &Root,
        _window: &mut Window,
        _cx: &mut App,
    ) -> impl IntoElement {
        SmoothWheelElement {
            child: surface,
            state: Rc::clone(&self.state),
        }
    }

    fn has_open_layers(&self, _cx: &App) -> bool {
        false
    }
}

struct SmoothWheelElement {
    child: AnyElement,
    state: Rc<RefCell<SmoothWheelState>>,
}

impl Element for SmoothWheelElement {
    type RequestLayoutState = ();
    type PrepaintState = ();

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
        _bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        self.child.prepaint(window, cx);
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        _prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let state = Rc::clone(&self.state);
        window.on_mouse_event(move |event: &ScrollEvent, phase, window, cx| {
            if phase != DispatchPhase::Capture {
                return;
            }
            if state.borrow().dispatching_synthetic {
                return;
            }
            if cx.reduce_motion() {
                let mut state = state.borrow_mut();
                state.core.cancel();
                state.inertia.cancel();
                return;
            }

            match event.delta {
                ScrollDelta::Pixels(pixels) => {
                    let should_schedule = {
                        let mut s = state.borrow_mut();
                        s.core.cancel();
                        s.position = event.position;
                        s.modifiers = event.modifiers;
                        s.touch_phase = event.touch_phase;
                        s.source = event.source;
                        let delta = point(f32::from(pixels.x), f32::from(pixels.y));
                        let now = cx.background_executor().now();
                        let active =
                            s.inertia
                                .push_pixels(delta.x, delta.y, event.touch_phase, now);
                        if active && !s.tick_scheduled {
                            s.tick_scheduled = true;
                            true
                        } else {
                            false
                        }
                    };
                    if should_schedule {
                        schedule_tick(Rc::clone(&state), window);
                    }
                }
                ScrollDelta::Pages(_) => {
                    let mut s = state.borrow_mut();
                    s.core.cancel();
                    s.inertia.cancel();
                }
                ScrollDelta::Lines(lines) => {
                    state.borrow_mut().inertia.cancel();
                    if !lines.x.is_finite()
                        || !lines.y.is_finite()
                        || (lines.x == 0.0 && lines.y == 0.0)
                    {
                        return;
                    }
                    cx.stop_propagation();
                    let now = cx.background_executor().now();
                    let should_schedule = {
                        let mut s = state.borrow_mut();
                        s.position = event.position;
                        s.modifiers = event.modifiers;
                        s.touch_phase = event.touch_phase;
                        s.source = event.source;
                        let active = s.core.push_lines(lines.x, lines.y, now);
                        if active && !s.tick_scheduled {
                            s.tick_scheduled = true;
                            true
                        } else {
                            false
                        }
                    };
                    if should_schedule {
                        schedule_tick(Rc::clone(&state), window);
                    }
                }
            }
        });

        let state_key = Rc::clone(&self.state);
        window.on_key_event(move |event: &KeyDownEvent, phase, _window, _cx| {
            if phase == DispatchPhase::Capture && !event.keystroke.key.is_empty() {
                let mut state = state_key.borrow_mut();
                state.core.cancel();
                state.inertia.cancel();
            }
        });

        let state_mouse = Rc::clone(&self.state);
        window.on_mouse_event(move |event: &MouseDownEvent, phase, _window, _cx| {
            if phase == DispatchPhase::Capture {
                let mut state = state_mouse.borrow_mut();
                state.core.cancel();
                state.inertia.cancel();
            }
            let _ = event;
        });

        self.child.paint(window, cx);
    }
}

fn schedule_tick(state: Rc<RefCell<SmoothWheelState>>, window: &Window) {
    window.on_next_frame(move |window, cx| {
        let now = cx.background_executor().now();
        let next_event = {
            let mut s = state.borrow_mut();
            s.tick_scheduled = false;
            let inertia_step = if !cx.reduce_motion() && s.inertia.has_samples() {
                s.inertia.release_after_idle(now);
                s.inertia.advance(now)
            } else {
                None
            };
            if let Some((step_x, step_y)) = inertia_step {
                s.dispatching_synthetic = true;
                Some(ScrollEvent {
                    position: s.position,
                    delta: ScrollDelta::Pixels(point(px(step_x), px(step_y))),
                    modifiers: s.modifiers,
                    touch_phase: TouchPhase::Cancelled,
                    source: ScrollSource::Touch,
                })
            } else {
                let step = if cx.reduce_motion() {
                    s.inertia.cancel();
                    s.core.drain_all()
                } else {
                    s.core.advance(now)
                };
                match step {
                    Some((step_x, step_y)) => {
                        s.dispatching_synthetic = true;
                        Some(ScrollEvent {
                            position: s.position,
                            delta: ScrollDelta::Lines(point(step_x, step_y)),
                            modifiers: s.modifiers,
                            touch_phase: s.touch_phase,
                            source: s.source,
                        })
                    }
                    None => {
                        s.tick_scheduled = false;
                        None
                    }
                }
            }
        };

        if let Some(next_event) = next_event {
            let _ = window.dispatch_event(PlatformInput::Scroll(next_event), cx);
        }

        let should_reschedule = {
            let mut s = state.borrow_mut();
            s.dispatching_synthetic = false;
            if !s.tick_scheduled && (!s.core.is_idle() || s.inertia.has_samples()) {
                s.tick_scheduled = true;
                true
            } else {
                false
            }
        };
        if should_reschedule {
            schedule_tick(state, window);
        }
    });
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn trackpad_inertia_is_linux_only_and_decelerates_at_60hz_and_120hz() {
        for platform in [TrackpadPlatform::Macos, TrackpadPlatform::Windows] {
            let mut core = TrackpadInertiaCore::new(platform);
            let now = Instant::now();
            assert!(!core.push_pixels(10.0, -20.0, TouchPhase::Moved, now));
            core.release_after_idle(now + Duration::from_millis(8));
            assert_eq!(core.advance(now + Duration::from_millis(16)), None);
        }

        for frame_ms in [16u64, 8u64] {
            let mut core = TrackpadInertiaCore::new(TrackpadPlatform::Linux);
            let t0 = Instant::now();
            assert!(core.push_pixels(10.0, -20.0, TouchPhase::Moved, t0));
            assert!(core.push_pixels(
                10.0,
                -20.0,
                TouchPhase::Moved,
                t0 + Duration::from_millis(8)
            ));
            core.release(t0 + Duration::from_millis(16));

            let mut previous = 0.0_f32;
            let mut frames = 0;
            let mut t = t0 + Duration::from_millis(16);
            while let Some((dx, dy)) = core.advance({
                t += Duration::from_millis(frame_ms);
                t
            }) {
                let magnitude = dx.abs() + dy.abs();
                assert!(magnitude.is_finite(), "non-finite momentum step");
                if frames > 0 {
                    assert!(
                        magnitude <= previous,
                        "momentum did not decelerate at {frame_ms}ms"
                    );
                }
                previous = magnitude;
                frames += 1;
                assert!(
                    frames < 120,
                    "failed to settle within 120 frames at {frame_ms}ms: dx={dx}, dy={dy}, previous={previous}"
                );
            }
            assert!(
                frames > 2,
                "expected multiple momentum frames at {frame_ms}ms"
            );
            assert!(core.is_idle());
        }
    }

    #[test]
    fn trackpad_inertia_releases_after_idle_and_honors_deadzone() {
        let mut core = TrackpadInertiaCore::new(TrackpadPlatform::Linux);
        let t0 = Instant::now();
        assert!(core.push_pixels(0.0, 120.0, TouchPhase::Moved, t0));
        core.release_after_idle(t0 + Duration::from_millis(39));
        assert_eq!(core.advance(t0 + Duration::from_millis(40)), None);
        core.release_after_idle(t0 + Duration::from_millis(40));
        assert!(core.advance(t0 + Duration::from_millis(56)).is_some());

        let mut low = TrackpadInertiaCore::new(TrackpadPlatform::Linux);
        assert!(low.push_pixels(0.0, 1.0, TouchPhase::Moved, t0));
        low.release(t0 + Duration::from_millis(8));
        assert!(low.is_idle());
        assert_eq!(low.advance(t0 + Duration::from_millis(16)), None);
    }

    #[test]
    fn trackpad_inertia_two_sample_bursts_keep_their_true_velocity() {
        // A burst of two samples one frame apart must report the velocity those frames actually
        // carried: flooring the span at 1/120s would understate 144Hz and 240Hz bursts.
        for (hz, label) in [(144u32, "144Hz"), (240, "240Hz")] {
            let frame = Duration::from_secs_f64(1.0 / f64::from(hz));
            let mut core = TrackpadInertiaCore::new(TrackpadPlatform::Linux);
            let t0 = Instant::now();
            assert!(core.push_pixels(0.0, -30.0, TouchPhase::Moved, t0));
            assert!(core.push_pixels(0.0, -30.0, TouchPhase::Moved, t0 + frame));
            let expected = -60.0 / frame.as_secs_f32();
            assert!(
                (core.velocity_y - expected).abs() < expected.abs() * 0.01,
                "{label} burst velocity was clamped: got {}, expected {expected}",
                core.velocity_y
            );
        }
    }

    #[test]
    fn trackpad_inertia_cancels_on_reversal_and_other_input() {
        let mut core = TrackpadInertiaCore::new(TrackpadPlatform::Linux);
        let t0 = Instant::now();
        assert!(core.push_pixels(0.0, -120.0, TouchPhase::Moved, t0));
        core.release(t0 + Duration::from_millis(8));
        assert!(core.advance(t0 + Duration::from_millis(16)).is_some());
        assert!(core.push_pixels(
            0.0,
            120.0,
            TouchPhase::Moved,
            t0 + Duration::from_millis(20)
        ));
        assert!(!core.has_samples() || core.velocity_x == 0.0);

        core.cancel();
        assert!(core.is_idle());
        assert_eq!(core.advance(t0 + Duration::from_millis(32)), None);
        assert!(!core.push_pixels(1.0, 1.0, TouchPhase::Cancelled, t0));
    }

    #[test]
    fn conserves_total_distance_at_60hz_120hz_and_144hz() {
        for frame_us in [16_667u64, 8_333u64, 6_944u64] {
            let mut core = SmoothWheelCore::default();
            let t0 = Instant::now();
            assert!(core.push_lines(0.0, -3.0, t0));

            let mut total_y = 0.0_f32;
            let mut frames = 0_u32;
            let mut t = t0;
            while let Some((dx, dy)) = core.advance({
                t += Duration::from_micros(frame_us);
                t
            }) {
                assert_eq!(dx, 0.0);
                total_y += dy;
                frames += 1;
                assert!(frames < 120, "failed to settle within 120 frames");
            }

            assert!(frames > 2, "expected multi-frame smoothing at {frame_us}us");
            assert!(
                (total_y - (-3.0)).abs() < 1e-4,
                "expected exact distance -3.0, got {total_y}"
            );
            assert!(core.is_idle());
        }
    }

    #[test]
    fn partial_first_frame_does_not_inflate_dt() {
        let mut core = SmoothWheelCore::default();
        let t0 = Instant::now();
        assert!(core.push_lines(0.0, -3.0, t0));
        let (_, partial_dy) = core.advance(t0 + Duration::from_micros(500)).unwrap();
        let expected_partial = -3.0 * (1.0 - (-0.0005_f32 / SMOOTH_TAU_SECS).exp());
        assert!(
            (partial_dy - expected_partial).abs() < 1e-4,
            "partial first frame inflated: got {partial_dy}, expected {expected_partial}"
        );
        assert_eq!(core.advance(t0 + Duration::from_micros(500)), None);
    }

    #[test]
    fn accumulates_rapid_notches_and_cancels_on_direction_reversal() {
        let mut core = SmoothWheelCore::default();
        let t0 = Instant::now();
        assert!(core.push_lines(0.0, -3.0, t0));
        assert!(core.push_lines(0.0, -3.0, t0 + Duration::from_millis(8)));

        let t1 = t0 + Duration::from_millis(16);
        let first = core.advance(t1);
        assert!(first.is_some());
        if let Some((_, dy)) = first {
            assert!(dy < 0.0 && dy > -6.0);
        }

        // Reversing direction clears the remaining negative tail so reversal is immediate.
        assert!(core.push_lines(0.0, 3.0, t1 + Duration::from_millis(4)));
        let t2 = t1 + Duration::from_millis(16);
        let reversed = core.advance(t2);
        assert!(reversed.is_some());
        if let Some((_, dy)) = reversed {
            assert!(dy > 0.0, "expected positive step on reversal, got {dy}");
        }
    }

    #[test]
    fn ignores_zero_or_non_finite_and_cancel_clears_state() {
        let mut core = SmoothWheelCore::default();
        let t0 = Instant::now();
        assert!(!core.push_lines(0.0, 0.0, t0));
        assert!(!core.push_lines(f32::NAN, -1.0, t0));
        assert!(!core.push_lines(0.0, f32::INFINITY, t0));
        assert!(core.is_idle());

        assert!(core.push_lines(1.5, -2.5, t0));
        assert!(!core.is_idle());
        core.cancel();
        assert!(core.is_idle());
        assert_eq!(core.advance(t0 + Duration::from_millis(16)), None);
    }

    #[test]
    fn pixel_ease_conserves_distance_and_cancels_on_reversal() {
        for frame_ms in [16u64, 8u64] {
            let mut ease = SmoothPixelEase::default();
            let t0 = Instant::now();
            assert!(ease.push(240.0, t0));

            let mut total = 0.0_f32;
            let mut frames = 0_u32;
            let mut t = t0;
            while let Some(step) = ease.advance({
                t += Duration::from_millis(frame_ms);
                t
            }) {
                total += step;
                frames += 1;
                assert!(frames < 120, "failed to settle within 120 frames");
            }
            assert!(frames > 2);
            assert!((total - 240.0).abs() < 1e-3, "got {total}");
            assert!(ease.is_idle());
        }

        let mut ease = SmoothPixelEase::default();
        let t0 = Instant::now();
        assert!(ease.push(200.0, t0));
        let _ = ease.advance(t0 + Duration::from_millis(16));
        assert!(ease.push(-100.0, t0 + Duration::from_millis(20)));
        let reversed = ease.advance(t0 + Duration::from_millis(32)).unwrap();
        assert!(
            reversed < 0.0,
            "expected immediate negative reversal, got {reversed}"
        );
    }

    #[gpui_kit::test]
    async fn window_activation_loss_cancels_active_core_and_inertia(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        cx.update(gpui_kit::init);
        let (plugin, window) = cx.add_window_view(SmoothWheelPlugin::new);
        window.update(|window, _| window.activate_window());
        window.run_until_parked();
        plugin.update(window, |plugin, _| {
            let mut state = plugin.state.borrow_mut();
            let t0 = Instant::now();
            assert!(state.core.push_lines(0.0, -3.0, t0));
            state.inertia = TrackpadInertiaCore::new(TrackpadPlatform::Linux);
            assert!(state.inertia.push_pixels(0.0, 120.0, TouchPhase::Moved, t0));
            assert!(state.inertia.push_pixels(
                0.0,
                120.0,
                TouchPhase::Moved,
                t0 + Duration::from_millis(8)
            ));
            state.inertia.release(t0 + Duration::from_millis(16));
            assert!(!state.core.is_idle());
            assert!(!state.inertia.is_idle());
        });
        window.deactivate_window();
        window.run_until_parked();
        plugin.read_with(window, |plugin, _| {
            let state = plugin.state.borrow();
            assert!(
                state.core.is_idle(),
                "activation loss must cancel wheel easing"
            );
            assert!(
                state.inertia.is_idle(),
                "activation loss must cancel inertia"
            );
        });
    }

    #[gpui_kit::test]
    async fn smooth_wheel_element_repaints_eased_scroll_and_stays_retained_when_idle(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        use std::cell::Cell;

        use gpui_kit::{InteractiveElement as _, Styled as _, div, px};

        cx.update(|cx| {
            gpui_kit::init(cx);
        });

        struct Harness {
            state: Rc<RefCell<SmoothWheelState>>,
            renders: Rc<Cell<usize>>,
            received_dy: Rc<Cell<f32>>,
            received_pixels: Rc<Cell<f32>>,
            synthetic_frames: Rc<Cell<usize>>,
        }

        impl Render for Harness {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                self.renders.set(self.renders.get() + 1);
                let received_dy = Rc::clone(&self.received_dy);
                let received_pixels = Rc::clone(&self.received_pixels);
                let synthetic_frames = Rc::clone(&self.synthetic_frames);
                let child = div()
                    .id("smooth-wheel-test-target")
                    .w(px(200.))
                    .h(px(200.))
                    .on_scroll(cx.listener(
                        move |_, event: &ScrollEvent, _, cx| match event.delta {
                            ScrollDelta::Lines(lines) if lines.y != 0.0 => {
                                received_dy.set(received_dy.get() + lines.y);
                                cx.notify();
                            }
                            ScrollDelta::Pixels(pixels) if pixels.y != Pixels::default() => {
                                received_pixels.set(received_pixels.get() + f32::from(pixels.y));
                                if is_synthetic_momentum_scroll(event) {
                                    synthetic_frames.set(synthetic_frames.get() + 1);
                                }
                                cx.notify();
                            }
                            _ => {}
                        },
                    ))
                    .into_any_element();
                SmoothWheelElement {
                    child,
                    state: Rc::clone(&self.state),
                }
            }
        }

        let renders = Rc::new(Cell::new(0));
        let received_dy = Rc::new(Cell::new(0.0));
        let received_pixels = Rc::new(Cell::new(0.0));
        let synthetic_frames = Rc::new(Cell::new(0));
        // Trackpad momentum is gated to Linux by `platform_trackpad`; inject the Linux
        // platform so the synthetic-frame wiring is exercised on every host. macOS and
        // Windows pass-through is covered by `trackpad_inertia_is_linux_only_...`.
        let (_, window) = cx.add_window_view(|_, _| Harness {
            state: Rc::new(RefCell::new(SmoothWheelState::new(
                TrackpadInertiaCore::new(TrackpadPlatform::Linux),
            ))),
            renders: Rc::clone(&renders),
            received_dy: Rc::clone(&received_dy),
            received_pixels: Rc::clone(&received_pixels),
            synthetic_frames: Rc::clone(&synthetic_frames),
        });
        window.run_until_parked();
        assert_eq!(renders.get(), 1);
        let retained = window.update(|window, _| window.view_retention());

        // Idle mouse moves and zero-line scroll events must not trigger repaints in retained mode.
        window.simulate_mouse_move(point(px(100.), px(100.)), None, Modifiers::default());
        window.simulate_event(ScrollEvent {
            position: point(px(100.), px(100.)),
            delta: ScrollDelta::Lines(point(0.0, 0.0)),
            modifiers: Modifiers::default(),
            touch_phase: TouchPhase::Moved,
            source: ScrollSource::Pointer,
        });
        window.run_until_parked();
        if retained {
            assert_eq!(renders.get(), 1);
        }
        assert_eq!(received_dy.get(), 0.0);

        window.simulate_event(ScrollEvent {
            position: point(px(100.), px(100.)),
            delta: ScrollDelta::Pixels(point(px(0.), px(120.))),
            modifiers: Modifiers::default(),
            touch_phase: TouchPhase::Moved,
            source: ScrollSource::Pointer,
        });
        window.run_until_parked();
        assert_eq!(
            received_pixels.get(),
            120.0,
            "real pixel deltas must propagate unchanged"
        );
        window.simulate_event(ScrollEvent {
            position: point(px(100.), px(100.)),
            delta: ScrollDelta::Pixels(point(px(0.), px(0.))),
            modifiers: Modifiers::default(),
            touch_phase: TouchPhase::Ended,
            source: ScrollSource::Pointer,
        });
        for _ in 0..40 {
            window.executor().advance_clock(Duration::from_millis(16));
            window.update(|window, cx| window.simulate_next_frame(cx));
            window.run_until_parked();
            if synthetic_frames.get() > 0 {
                break;
            }
        }
        assert!(
            synthetic_frames.get() > 0,
            "released trackpad momentum must emit marked synthetic pixel frames"
        );

        // A discrete wheel notch is eased across frames and repaints the target.
        let before_scroll = renders.get();
        window.simulate_event(ScrollEvent {
            position: point(px(100.), px(100.)),
            delta: ScrollDelta::Lines(point(0.0, -3.0)),
            modifiers: Modifiers::default(),
            touch_phase: TouchPhase::Moved,
            source: ScrollSource::Pointer,
        });
        for _ in 0..40 {
            window.executor().advance_clock(Duration::from_millis(16));
            window.update(|window, cx| {
                window.simulate_next_frame(cx);
            });
            window.run_until_parked();
            if (received_dy.get() - (-3.0)).abs() < 1e-3 {
                break;
            }
        }
        assert!(
            renders.get() > before_scroll,
            "eased wheel scroll must repaint target"
        );
        assert!(
            (received_dy.get() - (-3.0)).abs() < 1e-3,
            "expected total eased dy -3.0, got {}",
            received_dy.get()
        );

        // Once settled, idle mouse moves must stay retained.
        let settled_renders = renders.get();
        window.simulate_mouse_move(point(px(120.), px(120.)), None, Modifiers::default());
        window.run_until_parked();
        if retained {
            assert_eq!(renders.get(), settled_renders);
        }
    }
}
