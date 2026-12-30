//! The branch chip: the folder and branch above the command line, and switching branch.

use gpui_kit::component::button::Button;
use gpui_kit::component::input::{
    Enter as InputEnter, Escape as InputEscape, Input, MoveDown, MoveUp,
};
use gpui_kit::component::popover::Popover;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, IconName, Sizable as _, StyledExt as _, h_flex,
    scroll::ScrollableElement as _, v_flex,
};
use gpui_kit::{
    App, Context, Focusable as _, Hsla, InteractiveElement as _, IntoElement, KeyDownEvent,
    ParentElement as _, StatefulInteractiveElement as _, Styled as _, TestSupportExt as _, Window,
    div, prelude::FluentBuilder as _, px,
};
use oxide_core::BranchChoice;

use super::TerminalSessionView;
use crate::branch_chip::{
    BranchBadgeKind, BranchTone, branch_chip_view, checks_remote, choice_state,
};
use oxide_ui::assets::LucideIcon;
use oxide_ui::bridge::run_core;
use oxide_ui::theme::{OxidePalette, OxideTheme, mix_hsla};

/// Above this many branches the branch menu gets a filter field.
pub(super) const BRANCH_FILTER_FROM: usize = 8;

/// The colour of a branch state, the same in the chip and the branch list; `None` for a branch
/// with nothing to report, which keeps the plain text colour.
fn branch_tone_color(tone: BranchTone, palette: &OxidePalette) -> Option<Hsla> {
    match tone {
        BranchTone::Operation => Some(palette.error),
        BranchTone::Dirty => Some(palette.warning),
        BranchTone::Behind => Some(palette.hint),
        BranchTone::Ahead => Some(palette.success),
        BranchTone::Gone | BranchTone::Remote | BranchTone::Local | BranchTone::Elsewhere => {
            Some(palette.text_muted)
        }
        BranchTone::Clean => None,
    }
}

impl TerminalSessionView {
    pub(super) fn check_remote_branch(&mut self, cx: &mut Context<Self>) {
        if !checks_remote(self.model.branch.as_ref()) {
            return;
        }
        let Some(id) = self.model.shell_id else {
            return;
        };
        run_core(
            cx,
            move |core| core.check_terminal_branch_remote(id),
            |_, _, _| {},
        )
        .detach();
    }

    pub(super) fn load_branches(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.model.shell_id else {
            return;
        };
        self.model.branch_loading = true;
        self.model.branch_error = None;
        cx.notify();
        run_core(
            cx,
            move |core| core.terminal_branches(id),
            |this, result, cx| {
                this.model.branch_loading = false;
                match result {
                    Ok(choices) => this.model.branch_choices = choices,
                    Err(err) => this.model.branch_error = Some(err.to_string()),
                }
                cx.notify();
            },
        )
        .detach();
    }

    pub(super) fn switch_branch(&mut self, name: String, cx: &mut Context<Self>) {
        let Some(id) = self.model.shell_id else {
            return;
        };
        self.model.branch_loading = true;
        self.model.branch_error = None;
        cx.notify();
        run_core(
            cx,
            move |core| core.switch_terminal_branch(id, &name),
            |this, result, cx| {
                this.model.branch_loading = false;
                if let Err(err) = result {
                    this.model.branch_error = Some(err.to_string());
                } else {
                    this.branch_popover_open = false;
                    this.restore_focus_on_branch_close = true;
                }
                cx.notify();
            },
        )
        .detach();
    }

    pub(super) fn filtered_branch_choices(&self, cx: &App) -> Vec<BranchChoice> {
        self.model
            .filtered_branch_choices(&self.branch_filter.read(cx).value())
    }

    /// Opens the Branch chip popover and moves keyboard focus into it when in a Git repository.
    pub fn open_branch_popover(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.model.branch.is_none()
            || self.model.running
            || self.model.closed
            || self.model.shell_id.is_none()
        {
            return;
        }
        self.branch_popover_open = true;
        self.branch_highlight_ix = 0;
        self.restore_focus_on_branch_close = false;
        self.branch_focus_filter_on_load = true;
        self.branch_filter.update(cx, |input, cx| {
            input.set_value("", window, cx);
        });
        self.load_branches(cx);
        self.focus_branch_popover(window, cx);
        cx.notify();
    }

    pub(super) fn close_branch_popover(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.branch_popover_open {
            self.branch_popover_open = false;
            self.restore_focus_on_branch_close = false;
            self.branch_focus_filter_on_load = false;
            self.focus_for_input(window, cx);
            cx.notify();
        }
    }

    pub(super) fn focus_branch_popover(&self, window: &mut Window, cx: &mut App) {
        if !self.model.branch_loading && self.model.branch_choices.len() > BRANCH_FILTER_FROM {
            self.branch_filter
                .read(cx)
                .focus_handle(cx)
                .focus(window, cx);
        } else {
            self.branch_popover_focus.focus(window, cx);
        }
    }

    pub(super) fn step_branch_highlight(&mut self, delta: isize, cx: &mut Context<Self>) {
        let len = self.filtered_branch_choices(cx).len();
        let Some(next) = oxide_ui::widgets::step_list_index(self.branch_highlight_ix, len, delta)
        else {
            return;
        };
        if next != self.branch_highlight_ix {
            self.branch_highlight_ix = next;
            self.branch_scroll_handle.scroll_to_item(next);
            cx.notify();
        }
    }

    pub(super) fn jump_branch_highlight(&mut self, to_end: bool, cx: &mut Context<Self>) {
        let len = self.filtered_branch_choices(cx).len();
        if len == 0 {
            return;
        }
        let next = if to_end { len - 1 } else { 0 };
        self.branch_highlight_ix = next;
        self.branch_scroll_handle.scroll_to_item(next);
        cx.notify();
    }

    pub(super) fn confirm_highlighted_branch(&mut self, cx: &mut Context<Self>) {
        let shown = self.filtered_branch_choices(cx);
        if shown.is_empty() || self.model.branch_loading || self.model.running {
            return;
        }
        let ix = self.branch_highlight_ix.min(shown.len() - 1);
        let Some(choice) = shown.get(ix) else {
            return;
        };
        let st = choice_state(choice, self.model.branch.as_ref());
        if st.blocked.is_some() {
            return;
        }
        self.switch_branch(choice.name.clone(), cx);
    }

    pub(super) fn render_prompt_context(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let chip = branch_chip_view(self.model.branch.as_ref());
        let conda_env = oxide_ui::preferences::conda_env_shown(cx)
            .then(|| self.model.conda_env.clone())
            .flatten();
        let palette = OxideTheme::read(cx).palette;
        let mono = cx.theme().mono_font_family.clone();
        let view_entity = cx.entity();
        let choices = if self.branch_popover_open {
            self.model.branch_choices.clone()
        } else {
            Vec::new()
        };
        let branch_loading = self.model.branch_loading;
        let branch_error = self.model.branch_error.clone();
        let current_branch = self.model.branch.clone();
        let is_running = self.model.running;
        let trigger_disabled =
            self.model.running || self.model.closed || self.model.shell_id.is_none();
        let filter_state = self.branch_filter.clone();
        let popover_open = self.branch_popover_open;
        let popover_focus = self.branch_popover_focus.clone();
        let branch_highlight_ix = self.branch_highlight_ix;
        let branch_scroll_handle = self.branch_scroll_handle.clone();

        h_flex()
            .w_full()
            .min_w_0()
            .gap(px(6.))
            .items_center()
            .child(
                h_flex()
                    .min_w_0()
                    .h(px(20.))
                    .px(px(7.))
                    .gap(px(5.))
                    .items_center()
                    .rounded(px(6.))
                    .border_1()
                    .border_color(palette.border)
                    .bg(palette.surface)
                    .child(
                        Icon::new(IconName::Folder)
                            .with_size(px(12.))
                            .text_color(palette.text_muted),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .font_family(mono.clone())
                            .text_size(px(11.))
                            .text_color(palette.text_muted)
                            .child(self.model.cwd.clone()),
                    ),
            )
            .when_some(self.model.ssh.as_ref(), |row, ssh| {
                let connection_key = ssh.connection_key.clone();
                let endpoint = ssh.endpoint.clone();
                row.child(
                    div()
                        .id(("terminal-ssh-host-chip", self.model.tab_id))
                        .test_support()
                        .flex_none()
                        .flex()
                        .items_center()
                        .h(px(20.))
                        .px(px(7.))
                        .rounded(px(6.))
                        .border_1()
                        .border_color(palette.border)
                        .bg(palette.surface)
                        .font_family(mono.clone())
                        .text_size(px(11.))
                        .text_color(palette.text_muted)
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _, window, cx| {
                            if let Some(cb) = &this.on_ssh_host_click {
                                cb(connection_key.clone(), window, cx);
                            }
                        }))
                        .child(endpoint),
                )
            })
            .when_some(chip, |row, chip| {
                let tone = branch_tone_color(chip.state.tone, &palette);
                let border = tone.map_or(palette.border, |t| mix_hsla(palette.border, t, 0.6));
                let is_gone = chip.state.tone == BranchTone::Gone;
                let view_for_switch = view_entity.clone();
                let view_for_toggle = view_entity.clone();
                let view_for_keys = view_entity.clone();
                let popover_focus_content = popover_focus.clone();
                let mono_menu = mono.clone();
                row.child(
                    Popover::new("terminal-branch-popover")
                        .track_focus(&popover_focus)
                        .open(popover_open)
                        .on_open_change(move |open, window, cx| {
                            view_for_toggle.update(cx, |this, cx| {
                                this.branch_popover_open = *open;
                                if *open {
                                    this.branch_highlight_ix = 0;
                                    this.restore_focus_on_branch_close = false;
                                    this.branch_focus_filter_on_load = true;
                                    this.load_branches(cx);
                                    this.focus_branch_popover(window, cx);
                                } else {
                                    this.branch_focus_filter_on_load = false;
                                    this.focus_for_input(window, cx);
                                }
                                cx.notify();
                            });
                        })
                        .w(px(440.))
                        .p(px(8.))
                        .trigger(
                            Button::new("terminal-branch-chip")
                                .outline()
                                .xsmall()
                                .disabled(trigger_disabled)
                                .h(px(20.))
                                .px(px(7.))
                                .border_color(border)
                                .tooltip(format!("{}\nClick to switch branch", chip.summary))
                                .child(
                                    h_flex()
                                        .min_w_0()
                                        .gap(px(5.))
                                        .items_center()
                                        .text_size(px(11.))
                                        .text_color(palette.text_muted)
                                        .child(
                                            Icon::new(if chip.detached {
                                                LucideIcon::GitCommitHorizontal
                                            } else {
                                                LucideIcon::GitBranch
                                            })
                                            .with_size(px(12.))
                                            .text_color(tone.unwrap_or(palette.text_muted)),
                                        )
                                        .child(
                                            div()
                                                .min_w_0()
                                                .max_w(px(180.))
                                                .truncate()
                                                .font_family(mono.clone())
                                                .text_color(tone.unwrap_or(palette.text))
                                                .when(is_gone, |d| d.line_through())
                                                .child(chip.label.clone()),
                                        )
                                        .children(chip.badges.into_iter().map(|badge| {
                                            let color = match badge.kind {
                                                BranchBadgeKind::Operation
                                                | BranchBadgeKind::Gone => palette.warning,
                                                BranchBadgeKind::Added => palette.success,
                                                BranchBadgeKind::Removed => palette.error,
                                                BranchBadgeKind::Ahead
                                                | BranchBadgeKind::Behind
                                                | BranchBadgeKind::BehindDefault => {
                                                    palette.text_muted
                                                }
                                            };
                                            div().flex_none().text_color(color).child(badge.text)
                                        })),
                                ),
                        )
                        .content(move |_, _window, cx| {
                            let query = filter_state.read(cx).value().trim().to_ascii_lowercase();
                            let shown: Vec<&BranchChoice> = choices
                                .iter()
                                .filter(|c| {
                                    query.is_empty() || c.name.to_ascii_lowercase().contains(&query)
                                })
                                .collect();
                            let nothing_shown = shown.is_empty();
                            let active_highlight_ix = if nothing_shown {
                                0
                            } else {
                                branch_highlight_ix.min(shown.len() - 1)
                            };
                            let rows = shown.into_iter().enumerate().map(|(ix, choice)| {
                                let st = choice_state(choice, current_branch.as_ref());
                                let blocked = is_running || st.blocked.is_some();
                                let selected = current_branch.as_ref().is_some_and(|b| {
                                    b.name.as_deref() == Some(choice.name.as_str())
                                });
                                let highlighted = !branch_loading && ix == active_highlight_ix;
                                let tone = branch_tone_color(st.tone, &palette);
                                let name_color = match tone {
                                    Some(t) => t,
                                    None if selected => palette.text_bright,
                                    None => palette.text,
                                };
                                let branch_name = choice.name.clone();
                                let view_sw = view_for_switch.clone();
                                h_flex()
                                    .id(("branch-choice", ix))
                                    .test_support()
                                    .w_full()
                                    .min_w_0()
                                    .min_h(px(28.))
                                    .px(px(6.))
                                    .gap(px(8.))
                                    .items_center()
                                    .rounded(px(6.))
                                    .border_1()
                                    .border_color(if highlighted {
                                        palette.focus_ring
                                    } else {
                                        gpui_kit::transparent_black()
                                    })
                                    .when(selected, |el| el.bg(palette.element))
                                    .when(highlighted, |el| el.bg(palette.element_hover))
                                    .when(!blocked, |el| {
                                        el.cursor_pointer()
                                            .hover(|s| s.bg(palette.element_hover))
                                            .active(|s| s.bg(palette.element_active))
                                            .on_click(move |_, _, cx| {
                                                view_sw.update(cx, |this, cx| {
                                                    this.switch_branch(branch_name.clone(), cx);
                                                });
                                            })
                                    })
                                    .when(blocked, |el| el.opacity(0.55))
                                    .child(div().flex_none().w(px(14.)).when(selected, |d| {
                                        d.child(
                                            Icon::new(IconName::Check)
                                                .with_size(px(14.))
                                                .text_color(palette.text_accent),
                                        )
                                    }))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .truncate()
                                            .font_family(mono_menu.clone())
                                            .text_size(px(12.))
                                            .text_color(name_color)
                                            .when(selected, |d| d.font_semibold())
                                            .when(st.tone == BranchTone::Gone, |d| d.line_through())
                                            .child(choice.name.clone()),
                                    )
                                    .child(
                                        div()
                                            .flex_none()
                                            .pl(px(8.))
                                            .text_size(px(11.))
                                            .text_color(tone.unwrap_or(palette.text_disabled))
                                            .opacity(0.85)
                                            .child(st.text),
                                    )
                            });
                            let v_up = view_for_keys.clone();
                            let v_down = view_for_keys.clone();
                            let v_enter = view_for_keys.clone();
                            let v_esc = view_for_keys.clone();
                            let v_key = view_for_keys.clone();
                            let filter_for_keys = filter_state.clone();
                            v_flex()
                                .w_full()
                                .min_w_0()
                                .gap(px(8.))
                                .track_focus(&popover_focus_content)
                                .capture_action(move |_: &MoveUp, _, cx| {
                                    v_up.update(cx, |this, cx| this.step_branch_highlight(-1, cx));
                                    cx.stop_propagation();
                                })
                                .capture_action(move |_: &MoveDown, _, cx| {
                                    v_down.update(cx, |this, cx| this.step_branch_highlight(1, cx));
                                    cx.stop_propagation();
                                })
                                .capture_action(move |_: &InputEnter, _, cx| {
                                    v_enter.update(cx, |this, cx| {
                                        this.confirm_highlighted_branch(cx);
                                    });
                                    cx.stop_propagation();
                                })
                                .capture_action(move |_: &InputEscape, window, cx| {
                                    v_esc.update(cx, |this, cx| {
                                        this.close_branch_popover(window, cx);
                                    });
                                    cx.stop_propagation();
                                })
                                .on_key_down(move |ev: &KeyDownEvent, window, cx| {
                                    let m = &ev.keystroke.modifiers;
                                    if m.control || m.alt || m.platform {
                                        return;
                                    }
                                    match ev.keystroke.key.as_str() {
                                        "up" => {
                                            v_key.update(cx, |this, cx| {
                                                this.step_branch_highlight(-1, cx);
                                            });
                                            cx.stop_propagation();
                                        }
                                        "down" => {
                                            v_key.update(cx, |this, cx| {
                                                this.step_branch_highlight(1, cx);
                                            });
                                            cx.stop_propagation();
                                        }
                                        "home" => {
                                            let filter_has_text = filter_for_keys
                                                .read(cx)
                                                .focus_handle(cx)
                                                .is_focused(window)
                                                && !filter_for_keys.read(cx).value().is_empty();
                                            if !filter_has_text {
                                                v_key.update(cx, |this, cx| {
                                                    this.jump_branch_highlight(false, cx);
                                                });
                                                cx.stop_propagation();
                                            }
                                        }
                                        "end" => {
                                            let filter_has_text = filter_for_keys
                                                .read(cx)
                                                .focus_handle(cx)
                                                .is_focused(window)
                                                && !filter_for_keys.read(cx).value().is_empty();
                                            if !filter_has_text {
                                                v_key.update(cx, |this, cx| {
                                                    this.jump_branch_highlight(true, cx);
                                                });
                                                cx.stop_propagation();
                                            }
                                        }
                                        "enter" => {
                                            v_key.update(cx, |this, cx| {
                                                this.confirm_highlighted_branch(cx);
                                            });
                                            cx.stop_propagation();
                                        }
                                        "escape" => {
                                            v_key.update(cx, |this, cx| {
                                                this.close_branch_popover(window, cx);
                                            });
                                            cx.stop_propagation();
                                        }
                                        _ => {}
                                    }
                                })
                                .when_some(branch_error.as_ref(), |col, err| {
                                    col.child(
                                        h_flex()
                                            .items_start()
                                            .gap(px(8.))
                                            .px(px(10.))
                                            .py(px(8.))
                                            .rounded(px(6.))
                                            .border_1()
                                            .border_color(mix_hsla(
                                                palette.border,
                                                palette.error,
                                                0.45,
                                            ))
                                            .bg(palette.error.opacity(0.10))
                                            .text_size(px(12.))
                                            .text_color(mix_hsla(
                                                palette.text_bright,
                                                palette.error,
                                                0.7,
                                            ))
                                            .child(
                                                Icon::new(IconName::TriangleAlert)
                                                    .with_size(px(14.))
                                                    .text_color(palette.error),
                                            )
                                            .child(div().flex_1().min_w_0().child(err.clone())),
                                    )
                                })
                                .when(branch_loading, |col| {
                                    col.when(branch_error.is_none(), |col| {
                                        col.child(
                                            div()
                                                .px(px(6.))
                                                .py(px(4.))
                                                .text_size(px(12.))
                                                .text_color(palette.text_muted)
                                                .child("Loading branches…"),
                                        )
                                    })
                                })
                                .when(!branch_loading, |col| {
                                    col.when(choices.len() > BRANCH_FILTER_FROM, |col| {
                                        col.child(Input::new(&filter_state).small())
                                    })
                                    .child(
                                        v_flex()
                                            .id("terminal-branch-choices")
                                            .max_h(px(260.))
                                            .track_scroll(&branch_scroll_handle)
                                            .overflow_y_scrollbar()
                                            .gap(px(1.))
                                            .children(rows),
                                    )
                                    .when(
                                        nothing_shown,
                                        |col| {
                                            col.child(
                                                div()
                                                    .px(px(6.))
                                                    .py(px(4.))
                                                    .text_size(px(12.))
                                                    .text_color(palette.text_muted)
                                                    .child("No branch matches."),
                                            )
                                        },
                                    )
                                })
                        }),
                )
            })
            .when_some(conda_env, |row, env| {
                row.child(
                    h_flex()
                        .id(("terminal-conda-chip", self.model.tab_id))
                        .test_support()
                        .flex_none()
                        .h(px(20.))
                        .px(px(7.))
                        .gap(px(5.))
                        .items_center()
                        .rounded(px(6.))
                        .border_1()
                        .border_color(palette.border)
                        .bg(palette.surface)
                        .child(
                            div()
                                .min_w_0()
                                .max_w(px(140.))
                                .truncate()
                                .font_family(mono.clone())
                                .text_size(px(11.))
                                .text_color(palette.text_muted)
                                .child(env),
                        ),
                )
            })
    }
}
