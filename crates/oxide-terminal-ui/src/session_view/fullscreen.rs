//! The full-screen grid: an editor, a pager or an SSH session.

use std::rc::Rc;

use gpui_kit::component::menu::ContextMenuExt as _;
use gpui_kit::{
    AnyElement, Context, InteractiveElement as _, IntoElement, ParentElement as _, Styled as _,
    TestSupportExt as _, div, prelude::FluentBuilder as _,
};
use oxide_core::diag;

use super::TerminalSessionView;
use crate::grid_element::TerminalGridElement;
use oxide_ui::bridge::CoreGlobal;
use oxide_ui::widgets::menu::context_menu_item;

impl TerminalSessionView {
    pub(super) fn render_fullscreen(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let view_entity = cx.entity();
        let screen = self.model.fullscreen_parser_handle();
        let view_resize = view_entity.clone();
        let view_scroll = view_entity.clone();
        let view_mouse = view_entity.clone();
        let view_sel = view_entity.clone();
        let view_middle = view_entity.clone();
        let view_ctx_fs = view_entity.clone();
        let sel = self.fullscreen_selection;
        let anchor = self.drag_anchor.clone();
        let link_hint_anchor = self.link_hint_anchor.clone();
        let link_hover_state = self.link_hover_state.clone();
        let mouse_track = self.mouse_track.clone();
        let osc8_links = Rc::new(self.model.fullscreen_osc8_snapshot());
        div()
            .id(("terminal-alt-container", self.model.tab_id))
            .test_support()
            .flex_1()
            .min_h_0()
            .w_full()
            .context_menu(move |menu, _, _| {
                let v_copy = view_ctx_fs.clone();
                let v_paste = view_ctx_fs.clone();
                let v_bottom = view_ctx_fs.clone();
                let v_clear = view_ctx_fs.clone();
                menu.item(context_menu_item(
                    "ctx-term-fs-copy",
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
                    "ctx-term-fs-paste",
                    "Paste",
                    None,
                    false,
                    move |_, window, cx| {
                        v_paste.update(cx, |this, cx| {
                            let _ = this.paste_from_clipboard(window, cx, false);
                        });
                    },
                ))
                .separator()
                .item(context_menu_item(
                    "ctx-term-fs-bottom",
                    "Jump to bottom",
                    None,
                    false,
                    move |_, _, cx| {
                        v_bottom.update(cx, |this, cx| {
                            this.cancel_scroll_animations();
                            this.snap_fullscreen_to_bottom(cx);
                        });
                    },
                ))
                .item(context_menu_item(
                    "ctx-term-fs-clear",
                    "Clear scrollback",
                    None,
                    false,
                    move |_, _, cx| {
                        v_clear.update(cx, |this, cx| {
                            this.clear_fullscreen_scrollback(cx);
                        });
                    },
                ))
            })
            .child(
                self.cursor.layer(
                    TerminalGridElement::new(("terminal-alt-grid", self.model.tab_id), screen)
                        .fill_height(true)
                        .scroll_offset_px(self.fullscreen_scroll_offset_px)
                        .show_cursor(true)
                        .selection(sel)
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
                        .mouse_track(mouse_track)
                        .osc8_links(osc8_links)
                        .on_resize(move |rows, cols, cx| {
                            view_resize.update(cx, |this, cx| this.resize_pty(rows, cols, cx));
                        })
                        .on_scroll(move |scroll, cx| {
                            view_scroll.update(cx, |this, cx| {
                                this.scroll_fullscreen(scroll, cx);
                            });
                        })
                        .on_mouse(move |kind, row, col, mods, window, cx| {
                            view_mouse.update(cx, |this, cx| {
                                this.handle_mouse_event(kind, row, col, mods, window, cx);
                            });
                        })
                        .on_middle_click(move |window, cx| {
                            view_middle.update(cx, |this, cx| {
                                let _ = this.paste_from_clipboard(window, cx, false);
                            });
                        })
                        .on_selection(move |next_sel, cx| {
                            view_sel.update(cx, |this, cx| {
                                this.fullscreen_selection = next_sel;
                                cx.notify();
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
                                    CoreGlobal::read(cx).core.open_terminal_link(&url),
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
                        .when_some(
                            (self.model.ssh_session.is_none())
                                .then(|| self.on_open_file.clone())
                                .flatten(),
                            |grid, on_open_file| {
                                let view_open = view_entity.clone();
                                let opens = self.local_path_check();
                                grid.on_open_file(move |raw, window, cx| {
                                    let resolved = view_open.update(cx, |this, cx| {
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
                        ),
                ),
            )
            .into_any_element()
    }
}
