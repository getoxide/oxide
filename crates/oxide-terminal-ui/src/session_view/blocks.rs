//! The Command blocks, oldest first.

use std::cell::RefCell;
use std::f32::consts::GOLDEN_RATIO;
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::component::menu::ContextMenuExt as _;
use gpui_kit::component::{ActiveTheme as _, Icon, StyledExt as _, h_flex, v_flex};
use gpui_kit::{
    AnyElement, ClipboardItem, Context, InteractiveElement as _, IntoElement, ParentElement as _,
    ScrollEvent, StatefulInteractiveElement as _, Styled as _, TestSupportExt as _, div, img,
    prelude::FluentBuilder as _, px,
};
use oxide_core::diag;

use gpui_kit::SharedString;

use super::TerminalSessionView;
use crate::cursor_view::cursor_layer;
use crate::grid_element::{
    TerminalGridElement, TerminalScreenSource, terminal_cell_line_height, terminal_content_metrics,
};
use crate::model::{ended_agent_banner, visible_screen};
use oxide_ui::assets::LucideIcon;
use oxide_ui::bridge::CoreGlobal;
use oxide_ui::theme::{OxideTheme, mix_hsla};
use oxide_ui::widgets::menu::{OpenMenuRow, context_menu_item};

fn format_block_duration(ms: i64) -> String {
    if ms < 1000 {
        format!("{ms} ms")
    } else if ms < 60_000 {
        format!("{:.2} s", (ms as f64) / 1000.0)
    } else {
        let mins = ms / 60_000;
        let secs = ((ms % 60_000) as f64) / 1000.0;
        format!("{mins}m {secs:.1}s")
    }
}

impl TerminalSessionView {
    pub(super) fn render_blocks(
        &mut self,
        term_font_size: f32,
        mono_font: &SharedString,
        suggesting: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let view_entity = cx.entity();
        let view_ctx_bg = view_entity.clone();
        let palette = OxideTheme::read(cx).palette;
        let terminal_failed_bg = palette.terminal_failed_bg;
        let line_strong = palette.element_border;
        let failed_text = mix_hsla(palette.text_bright, palette.error, 0.85);
        let blocks_closed = self.model.closed;
        let blocks_closed_flag = self.model.closed;
        for block in &mut self.model.blocks {
            if !block.ended && block.screen_cache.is_none() {
                if block.metrics_dirty {
                    let is_running = block.started && !blocks_closed_flag;
                    let guard = oxide_core::LockExt::lock_recover(&*block.parser);
                    let screen = visible_screen(&guard);
                    let metrics = terminal_content_metrics(screen, is_running);
                    block.has_visible_output = metrics.has_visible;
                    block.start_row = metrics.first_row;
                    block.content_rows =
                        metrics.total_rows.saturating_sub(metrics.first_row).max(1);
                    block.metrics_dirty = false;
                }
            } else if block.screen_cache.is_none() {
                let is_running = block.started && !block.ended && !blocks_closed_flag;
                let screen = {
                    let guard = oxide_core::LockExt::lock_recover(&*block.parser);
                    visible_screen(&guard).clone()
                };
                let metrics = terminal_content_metrics(&screen, is_running);
                block.has_visible_output = metrics.has_visible;
                block.start_row = metrics.first_row;
                block.content_rows = metrics.total_rows.saturating_sub(metrics.first_row).max(1);
                block.screen_cache = Some(Rc::new(RefCell::new(screen)));
                block.metrics_dirty = false;
            }
        }
        // The PTY is as big as the block list's text area (inside the output's margins), so
        // what a program prints wraps where the block shows it.
        let view_measure = view_entity.clone();
        let measure = div()
            .absolute()
            .top_0()
            .bottom_0()
            .left(px(34.))
            .right(px(20.))
            .child(
                TerminalGridElement::new(
                    ("terminal-measure", self.model.tab_id),
                    self.model.pty_screen.clone(),
                )
                .fill_height(true)
                .measure_only(true)
                .on_resize(move |rows, cols, cx| {
                    view_measure.update(cx, |this, cx| {
                        // The room a suggestion takes is only lent to it: the shell keeps its rows
                        // while the user types, and is measured again once the suggestion is gone.
                        let rows = if suggesting {
                            this.model.pty_rows
                        } else {
                            rows
                        };
                        this.resize_pty(rows, cols, cx);
                    });
                }),
            );

        div()
            .relative()
            .flex_1()
            .min_h_0()
            .w_full()
            .child(measure)
            .child(
                v_flex()
                    .id(("terminal-block-scroll", self.model.tab_id))
                    .size_full()
                    // GPUI's own scrolling on this element, so `scroll_handle` moves it:
                    // gpui-component's scrollbar wrapper scrolls an inner area with a handle
                    // of its own. It also stops at its ends, without the macOS bounce.
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll_handle)
                    .on_scroll(cx.listener(move |this, event: &ScrollEvent, _, _| {
                        this.inline_scroll_ease.cancel();
                        let line_h = terminal_cell_line_height(term_font_size);
                        let delta_y = f32::from(event.delta.pixel_delta(px(line_h)).y);
                        if delta_y > 0.0 {
                            this.follow_output = false;
                        } else if delta_y < 0.0 {
                            let max_y = f32::from(this.scroll_handle.max_offset().y).max(0.0);
                            let projected_y = f32::from(this.scroll_handle.offset().y) + delta_y;
                            if projected_y <= -max_y + 4.0 {
                                this.follow_output = true;
                            }
                        }
                    }))
                    .pt(px(4.))
                    .context_menu(move |menu, _, _| {
                        let v_copy = view_ctx_bg.clone();
                        let v_paste = view_ctx_bg.clone();
                        let v_clear = view_ctx_bg.clone();
                        menu.item(context_menu_item(
                            "ctx-term-bg-copy",
                            "Copy",
                            None,
                            false,
                            move |_, _, cx| {
                                v_copy.update(cx, |this, cx| {
                                    let _ = this.copy_selection(cx);
                                });
                            },
                        ))
                        .item(context_menu_item(
                            "ctx-term-bg-paste",
                            "Paste",
                            None,
                            false,
                            move |_, window, cx| {
                                v_paste.update(cx, |this, cx| {
                                    let _ = this.paste_from_clipboard(window, cx, true);
                                });
                            },
                        ))
                        .separator()
                        .item(context_menu_item(
                            "ctx-term-bg-clear",
                            "Clear terminal",
                            None,
                            false,
                            move |_, _, cx| {
                                v_clear.update(cx, |this, cx| {
                                    this.model.clear_blocks();
                                    cx.notify();
                                });
                            },
                        ))
                    })
                    .occlude(true)
                    .child(div().flex_1())
                    .children(self.model.blocks.iter().enumerate().map(|(ix, block)| {
                        let is_running = block.started && !block.ended && !blocks_closed;
                        let finished = block.ended || (blocks_closed && block.started);
                        // Ended without a zero exit status, or the shell went away before it reported one.
                        // Leaving an agent CLI (Claude Code, Codex, …) or anything else with Ctrl+C is
                        // how one ends it, not a failure. If an agent command failed without ever
                        // entering the alternate screen (e.g. command not found), show the error.
                        const WINDOWS_CTRL_C_EXIT: i32 = -1073741510; // 0xC000013A
                        let ctrl_c_exit =
                            matches!(block.exit_code, Some(130) | Some(WINDOWS_CTRL_C_EXIT));
                        let agent_ran = block.agent.is_some()
                            && (block.exit_code == Some(0) || ctrl_c_exit || block.used_alt_screen);
                        let quiet_exit = ctrl_c_exit || agent_ran;
                        // A finished agent session that left no main-screen output shows
                        // one line; if it printed output (e.g. a resume command), keep it visible.
                        let ended_agent = ended_agent_banner(
                            block.agent,
                            finished,
                            agent_ran,
                            block.has_visible_output,
                        );
                        let failed = finished && block.exit_code != Some(0) && !quiet_exit;
                        let grid_screen: TerminalScreenSource =
                            if let Some(screen) = block.screen_cache.clone() {
                                screen.into()
                            } else {
                                Arc::clone(&block.parser).into()
                            };
                        let rail_color = if failed {
                            palette.error
                        } else if is_running {
                            palette.text_accent
                        } else if self.menu_block.is_open_for(&block.token) {
                            line_strong
                        } else {
                            cx.theme().transparent
                        };
                        let status_text = if !finished {
                            String::new()
                        } else {
                            let end = if block.completed_at_ms > 0 {
                                block.completed_at_ms
                            } else {
                                block.at_ms
                            };
                            let dur = format_block_duration((end - block.at_ms).max(0));
                            match block.exit_code {
                                Some(0) => dur,
                                Some(_) if quiet_exit => dur,
                                Some(code) => format!("exit {code} · {dur}"),
                                None => format!("shell exited · {dur}"),
                            }
                        };
                        let prompt_color = if failed {
                            failed_text
                        } else if is_running {
                            palette.text_accent
                        } else {
                            mix_hsla(palette.text_disabled, palette.text_accent, 0.55)
                        };
                        let status_color = if failed {
                            failed_text
                        } else {
                            palette.text_disabled
                        };
                        // Where the last session's blocks end and the new shell begins.
                        let show_restored_divider = block.restored
                            && !self
                                .model
                                .blocks
                                .get(ix + 1)
                                .is_some_and(|next| next.restored);
                        let after_divider =
                            ix > 0 && self.model.blocks[ix - 1].restored && !block.restored;
                        let top_border = ix > 0 && !after_divider;
                        let view_sel = view_entity.clone();
                        let view_ctx = view_entity.clone();
                        let block_cmd = block.command.clone();
                        let block_token = block.token.clone();
                        let has_output = block.has_visible_output;
                        let anchor = block.drag_anchor.clone();
                        let link_hint_anchor = block.link_hint_anchor.clone();
                        let link_hover_state = block.link_hover_state.clone();

                        v_flex()
                            .w_full()
                            .child(
                                v_flex()
                                    .id(("terminal-block", ix))
                                    .test_support()
                                    .group("terminal-block")
                                    .relative()
                                    .w_full()
                                    .when(top_border, |el| {
                                        el.border_t_1().border_color(palette.border)
                                    })
                                    .when(failed, |el| el.bg(terminal_failed_bg))
                                    .child(
                                        div()
                                            .absolute()
                                            .top_0()
                                            .bottom_0()
                                            .left_0()
                                            .w(px(2.))
                                            .bg(rail_color)
                                            .when(!failed && !is_running, |d| {
                                                d.group_hover("terminal-block", |s| {
                                                    s.bg(line_strong)
                                                })
                                            }),
                                    )
                                    .context_menu(move |menu, window, cx| {
                                        OpenMenuRow::mark(
                                            &view_ctx.downgrade(),
                                            block_token.clone(),
                                            |view| &mut view.menu_block,
                                            window,
                                            cx,
                                        );
                                        let v_copy = view_ctx.clone();
                                        let v_copy_out = view_ctx.clone();
                                        let v_clear = view_ctx.clone();
                                        let cmd_copy = block_cmd.clone();
                                        let token_copy = block_token.clone();
                                        let token_out = block_token.clone();
                                        menu.item(context_menu_item(
                                            ("ctx-blk-copy", ix),
                                            "Copy",
                                            None,
                                            false,
                                            move |_, _, cx| {
                                                v_copy.update(cx, |this, cx| {
                                                    if !this.copy_selection(cx) {
                                                        this.copy_block(&token_copy, cx);
                                                    }
                                                });
                                            },
                                        ))
                                        .item(context_menu_item(
                                            ("ctx-blk-copy-cmd", ix),
                                            "Copy command",
                                            None,
                                            cmd_copy.is_empty(),
                                            move |_, _, cx| {
                                                cx.write_to_clipboard(ClipboardItem::new_string(
                                                    cmd_copy.clone(),
                                                ));
                                            },
                                        ))
                                        .item(context_menu_item(
                                            ("ctx-blk-copy-output", ix),
                                            "Copy output",
                                            None,
                                            !has_output,
                                            move |_, _, cx| {
                                                v_copy_out.update(cx, |this, cx| {
                                                    this.copy_block_output(&token_out, cx);
                                                });
                                            },
                                        ))
                                        .separator()
                                        .item(
                                            context_menu_item(
                                                ("ctx-blk-clear", ix),
                                                "Clear terminal",
                                                None,
                                                false,
                                                move |_, _, cx| {
                                                    v_clear.update(cx, |this, cx| {
                                                        this.model.clear_blocks();
                                                        cx.notify();
                                                    });
                                                },
                                            ),
                                        )
                                    })
                                    .occlude(true)
                                    .child(
                                        // The $ hangs in the gutter, so the command keeps its output's text edge.
                                        // Text has no baseline to align on, so the parts share one line
                                        // height (GPUI's default for the command's size) that keeps them
                                        // on the command's first line.
                                        h_flex()
                                            .items_start()
                                            .line_height(
                                                px((term_font_size * GOLDEN_RATIO).round()),
                                            )
                                            .gap(px(8.))
                                            .pl(px(14.))
                                            .pr(px(20.))
                                            .py(px(8.))
                                            .font_family(mono_font.clone())
                                            .text_size(px(term_font_size))
                                            .child(
                                                div()
                                                    .debug_selector(|| "block-prompt".into())
                                                    .flex_none()
                                                    .w(px(8.))
                                                    .mr(px(4.))
                                                    .text_color(prompt_color)
                                                    .child("$"),
                                            )
                                            .child(
                                                div()
                                                    .debug_selector(|| "block-command".into())
                                                    .flex_1()
                                                    .min_w_0()
                                                    .font_semibold()
                                                    .text_color(palette.text_bright)
                                                    .child(block.command.clone()),
                                            )
                                            .when(!status_text.is_empty(), |row| {
                                                row.child(
                                                    div()
                                                        .debug_selector(|| "block-status".into())
                                                        .flex_none()
                                                        .text_size(px(11.))
                                                        .text_color(status_color)
                                                        .child(status_text),
                                                )
                                            }),
                                    )
                                    .when_some(ended_agent, |el, agent| {
                                        el.child(
                                            h_flex()
                                                .ml(px(34.))
                                                .mr(px(20.))
                                                .pb(px(8.))
                                                .gap(px(6.))
                                                .items_center()
                                                .text_size(px(12.))
                                                .text_color(palette.text_muted)
                                                .child(
                                                    img(agent.asset_path).size(px(12.)).flex_none(),
                                                )
                                                .child(format!("{} session ended", agent.name)),
                                        )
                                    })
                                    .when_some(
                                        block
                                            .ssh_ended_target
                                            .as_ref()
                                            .filter(|_| finished && !block.has_visible_output)
                                            .cloned(),
                                        |el, target| {
                                            el.child(
                                                h_flex()
                                                    .ml(px(34.))
                                                    .mr(px(20.))
                                                    .pb(px(8.))
                                                    .gap(px(6.))
                                                    .items_center()
                                                    .text_size(px(12.))
                                                    .text_color(palette.text_muted)
                                                    .child(
                                                        Icon::new(LucideIcon::Terminal)
                                                            .size(px(12.))
                                                            .text_color(palette.text_muted),
                                                    )
                                                    .child(format!("SSH session ended · {target}")),
                                            )
                                        },
                                    )
                                    .when(block.has_visible_output, |el| {
                                        let mouse_active = is_running
                                            && self.model.active_mouse_protocol().0
                                                != vt100::MouseProtocolMode::None;
                                        let mut grid = TerminalGridElement::new(
                                            ("block-grid", ix),
                                            grid_screen,
                                        )
                                        .start_row(block.start_row)
                                        .content_rows(block.content_rows)
                                        .soften_default_fg(!is_running)
                                        .show_cursor(is_running)
                                        .failed(failed)
                                        .selection(block.selection)
                                        .drag_anchor(anchor)
                                        .drag_mouse_pos(self.drag_mouse_pos.clone())
                                        .drag_down_pos(self.drag_down_pos.clone())
                                        .drag_geometry(self.drag_geometry.clone())
                                        .on_drag_autoscroll({
                                            let view_auto = view_entity.clone();
                                            move |window, cx| {
                                                view_auto.update(cx, |this, cx| {
                                                    this.maybe_schedule_drag_autoscroll(window, cx);
                                                });
                                            }
                                        })
                                        .link_hint_anchor(link_hint_anchor)
                                        .link_hover_state(link_hover_state)
                                        .line_cache(Rc::clone(&block.line_cache))
                                        .on_selection(move |next_sel, cx| {
                                            view_sel.update(cx, |this, cx| {
                                                this.set_block_selection(ix, next_sel, cx);
                                            });
                                        })
                                        .on_open_url({
                                            let view_open = view_entity.clone();
                                            move |url, _, cx| {
                                                view_open.update(cx, |this, cx| {
                                                    if this.link_hint.take().is_some() {
                                                        cx.notify();
                                                    }
                                                });
                                                diag::best_effort(
                                                    "open terminal link",
                                                    CoreGlobal::read(cx)
                                                        .core
                                                        .open_terminal_link(&url),
                                                );
                                            }
                                        })
                                        .on_hint_link({
                                            let view_hint = view_entity.clone();
                                            move |target, pos, _, cx| {
                                                view_hint.update(cx, |this, cx| {
                                                    this.handle_link_hint(target, pos, cx);
                                                });
                                            }
                                        })
                                        .on_link_hover({
                                            let view_hover = view_entity.clone();
                                            move |_, _, cx| {
                                                view_hover.update(cx, |_, cx| {
                                                    cx.notify();
                                                });
                                            }
                                        })
                                        .osc8_links(Rc::new({
                                            let guard =
                                                oxide_core::LockExt::lock_recover(&*block.parser);
                                            guard.callbacks().osc8.snapshot(visible_screen(&guard))
                                        }))
                                        .when_some(
                                            self.on_open_file.clone(),
                                            |grid, on_open_file| {
                                                let view_open = view_entity.clone();
                                                let opens = self.local_path_check();
                                                grid.on_open_file(move |raw, window, cx| {
                                                    let resolved =
                                                        view_open.update(cx, |this, cx| {
                                                            if this.link_hint.take().is_some() {
                                                                cx.notify();
                                                            }
                                                            this.resolve_local_path_candidate(&raw)
                                                        });
                                                    if let Some(path) = resolved {
                                                        on_open_file(path, window, cx);
                                                    }
                                                })
                                                .local_path_check(opens)
                                            },
                                        );
                                        if is_running {
                                            let view_mouse = view_entity.clone();
                                            grid = grid
                                                .mouse_track(self.mouse_track.clone())
                                                .on_mouse(
                                                    move |kind, row, col, mods, window, cx| {
                                                        view_mouse.update(cx, |this, cx| {
                                                            this.handle_mouse_event(
                                                                kind, row, col, mods, window, cx,
                                                            );
                                                        });
                                                    },
                                                );
                                        }
                                        if mouse_active {
                                            let view_scroll = view_entity.clone();
                                            grid = grid.on_scroll(move |scroll, cx| {
                                                view_scroll.update(cx, |this, cx| {
                                                    this.scroll_fullscreen(scroll, cx);
                                                });
                                            });
                                        }
                                        let output = div().pl(px(34.)).pr(px(20.)).pb(px(8.));
                                        // Only a running command has a cursor to draw.
                                        el.child(if is_running {
                                            output.child(cursor_layer(&self.cursor_view, grid, cx))
                                        } else {
                                            output.child(grid)
                                        })
                                    }),
                            )
                            .when(show_restored_divider, |col| {
                                col.child(
                                    h_flex()
                                        .px(px(20.))
                                        .py(px(10.))
                                        .gap(px(10.))
                                        .items_center()
                                        .text_size(px(11.))
                                        .text_color(palette.text_disabled)
                                        .child(div().flex_1().h(px(1.)).bg(palette.border))
                                        .child("Restored session")
                                        .child(div().flex_1().h(px(1.)).bg(palette.border)),
                                )
                            })
                    })),
            )
            .child(gpui_kit::component::scroll::Scrollbar::vertical(
                &self.scroll_handle,
            ))
            .into_any_element()
    }
}
