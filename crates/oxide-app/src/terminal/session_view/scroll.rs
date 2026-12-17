//! Scrolling, the wheel and mouse of a full-screen program, and drag selection past an edge.

use std::time::Duration;

use gpui_kit::{App, Context, Window, point, px};

use super::TerminalSessionView;
use crate::terminal::model::Resize;
use oxide_ui::bridge::run_core;

/// How long a resize settles before finished blocks are wrapped again.
pub(super) const REWRAP_DEBOUNCE: Duration = Duration::from_millis(120);
use crate::terminal::grid_element::{
    TerminalGridScroll, TerminalMouseKind, encode_mouse_event, fullscreen_scroll_window,
    selection_autoscroll_speed_px_per_sec, terminal_cell_line_height,
};
use oxide_ui::theme::OxideTheme;

#[derive(Clone, Copy)]
enum ScrollTarget {
    Fullscreen,
    Inline,
}

impl TerminalSessionView {
    /// Whether incoming inline output should auto-scroll to the bottom.
    pub(super) fn follows_output(&self) -> bool {
        self.follow_output
    }

    pub(super) fn is_inline_at_bottom(&self) -> bool {
        let max = self.scroll_handle.max_offset().y;
        self.scroll_handle.offset().y <= -max + px(4.)
    }

    pub(super) fn current_terminal_line_height(&self, cx: &App) -> f32 {
        let size = f32::from(
            OxideTheme::read(cx)
                .appearance
                .font_style(oxide_ui::theme::FontRole::Terminal)
                .size,
        );
        terminal_cell_line_height(size)
    }

    pub(super) fn max_fullscreen_scroll_px(&self, line_height: f32) -> f32 {
        (self.model.fullscreen_parser.screen().scrollback_len() as f32) * line_height
    }

    #[cfg(test)]
    pub(super) fn is_fullscreen_scrolled_up(&self) -> bool {
        self.model.ssh_session.is_some()
            && !self.model.ssh_peek_blocks
            && !self.model.fullscreen_parser.screen().alternate_screen()
            && self.fullscreen_scroll_offset_px > 0.5
    }

    pub(super) fn cancel_scroll_animations(&mut self) {
        self.fullscreen_scroll_ease.cancel();
        self.inline_scroll_ease.cancel();
    }

    pub(super) fn snap_fullscreen_to_bottom(&mut self, cx: &mut Context<Self>) {
        self.fullscreen_scroll_ease.cancel();
        if self.fullscreen_scroll_offset_px != 0.0 {
            self.fullscreen_scroll_offset_px = 0.0;
            cx.notify();
        }
    }

    pub(super) fn clear_fullscreen_scrollback(&mut self, cx: &mut Context<Self>) {
        self.fullscreen_scroll_ease.cancel();
        self.fullscreen_scroll_offset_px = 0.0;
        self.fullscreen_selection = None;
        self.model.clear_fullscreen_scrollback();
        cx.notify();
    }

    fn schedule_scroll_tick(
        &mut self,
        target: ScrollTarget,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let (scheduled, ease) = match target {
            ScrollTarget::Fullscreen => (
                &mut self.fullscreen_scroll_tick_scheduled,
                &mut self.fullscreen_scroll_ease,
            ),
            ScrollTarget::Inline => (
                &mut self.inline_scroll_tick_scheduled,
                &mut self.inline_scroll_ease,
            ),
        };
        if *scheduled || ease.is_idle() {
            return;
        }
        *scheduled = true;
        let entity = cx.entity();
        window.on_next_frame(move |window, cx| {
            entity.update(cx, |this, cx| {
                let now = cx.background_executor().now();
                let reduce_motion = cx.reduce_motion();
                let (scheduled, ease) = match target {
                    ScrollTarget::Fullscreen => (
                        &mut this.fullscreen_scroll_tick_scheduled,
                        &mut this.fullscreen_scroll_ease,
                    ),
                    ScrollTarget::Inline => (
                        &mut this.inline_scroll_tick_scheduled,
                        &mut this.inline_scroll_ease,
                    ),
                };
                *scheduled = false;
                let step = if reduce_motion {
                    ease.drain_all()
                } else {
                    ease.advance(now)
                };
                let mut hit_bound = false;
                if let Some(delta) = step {
                    hit_bound = match target {
                        ScrollTarget::Fullscreen => {
                            let line_h = this.current_terminal_line_height(cx);
                            let max_px = this.max_fullscreen_scroll_px(line_h);
                            let next =
                                (this.fullscreen_scroll_offset_px + delta).clamp(0.0, max_px);
                            if (next - this.fullscreen_scroll_offset_px).abs() > 1e-4 {
                                this.fullscreen_scroll_offset_px = next;
                                cx.notify();
                            }
                            (next <= 0.0 && delta < 0.0) || (next >= max_px && delta > 0.0)
                        }
                        ScrollTarget::Inline => {
                            let cur = this.scroll_handle.offset();
                            let max_y = f32::from(this.scroll_handle.max_offset().y).max(0.0);
                            let next_y = (f32::from(cur.y) + delta).clamp(-max_y, 0.0);
                            this.scroll_handle.set_offset(point(cur.x, px(next_y)));
                            if this.is_inline_at_bottom() {
                                this.follow_output = true;
                            }
                            cx.notify();
                            (next_y >= 0.0 && delta > 0.0) || (next_y <= -max_y && delta < 0.0)
                        }
                    };
                }
                let ease = match target {
                    ScrollTarget::Fullscreen => &mut this.fullscreen_scroll_ease,
                    ScrollTarget::Inline => &mut this.inline_scroll_ease,
                };
                if hit_bound {
                    ease.cancel();
                }
                if !ease.is_idle() {
                    this.schedule_scroll_tick(target, window, cx);
                }
            });
        });
    }

    pub(super) fn maybe_schedule_drag_autoscroll(
        &mut self,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if self.drag_autoscroll_scheduled {
            return;
        }
        let Some(mouse_pos) = self.drag_mouse_pos.get() else {
            return;
        };
        let Some(geom) = self.drag_geometry.get() else {
            return;
        };
        let has_drag = self.drag_anchor.get().is_some()
            || self
                .model
                .blocks
                .iter()
                .any(|b| b.drag_anchor.get().is_some());
        if !has_drag {
            return;
        }
        let down_y = self.drag_down_pos.get().map(|p| f32::from(p.y));
        let speed = selection_autoscroll_speed_px_per_sec(
            f32::from(mouse_pos.y),
            down_y,
            geom.viewport_top,
            geom.viewport_bottom,
            geom.line_height,
        );
        if speed == 0.0 {
            self.drag_autoscroll_last_tick = None;
            return;
        }
        self.drag_autoscroll_scheduled = true;
        if self.drag_autoscroll_last_tick.is_none() {
            self.drag_autoscroll_last_tick = Some(cx.background_executor().now());
        }
        let entity = cx.entity();
        window.on_next_frame(move |window, cx| {
            entity.update(cx, |this, cx| {
                this.step_drag_autoscroll(window, cx);
            });
        });
    }

    pub(super) fn step_drag_autoscroll(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.drag_autoscroll_scheduled = false;
        let Some(mouse_pos) = self.drag_mouse_pos.get() else {
            self.drag_autoscroll_last_tick = None;
            return;
        };
        let Some(mut geom) = self.drag_geometry.get() else {
            self.drag_autoscroll_last_tick = None;
            return;
        };
        let now = cx.background_executor().now();
        let raw_dt = self
            .drag_autoscroll_last_tick
            .map(|prev| now.saturating_duration_since(prev).as_secs_f32())
            .unwrap_or(0.0);
        let dt = if raw_dt <= 0.0 {
            1.0 / 60.0
        } else {
            raw_dt.clamp(0.001, 0.05)
        };
        let down_y = self.drag_down_pos.get().map(|p| f32::from(p.y));
        let speed = selection_autoscroll_speed_px_per_sec(
            f32::from(mouse_pos.y),
            down_y,
            geom.viewport_top,
            geom.viewport_bottom,
            geom.line_height,
        );
        if speed == 0.0 {
            self.drag_autoscroll_last_tick = None;
            return;
        }
        let delta_px = speed * dt;

        let mut scrolled = false;
        if let Some(start) = self.drag_anchor.get() {
            let alt_screen = self.model.fullscreen_parser.screen().alternate_screen();
            if self.model.ssh_session.is_some() && !alt_screen && geom.line_height > 0.0 {
                self.fullscreen_scroll_ease.cancel();
                let max_px = self.max_fullscreen_scroll_px(geom.line_height);
                let next = (self.fullscreen_scroll_offset_px - delta_px).clamp(0.0, max_px);
                if (next - self.fullscreen_scroll_offset_px).abs() > 1e-4 {
                    self.fullscreen_scroll_offset_px = next;
                    let (screen_rows, _) = self.model.fullscreen_parser.screen().size();
                    let (_, start_row, _, subpixel_shift) = fullscreen_scroll_window(
                        self.model.fullscreen_parser.screen().scrollback_len(),
                        screen_rows.get(),
                        (geom.viewport_bottom - geom.viewport_top).max(0.0),
                        geom.line_height,
                        next,
                        alt_screen,
                    );
                    geom.start_row = start_row;
                    geom.row_origin_y = geom.viewport_top + subpixel_shift;
                    self.drag_geometry.set(Some(geom));
                    let end = geom.cell_at_clamped(f32::from(mouse_pos.x), f32::from(mouse_pos.y));
                    if end != start {
                        self.fullscreen_selection = Some((start, end));
                    }
                    scrolled = true;
                    cx.notify();
                }
            }
        } else if let Some((block_ix, start)) = self
            .model
            .blocks
            .iter()
            .enumerate()
            .find_map(|(ix, b)| b.drag_anchor.get().map(|a| (ix, a)))
        {
            self.inline_scroll_ease.cancel();
            let cur = self.scroll_handle.offset();
            let max_y = f32::from(self.scroll_handle.max_offset().y).max(0.0);
            let next_y = (f32::from(cur.y) - delta_px).clamp(-max_y, 0.0);
            let shift_y = next_y - f32::from(cur.y);
            if shift_y.abs() > 1e-4 {
                self.scroll_handle.set_offset(point(cur.x, px(next_y)));
                geom.row_origin_y += shift_y;
                self.drag_geometry.set(Some(geom));
                let end = geom.cell_at_clamped(f32::from(mouse_pos.x), f32::from(mouse_pos.y));
                if end != start
                    && let Some(block) = self.model.blocks.get_mut(block_ix)
                {
                    block.selection = Some((start, end));
                }
                scrolled = true;
                cx.notify();
            }
        }

        if scrolled {
            self.drag_autoscroll_last_tick = Some(now);
            self.maybe_schedule_drag_autoscroll(window, cx);
        } else {
            self.drag_autoscroll_last_tick = None;
        }
    }

    /// Sends a wheel turn to the full-screen program: as mouse wheel events when it asked for the
    /// mouse, as arrow keys in alternate screen, or as 1:1 sub-pixel primary-screen scrollback in SSH.
    pub(super) fn scroll_fullscreen(&mut self, scroll: TerminalGridScroll, cx: &mut Context<Self>) {
        if self.link_hint.take().is_some() {
            cx.notify();
        }
        let (mouse_mode, mouse_encoding) = self.model.active_mouse_protocol();
        let screen = self.model.fullscreen_parser.screen();
        if mouse_mode == vt100::MouseProtocolMode::None && !screen.alternate_screen() {
            if self.model.ssh_session.is_some() && scroll.line_height > 0.0 {
                if scroll.is_pixels {
                    self.fullscreen_scroll_ease.cancel();
                }
                let max_px = self.max_fullscreen_scroll_px(scroll.line_height);
                let next = (self.fullscreen_scroll_offset_px + scroll.delta_px).clamp(0.0, max_px);
                if (next - self.fullscreen_scroll_offset_px).abs() > 1e-4 {
                    self.fullscreen_scroll_offset_px = next;
                    cx.notify();
                }
            }
            return;
        }

        let lines = if scroll.line_height > 0.0 {
            scroll.delta_px / scroll.line_height
        } else {
            return;
        };
        self.wheel_lines += lines;
        let steps = self.wheel_lines.trunc();
        if steps == 0.0 {
            return;
        }
        self.wheel_lines -= steps;
        let up = steps > 0.0;
        let count = steps.abs().min(50.0) as usize;
        let mut bytes = Vec::new();
        if mouse_mode != vt100::MouseProtocolMode::None {
            let button: u16 = if up { 64 } else { 65 };
            let (x, y) = (scroll.col.saturating_add(1), scroll.row.saturating_add(1));
            for _ in 0..count {
                match mouse_encoding {
                    vt100::MouseProtocolEncoding::Sgr => {
                        bytes.extend_from_slice(format!("\x1b[<{button};{x};{y}M").as_bytes());
                    }
                    vt100::MouseProtocolEncoding::Utf8 => {
                        bytes.extend_from_slice(b"\x1b[M");
                        for v in [button + 32, x + 32, y + 32] {
                            let ch = char::from_u32(u32::from(v)).unwrap_or(' ');
                            let mut buf = [0u8; 4];
                            bytes.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
                        }
                    }
                    vt100::MouseProtocolEncoding::Default => {
                        bytes.extend_from_slice(b"\x1b[M");
                        for v in [button + 32, x + 32, y + 32] {
                            bytes.push(u8::try_from(v).unwrap_or(u8::MAX));
                        }
                    }
                }
            }
        } else if screen.alternate_screen() {
            let key: &[u8] = match (up, screen.application_cursor()) {
                (true, true) => b"\x1bOA",
                (true, false) => b"\x1b[A",
                (false, true) => b"\x1bOB",
                (false, false) => b"\x1b[B",
            };
            for _ in 0..count {
                bytes.extend_from_slice(key);
            }
        }
        if !bytes.is_empty() {
            self.write_bytes(bytes, cx);
        }
    }

    pub(super) fn handle_mouse_event(
        &mut self,
        kind: TerminalMouseKind,
        row: u16,
        col: u16,
        modifiers: gpui_kit::Modifiers,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if matches!(kind, TerminalMouseKind::Down(_)) {
            self.focus_handle.focus(window, cx);
        }
        let (mouse_mode, mouse_encoding) = self.model.active_mouse_protocol();
        if let Some(bytes) =
            encode_mouse_event(mouse_mode, mouse_encoding, kind, row, col, modifiers)
        {
            self.model.mark_ssh_user_interacted();
            self.write_bytes(bytes, cx);
        }
    }

    pub(super) fn handle_scroll_jump_key(
        &mut self,
        key: &str,
        fullscreen: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let now = cx.background_executor().now();
        if fullscreen {
            let line_h = self.current_terminal_line_height(cx);
            let page_px = (f32::from(self.model.pty_rows) * line_h).max(line_h * 4.0) * 0.9;
            let max_px = self.max_fullscreen_scroll_px(line_h);
            match key {
                "pageup" => {
                    self.fullscreen_scroll_ease.push(page_px, now);
                }
                "pagedown" => {
                    self.fullscreen_scroll_ease.push(-page_px, now);
                }
                "home" => {
                    self.fullscreen_scroll_ease
                        .set_target(max_px - self.fullscreen_scroll_offset_px, now);
                }
                "end" => {
                    self.fullscreen_scroll_ease
                        .set_target(-self.fullscreen_scroll_offset_px, now);
                }
                _ => return,
            }
            if cx.reduce_motion() {
                if let Some(delta_px) = self.fullscreen_scroll_ease.drain_all() {
                    let next = (self.fullscreen_scroll_offset_px + delta_px).clamp(0.0, max_px);
                    self.fullscreen_scroll_offset_px = next;
                    cx.notify();
                }
            } else {
                self.schedule_scroll_tick(ScrollTarget::Fullscreen, window, cx);
            }
        } else {
            let viewport_h = f32::from(self.scroll_handle.bounds().size.height).max(200.0);
            let cur_y = f32::from(self.scroll_handle.offset().y);
            let max_y = f32::from(self.scroll_handle.max_offset().y).max(0.0);
            match key {
                "pageup" => {
                    self.follow_output = false;
                    self.inline_scroll_ease.push(viewport_h * 0.9, now);
                }
                "pagedown" => {
                    self.inline_scroll_ease.push(-viewport_h * 0.9, now);
                    if cur_y - viewport_h * 0.9 <= -max_y + 4.0 {
                        self.follow_output = true;
                    }
                }
                "home" => {
                    self.follow_output = false;
                    self.inline_scroll_ease.set_target(0.0 - cur_y, now);
                }
                "end" => {
                    self.follow_output = true;
                    self.inline_scroll_ease.set_target(-max_y - cur_y, now);
                }
                _ => return,
            }
            if cx.reduce_motion() {
                if let Some(delta_y) = self.inline_scroll_ease.drain_all() {
                    let cur = self.scroll_handle.offset();
                    let next_y = (f32::from(cur.y) + delta_y).clamp(-max_y, 0.0);
                    self.scroll_handle.set_offset(point(cur.x, px(next_y)));
                    if next_y <= -max_y + 4.0 {
                        self.follow_output = true;
                    }
                    cx.notify();
                }
            } else {
                self.schedule_scroll_tick(ScrollTarget::Inline, window, cx);
            }
        }
    }
}

impl TerminalSessionView {
    /// Forgets what the view kept about a full-screen screen that is gone.
    pub(super) fn forget_fullscreen_view(&mut self) {
        self.fullscreen_selection = None;
        self.fullscreen_scroll_offset_px = 0.0;
        self.fullscreen_scroll_ease.cancel();
    }

    /// Keeps the rows on screen in place when new ones arrive below a scrolled-up view.
    pub(super) fn keep_scroll_position(&mut self, rows: usize, cx: &App) {
        if self.fullscreen_scroll_offset_px > 0.0 {
            let line_h = self.current_terminal_line_height(cx);
            let max_px = self.max_fullscreen_scroll_px(line_h);
            let delta = rows as f32 * line_h;
            self.fullscreen_scroll_offset_px =
                (self.fullscreen_scroll_offset_px + delta).clamp(0.0, max_px);
        }
    }

    pub(super) fn resize_pty(&mut self, rows: u16, cols: u16, cx: &mut Context<Self>) {
        let rewrap = match self.model.resize(rows, cols) {
            Resize::Unchanged => return,
            Resize::Done => None,
            Resize::Rewrap(rewrap) => Some(rewrap),
        };
        // Finished blocks rewrap off the UI thread after a short debounce, so dragging never
        // stalls it.
        self.rewrap_generation = self.rewrap_generation.wrapping_add(1);
        let generation = self.rewrap_generation;
        self._rewrap_task = rewrap.map(|rewrap| {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(REWRAP_DEBOUNCE).await;
                let Ok(Some(rewrap)) = this.read_with(cx, |this, _| {
                    (this.rewrap_generation == generation)
                        .then(|| this.model.collect_rewrap(rewrap))
                        .flatten()
                }) else {
                    return;
                };
                let rebuilt = cx
                    .background_executor()
                    .spawn(async move { rewrap.build() })
                    .await;
                let _updated = this.update(cx, |this, cx| {
                    if this.rewrap_generation == generation {
                        this.model.apply_rewrap(rebuilt);
                        cx.notify();
                    }
                });
            })
        });
        if let Some(sink) = &self.pty_resize_sink {
            sink(rows, cols);
        }
        let Some(id) = self.model.shell_id else {
            return;
        };
        run_core(
            cx,
            move |core| core.resize_terminal(id, rows, cols),
            |_, _, _| {},
        )
        .detach();
    }
}
