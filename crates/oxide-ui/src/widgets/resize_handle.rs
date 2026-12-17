//! Standalone resize handle whose hover indicator follows the pointer and
//! whose resize cursor only appears when the handle is actually interactive.

use std::{cell::RefCell, rc::Rc};

use gpui_kit::{
    AnyElement, App, Axis, Bounds, Div, Element, ElementId, Entity, GlobalElementId, Hitbox,
    HitboxBehavior, InteractiveElement, Interactivity, IntoElement, MouseButton, MouseDownEvent,
    MouseExitEvent, MouseMoveEvent, MouseUpEvent, ParentElement as _, Pixels, Point, Render,
    StatefulInteractiveElement, Styled as _, Window,
    base::{ResizeHandleState, TestSupportExt as _, Transition, transition},
    component::theme::ActiveTheme as _,
    deferred, div,
    prelude::FluentBuilder as _,
    px,
};

pub use gpui_kit::component::resizable::HandleEdge;

const HANDLE_PADDING: Pixels = px(4.);
const HANDLE_SIZE: Pixels = px(1.);
const INDICATOR_THICKNESS: Pixels = px(3.);

type DragConstructor<T, E> = Box<dyn Fn(&T, &Point<Pixels>, &mut Window, &mut App) -> Entity<E>>;

/// Creates a standalone resize handle that renders its hover pill at the
/// pointer position and only shows the resize cursor when interactive.
pub fn resize_handle<T: 'static, E: 'static + Render>(
    id: impl Into<ElementId>,
    axis: Axis,
) -> ResizeHandle<T, E> {
    ResizeHandle::new(id, axis)
}

/// A band that resizes along one axis when dragged.
pub struct ResizeHandle<T: 'static, E: 'static + Render> {
    id: ElementId,
    axis: Axis,
    edge: Option<HandleEdge>,
    drag: Option<(T, DragConstructor<T, E>)>,
    base: Div,
}

impl<T: 'static, E: 'static + Render> ResizeHandle<T, E> {
    fn new(id: impl Into<ElementId>, axis: Axis) -> Self {
        Self {
            id: id.into(),
            axis,
            edge: None,
            drag: None,
            base: div(),
        }
    }

    /// Starts a drag carrying `value` when the band is pressed and moved.
    pub fn on_drag(
        mut self,
        value: T,
        f: impl Fn(&T, &Point<Pixels>, &mut Window, &mut App) -> Entity<E> + 'static,
    ) -> Self {
        self.drag = Some((value, Box::new(f)));
        self
    }

    /// Keeps the whole handle inside its container, hugging `edge`.
    pub fn inside(mut self, edge: HandleEdge) -> Self {
        self.edge = Some(edge);
        self
    }
}

impl<T: 'static, E: 'static + Render> InteractiveElement for ResizeHandle<T, E> {
    fn interactivity(&mut self) -> &mut Interactivity {
        self.base.interactivity()
    }
}

impl<T: 'static, E: 'static + Render> StatefulInteractiveElement for ResizeHandle<T, E> {}

impl<T: 'static, E: 'static + Render> gpui_kit::base::InteractiveElementExt for ResizeHandle<T, E> {}

#[derive(Default, Debug)]
struct HandleStateInner {
    state: ResizeHandleState,
    pointer_pos: Option<Point<Pixels>>,
    bounds: Option<Bounds<Pixels>>,
}

#[derive(Default, Debug, Clone)]
struct SharedHandleState {
    inner: Rc<RefCell<HandleStateInner>>,
}

impl SharedHandleState {
    fn state(&self) -> ResizeHandleState {
        self.inner.borrow().state
    }

    fn pointer_pos(&self) -> Option<Point<Pixels>> {
        self.inner.borrow().pointer_pos
    }

    fn bounds(&self) -> Option<Bounds<Pixels>> {
        self.inner.borrow().bounds
    }

    fn set_bounds(&self, bounds: Bounds<Pixels>) {
        self.inner.borrow_mut().bounds = Some(bounds);
    }

    /// Updates state and optional pointer position; returns `true` if a repaint is needed.
    fn update(&self, state: ResizeHandleState, pointer_pos: Option<Point<Pixels>>) -> bool {
        let mut inner = self.inner.borrow_mut();
        let state_changed = inner.state != state;
        let pos_changed = pointer_pos.is_some() && inner.pointer_pos != pointer_pos;
        inner.state = state;
        if let Some(pos) = pointer_pos {
            inner.pointer_pos = Some(pos);
        }
        state_changed || (state != ResizeHandleState::Idle && pos_changed)
    }
}

fn indicator(state: ResizeHandleState) -> (Pixels, f32) {
    match state {
        ResizeHandleState::Idle => (px(0.), 0.),
        ResizeHandleState::Hovered => (px(20.), 0.35),
        ResizeHandleState::Pressed => (px(28.), 0.6),
        ResizeHandleState::Dragging => (px(44.), 0.9),
    }
}

fn pill_offset(
    axis: Axis,
    pointer_pos: Option<Point<Pixels>>,
    bounds: Option<Bounds<Pixels>>,
    length: Pixels,
) -> Pixels {
    let Some(bounds) = bounds else {
        return px(0.);
    };
    let track_len = match axis {
        Axis::Horizontal => bounds.size.height,
        Axis::Vertical => bounds.size.width,
    };
    let max_offset = (track_len - length).max(px(0.));
    let Some(pos) = pointer_pos else {
        return max_offset * 0.5;
    };
    let local = match axis {
        Axis::Horizontal => pos.y - bounds.origin.y,
        Axis::Vertical => pos.x - bounds.origin.x,
    };
    (local - length * 0.5).clamp(px(0.), max_offset)
}

impl<T: 'static, E: 'static + Render> Element for ResizeHandle<T, E> {
    type RequestLayoutState = AnyElement;
    type PrepaintState = Hitbox;

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        id: Option<&GlobalElementId>,
        _: Option<&gpui_kit::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (gpui_kit::LayoutId, Self::RequestLayoutState) {
        let neg_offset = -HANDLE_PADDING;
        let axis = self.axis;
        let edge = self.edge;
        let hug_extent = HANDLE_SIZE + HANDLE_PADDING;
        let straddle_extent = HANDLE_SIZE + HANDLE_PADDING * 2.;
        let base = std::mem::replace(&mut self.base, div());
        let drag = self.drag.take();

        let Some(id) = id else {
            let mut el = div().into_any_element();
            return (el.request_layout(window, cx), el);
        };

        window.with_element_state(id, |state, window| {
            let state: SharedHandleState = state.unwrap_or_default();
            let handle_state = state.state();
            let interactive = handle_state != ResizeHandleState::Idle;

            let (target_length, target_opacity) = indicator(handle_state);
            let motion = cx.theme().motion_tokens();
            let policy = Transition::new(motion.duration_fast).easing(motion.easing_move.clone());
            let length = transition(
                "resizable-handle-indicator-length",
                target_length,
                policy.clone(),
                window,
                cx,
            );
            let opacity = transition(
                "resizable-handle-indicator-opacity",
                target_opacity,
                policy,
                window,
                cx,
            )
            .clamp(0., 1.);

            let offset = pill_offset(axis, state.pointer_pos(), state.bounds(), length);
            let overhang = (INDICATOR_THICKNESS - px(1.)) * -0.5;

            let hairline = div()
                .relative()
                .flex_none()
                .bg(cx.theme().border)
                .map(|line| match axis {
                    Axis::Horizontal => line.w(HANDLE_SIZE).h_full(),
                    Axis::Vertical => line.h(HANDLE_SIZE).w_full(),
                })
                .when(length > px(0.5), |line| {
                    let pill = div()
                        .absolute()
                        .rounded(cx.theme().radius_full())
                        .bg(cx.theme().muted_foreground)
                        .opacity(opacity)
                        .map(|pill| match axis {
                            Axis::Horizontal => pill
                                .top(offset)
                                .left(overhang)
                                .w(INDICATOR_THICKNESS)
                                .h(length),
                            Axis::Vertical => pill
                                .left(offset)
                                .top(overhang)
                                .h(INDICATOR_THICKNESS)
                                .w(length),
                        });
                    line.child(match edge {
                        Some(_) => deferred(pill).into_any_element(),
                        None => pill.into_any_element(),
                    })
                });

            let mut el = base
                .id(self.id.clone())
                .test_support()
                .occlude()
                .absolute()
                .flex_shrink_0()
                .group("handle")
                .when(interactive, |this| match axis {
                    Axis::Horizontal => this.cursor_col_resize(),
                    Axis::Vertical => this.cursor_row_resize(),
                })
                .when_some(drag, |this, (value, on_drag)| {
                    this.on_drag(value, move |value, position, window, cx| {
                        on_drag(value, &position, window, cx)
                    })
                })
                .map(|this| match (edge, axis) {
                    (Some(HandleEdge::Trailing), Axis::Horizontal) => this
                        .top_0()
                        .right_0()
                        .h_full()
                        .w(hug_extent)
                        .pl(HANDLE_PADDING),
                    (Some(HandleEdge::Leading), Axis::Horizontal) => this
                        .top_0()
                        .left_0()
                        .h_full()
                        .w(hug_extent)
                        .pr(HANDLE_PADDING),
                    (Some(HandleEdge::Trailing), Axis::Vertical) => this
                        .bottom_0()
                        .left_0()
                        .w_full()
                        .h(hug_extent)
                        .pt(HANDLE_PADDING),
                    (Some(HandleEdge::Leading), Axis::Vertical) => this
                        .top_0()
                        .left_0()
                        .w_full()
                        .h(hug_extent)
                        .pb(HANDLE_PADDING),
                    (None, Axis::Horizontal) => this
                        .top_0()
                        .left(neg_offset)
                        .h_full()
                        .w(straddle_extent)
                        .px(HANDLE_PADDING),
                    (None, Axis::Vertical) => this
                        .top(neg_offset)
                        .left_0()
                        .w_full()
                        .h(straddle_extent)
                        .py(HANDLE_PADDING),
                })
                .child(hairline)
                .into_any_element();

            let layout_id = el.request_layout(window, cx);
            ((layout_id, el), state)
        })
    }

    fn prepaint(
        &mut self,
        id: Option<&GlobalElementId>,
        _: Option<&gpui_kit::InspectorElementId>,
        bounds: Bounds<Pixels>,
        request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        request_layout.prepaint(window, cx);
        if let Some(id) = id {
            window.with_element_state(id, |state: Option<SharedHandleState>, _| {
                let state = state.unwrap_or_default();
                state.set_bounds(bounds);
                ((), state)
            });
        }
        window.insert_hitbox(bounds, HitboxBehavior::Normal)
    }

    fn paint(
        &mut self,
        id: Option<&GlobalElementId>,
        _: Option<&gpui_kit::InspectorElementId>,
        _: Bounds<Pixels>,
        request_layout: &mut Self::RequestLayoutState,
        hitbox: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        request_layout.paint(window, cx);
        let hitbox = hitbox.clone();

        let Some(id) = id else {
            return;
        };

        window.with_element_state(id, |state: Option<SharedHandleState>, window| {
            let state = state.unwrap_or_default();

            window.on_mouse_event({
                let hitbox = hitbox.clone();
                move |ev: &MouseDownEvent, phase, window, _| {
                    if phase.capture()
                        && ev.button == MouseButton::Left
                        && hitbox.is_hovered_at(ev.position, window)
                    {
                        window.prevent_default();
                    }
                }
            });

            window.on_mouse_event({
                let state = state.clone();
                let hitbox = hitbox.clone();
                move |ev: &MouseDownEvent, phase, window, _| {
                    if phase.bubble()
                        && ev.button == MouseButton::Left
                        && hitbox.is_hovered_at(ev.position, window)
                        && state.update(ResizeHandleState::Pressed, Some(ev.position))
                    {
                        window.refresh();
                    }
                }
            });

            window.on_mouse_event({
                let state = state.clone();
                let hitbox = hitbox.clone();
                move |ev: &MouseMoveEvent, phase, window, cx| {
                    if phase.capture()
                        && ev.pressed_button != Some(MouseButton::Left)
                        && state.state().is_active()
                    {
                        state.update(ResizeHandleState::Idle, None);
                        cx.stop_active_drag(window);
                        window.refresh();
                    }
                    if !phase.bubble() {
                        return;
                    }

                    let (next, pos) = match state.state() {
                        engaged if engaged.is_active() => {
                            (ResizeHandleState::Dragging, Some(ev.position))
                        }
                        _ if hitbox.is_hovered_at(ev.position, window) => {
                            (ResizeHandleState::Hovered, Some(ev.position))
                        }
                        _ => (ResizeHandleState::Idle, None),
                    };
                    if state.update(next, pos) {
                        window.refresh();
                    }
                }
            });

            window.on_mouse_event({
                let state = state.clone();
                move |_: &MouseExitEvent, phase, window, cx| {
                    if phase.capture() && state.state().is_active() {
                        state.update(ResizeHandleState::Idle, None);
                        cx.stop_active_drag(window);
                        window.refresh();
                    }
                }
            });

            window.on_mouse_event({
                let state = state.clone();
                let hitbox = hitbox.clone();
                move |ev: &MouseUpEvent, _, window, _| {
                    if !state.state().is_active() {
                        return;
                    }
                    let (next, pos) = if hitbox.is_hovered_at(ev.position, window) {
                        (ResizeHandleState::Hovered, Some(ev.position))
                    } else {
                        (ResizeHandleState::Idle, None)
                    };
                    if state.update(next, pos) {
                        window.refresh();
                    }
                }
            });

            ((), state)
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::point;

    #[test]
    fn pill_offset_tracks_pointer_and_clamps_to_bounds() {
        let bounds = Bounds::new(point(px(100.), px(50.)), gpui_kit::size(px(5.), px(200.)));
        let length = px(20.);

        assert_eq!(
            pill_offset(
                Axis::Horizontal,
                Some(point(px(102.), px(150.))),
                Some(bounds),
                length
            ),
            px(90.)
        );
        assert_eq!(
            pill_offset(
                Axis::Horizontal,
                Some(point(px(102.), px(52.))),
                Some(bounds),
                length
            ),
            px(0.)
        );
        assert_eq!(
            pill_offset(
                Axis::Horizontal,
                Some(point(px(102.), px(248.))),
                Some(bounds),
                length
            ),
            px(180.)
        );

        let h_bounds = Bounds::new(point(px(0.), px(300.)), gpui_kit::size(px(240.), px(5.)));
        assert_eq!(
            pill_offset(
                Axis::Vertical,
                Some(point(px(60.), px(302.))),
                Some(h_bounds),
                length
            ),
            px(50.)
        );
    }

    #[gpui_kit::test]
    async fn resize_handle_repaints_on_hover_and_stays_retained_when_idle(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        use std::cell::Cell;

        cx.update(|cx| {
            gpui_kit::init(cx);
        });

        struct Harness {
            renders: Rc<Cell<usize>>,
        }

        impl Render for Harness {
            fn render(
                &mut self,
                _: &mut Window,
                _: &mut gpui_kit::Context<Self>,
            ) -> impl IntoElement {
                self.renders.set(self.renders.get() + 1);
                div()
                    .relative()
                    .w(px(240.))
                    .h(px(200.))
                    .child(resize_handle::<(), Harness>(
                        "test-handle",
                        Axis::Horizontal,
                    ))
            }
        }

        let renders = Rc::new(Cell::new(0));
        let (_, window) = cx.add_window_view(|_, _| Harness {
            renders: Rc::clone(&renders),
        });
        window.run_until_parked();
        assert_eq!(renders.get(), 1);
        let retained = window.update(|window, _| window.view_retention());

        // Moving the mouse outside the handle while Idle must not trigger window.refresh().
        window.simulate_mouse_move(point(px(180.), px(100.)), None, Default::default());
        window.run_until_parked();
        if retained {
            assert_eq!(renders.get(), 1);
        }

        // Hovering the handle transitions Idle -> Hovered and repaints.
        let before_hover = renders.get();
        window.simulate_mouse_move(point(px(2.), px(100.)), None, Default::default());
        window.run_until_parked();
        assert!(
            renders.get() > before_hover,
            "hovering resize handle must repaint"
        );

        // Moving off the handle transitions Hovered -> Idle, then further idle moves stay retained.
        window.simulate_mouse_move(point(px(180.), px(100.)), None, Default::default());
        window.run_until_parked();
        let after_exit = renders.get();

        window.simulate_mouse_move(point(px(190.), px(110.)), None, Default::default());
        window.run_until_parked();
        if retained {
            assert_eq!(
                renders.get(),
                after_exit,
                "idle mouse moves outside handle must not trigger redundant repaints"
            );
        }
    }
}
