//! Middle-click autoscroll over the editor and the previews.

use super::*;

impl CodeWorkbenchView {
    fn schedule_code_middle_scroll_tick(&mut self, window: &Window, cx: &mut Context<Self>) {
        let Some(tab) = self.active_tab_mut() else {
            return;
        };
        if tab.buffer.code_middle_scroll.is_none() || tab.buffer.code_middle_scroll_tick {
            return;
        }
        tab.buffer.code_middle_scroll_tick = true;
        let view = cx.entity().downgrade();
        let path = tab.path.clone();
        window.on_next_frame(move |window, cx| {
            let _updated = view.update(cx, |this, cx| {
                let Some(tab) = this.model.tab_mut(&path) else {
                    return;
                };
                tab.buffer.code_middle_scroll_tick = false;
                let Some(ms) = tab.buffer.code_middle_scroll.as_mut() else {
                    return;
                };
                let dt_secs = middle_scroll_dt(ms, Instant::now());
                let (vx, vy) = middle_scroll_delta_for_dt(*ms, dt_secs, true, true);
                if vx != 0.0 || vy != 0.0 {
                    let offset = tab.buffer.editor_state.read(cx).scroll_offset();
                    tab.buffer.editor_state.update(cx, |state, cx| {
                        state.set_scroll_offset(point(offset.x - px(vx), offset.y - px(vy)), cx);
                    });
                } else {
                    // Inside the deadzone the tick carried no motion: forget it, so pausing there
                    // and then moving out never charges the pause's elapsed time as one frame.
                    ms.last_tick = None;
                }
                if tab.buffer.code_middle_scroll.is_some() {
                    this.schedule_code_middle_scroll_tick(window, cx);
                }
            });
        });
    }

    pub(super) fn toggle_code_middle_scroll(
        &mut self,
        position: Point<Pixels>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(tab) = self.active_tab_mut() {
            Self::toggle_middle_scroll_slot(&mut tab.buffer.code_middle_scroll, position);
            if tab.buffer.code_middle_scroll.is_some() {
                self.schedule_code_middle_scroll_tick(window, cx);
            }
            cx.notify();
        }
    }

    pub(super) fn clear_code_middle_scroll(&mut self, cx: &mut Context<Self>) {
        if let Some(tab) = self.active_tab_mut()
            && tab.buffer.code_middle_scroll.take().is_some()
        {
            cx.notify();
        }
    }

    pub(super) fn update_code_middle_scroll(
        &mut self,
        position: Point<Pixels>,
        middle_held: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(tab) = self.active_tab_mut()
            && Self::update_middle_scroll_slot(
                &mut tab.buffer.code_middle_scroll,
                position,
                middle_held,
            )
        {
            self.schedule_code_middle_scroll_tick(window, cx);
            cx.notify();
        }
    }

    pub(super) fn finish_code_middle_scroll(&mut self, cx: &mut Context<Self>) {
        if let Some(tab) = self.active_tab_mut()
            && Self::finish_middle_scroll_slot(&mut tab.buffer.code_middle_scroll)
        {
            cx.notify();
        }
    }

    pub(super) fn toggle_middle_scroll_slot(
        slot: &mut Option<MiddleScrollState>,
        position: Point<Pixels>,
    ) {
        if slot.is_some() {
            *slot = None;
        } else {
            *slot = Some(MiddleScrollState {
                origin: position,
                cursor: position,
                moved_while_held: false,
                locked: false,
                last_tick: None,
            });
        }
    }

    pub(super) fn update_middle_scroll_slot(
        slot: &mut Option<MiddleScrollState>,
        position: Point<Pixels>,
        middle_held: bool,
    ) -> bool {
        let Some(state) = slot.as_mut() else {
            return false;
        };
        state.cursor = position;
        if middle_held && !state.locked {
            let dx = f32::from(position.x - state.origin.x);
            let dy = f32::from(position.y - state.origin.y);
            if dx * dx + dy * dy > 36.0 {
                state.moved_while_held = true;
            }
        }
        true
    }

    pub(super) fn finish_middle_scroll_slot(slot: &mut Option<MiddleScrollState>) -> bool {
        let Some(state) = slot.as_mut() else {
            return false;
        };
        if state.moved_while_held {
            *slot = None;
        } else {
            state.locked = true;
        }
        true
    }

    pub(crate) fn toggle_delimited_middle_scroll(
        &mut self,
        position: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        if let Some(tab) = self.active_tab_mut() {
            cancel_smooth_scroll(&tab.preview_state.delimited_smooth_scroll);
            Self::toggle_middle_scroll_slot(
                &mut tab.preview_state.delimited_middle_scroll,
                position,
            );
            cx.notify();
        }
    }

    pub(crate) fn clear_delimited_middle_scroll(&mut self, cx: &mut Context<Self>) {
        if let Some(tab) = self.active_tab_mut()
            && tab.preview_state.delimited_middle_scroll.take().is_some()
        {
            cx.notify();
        }
    }

    pub(crate) fn update_delimited_middle_scroll(
        &mut self,
        position: Point<Pixels>,
        middle_held: bool,
        cx: &mut Context<Self>,
    ) {
        if let Some(tab) = self.active_tab_mut()
            && Self::update_middle_scroll_slot(
                &mut tab.preview_state.delimited_middle_scroll,
                position,
                middle_held,
            )
        {
            cx.notify();
        }
    }

    pub(crate) fn finish_delimited_middle_scroll(&mut self, cx: &mut Context<Self>) {
        if let Some(tab) = self.active_tab_mut()
            && Self::finish_middle_scroll_slot(&mut tab.preview_state.delimited_middle_scroll)
        {
            cx.notify();
        }
    }
}
