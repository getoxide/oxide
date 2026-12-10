//! Command history search modal (`Ctrl+R`) for [`super::session_view::TerminalSessionView`].

use std::collections::HashSet;
use std::rc::Rc;
use std::time::{SystemTime, UNIX_EPOCH};

use gpui_kit::component::input::{
    Enter as InputEnter, Escape as InputEscape, Input, InputEvent, InputState, MoveDown, MoveUp,
};
use gpui_kit::component::kbd::Kbd;
use gpui_kit::component::scroll::Scrollbar;
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, Sizable as _, h_flex, v_flex};
use gpui_kit::{
    App, AppContext as _, Context, Entity, InteractiveElement as _, IntoElement, KeyDownEvent,
    ParentElement as _, Render, ScrollStrategy, StatefulInteractiveElement as _, Styled as _,
    Subscription, UniformListScrollHandle, Window, div, prelude::FluentBuilder as _, px,
    uniform_list,
};

use super::block_parser::{CommandHistory, history_matches};
use super::command_outcome::CommandOutcome;
use gpui_kit::TestSupportExt as _;
use crate::theme::OxideTheme;

const ROW_HEIGHT: f32 = 32.0;
const MAX_LIST_HEIGHT: f32 = 260.0;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryEntry {
    pub id: usize,
    pub command: String,
    pub at: i64,
    pub exit_code: Option<i32>,
}

/// Deduplicates `history` from most-recent to oldest, keeping the latest occurrence of each command.
pub fn deduplicate_history(history: &[CommandHistory]) -> Vec<HistoryEntry> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for item in history.iter().rev() {
        let trimmed = item.command.trim();
        if trimmed.is_empty() {
            continue;
        }
        if seen.insert(item.command.as_str()) {
            out.push(HistoryEntry {
                id: out.len(),
                command: item.command.clone(),
                at: item.at,
                exit_code: item.exit_code,
            });
        }
    }
    out
}

/// Filters and ranks `entries` by prefix match -> substring match -> fuzzy subsequence match,
/// preserving recency order within each tier.
pub fn filter_and_rank_history<'a>(
    entries: &'a [HistoryEntry],
    query: &str,
) -> Vec<&'a HistoryEntry> {
    let q = query.trim();
    if q.is_empty() {
        return entries.iter().collect();
    }
    let q_lower = q.to_ascii_lowercase();
    let mut prefix = Vec::new();
    let mut substring = Vec::new();
    let mut fuzzy = Vec::new();
    for entry in entries {
        let cmd_lower = entry.command.to_ascii_lowercase();
        if cmd_lower.starts_with(&q_lower) {
            prefix.push(entry);
        } else if cmd_lower.contains(&q_lower) {
            substring.push(entry);
        } else if history_matches(&entry.command, q, false) {
            fuzzy.push(entry);
        }
    }
    prefix.extend(substring);
    prefix.extend(fuzzy);
    prefix
}

pub fn format_relative_time(at_ms: i64, now_ms: i64) -> String {
    if at_ms <= 0 || now_ms <= at_ms {
        return "now".to_string();
    }
    let secs = (now_ms - at_ms) / 1000;
    if secs < 60 {
        "now".to_string()
    } else if secs < 3600 {
        format!("{}m", secs / 60)
    } else if secs < 86_400 {
        format!("{}h", secs / 3600)
    } else {
        format!("{}d", secs / 86_400)
    }
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|d| i64::try_from(d.as_millis()).ok())
        .unwrap_or_default()
}

pub type HistoryPickCallback = Rc<dyn Fn(String, bool, &mut Window, &mut App)>;
pub type HistoryDismissCallback = Rc<dyn Fn(&mut Window, &mut App)>;

pub struct TerminalHistoryModal {
    tab_id: u32,
    entries: Vec<HistoryEntry>,
    filtered: Vec<usize>,
    selected: usize,
    query_input: Entity<InputState>,
    scroll_handle: UniformListScrollHandle,
    on_pick: HistoryPickCallback,
    on_dismiss: HistoryDismissCallback,
    _sub: Subscription,
}

impl TerminalHistoryModal {
    pub fn new(
        tab_id: u32,
        history: &[CommandHistory],
        on_pick: HistoryPickCallback,
        on_dismiss: HistoryDismissCallback,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let entries = deduplicate_history(history);
        let filtered: Vec<usize> = (0..entries.len()).collect();
        let query_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Search command history…"));
        let sub = cx.subscribe(&query_input, |this, state, ev: &InputEvent, cx| {
            if matches!(ev, InputEvent::Change) {
                let query = state.read(cx).value().to_string();
                this.recompute(&query, cx);
            }
        });
        query_input.update(cx, |input, cx| input.focus(window, cx));
        Self {
            tab_id,
            entries,
            filtered,
            selected: 0,
            query_input,
            scroll_handle: UniformListScrollHandle::new(),
            on_pick,
            on_dismiss,
            _sub: sub,
        }
    }

    fn recompute(&mut self, query: &str, cx: &mut Context<Self>) {
        let ranked = filter_and_rank_history(&self.entries, query);
        self.filtered = ranked.into_iter().map(|entry| entry.id).collect();
        self.selected = 0;
        if !self.filtered.is_empty() {
            self.scroll_handle.scroll_to_item(0, ScrollStrategy::Top);
        }
        cx.notify();
    }

    fn move_selection(&mut self, delta: isize, wrap: bool, cx: &mut Context<Self>) {
        let len = self.filtered.len();
        if len == 0 {
            return;
        }
        let next = if wrap {
            (self.selected as isize + delta).rem_euclid(len as isize) as usize
        } else {
            (self.selected as isize + delta).clamp(0, (len - 1) as isize) as usize
        };
        if next != self.selected {
            self.selected = next;
            self.scroll_handle
                .scroll_to_item(self.selected, ScrollStrategy::Nearest);
            cx.notify();
        }
    }

    fn confirm(&mut self, run_immediately: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(&entry_id) = self.filtered.get(self.selected) else {
            return;
        };
        let Some(entry) = self.entries.get(entry_id) else {
            return;
        };
        let cmd = entry.command.clone();
        let on_pick = Rc::clone(&self.on_pick);
        on_pick(cmd, run_immediately, window, cx);
    }

    fn dismiss(&self, window: &mut Window, cx: &mut Context<Self>) {
        (self.on_dismiss)(window, cx);
    }

    fn on_key_down(&mut self, ev: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let m = &ev.keystroke.modifiers;
        let key = ev.keystroke.key.as_str();
        let repeat_history_shortcut = if cfg!(target_os = "macos") {
            m.platform && !m.control && !m.alt
        } else {
            m.control && !m.platform && !m.alt
        };
        if (repeat_history_shortcut && key.eq_ignore_ascii_case("r"))
            || (m.control && !m.alt && !m.platform && key.eq_ignore_ascii_case("n"))
        {
            self.move_selection(1, true, cx);
            cx.stop_propagation();
            return;
        }
        if m.control && !m.alt && !m.platform && key.eq_ignore_ascii_case("p") {
            self.move_selection(-1, true, cx);
            cx.stop_propagation();
            return;
        }
        match key {
            "pageup" => {
                self.move_selection(-8, false, cx);
                cx.stop_propagation();
            }
            "pagedown" => {
                self.move_selection(8, false, cx);
                cx.stop_propagation();
            }
            _ => {}
        }
    }
}

impl Render for TerminalHistoryModal {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let mono = theme.mono_font_family.clone();
        let total = self.entries.len();
        let shown = self.filtered.len();
        let query = self.query_input.read(cx).value();
        let count_label = if query.trim().is_empty() {
            format!("{total}")
        } else {
            format!("{shown} / {total}")
        };
        let list_height = ((shown as f32) * ROW_HEIGHT + 8.0).clamp(80.0, MAX_LIST_HEIGHT);
        let now = now_ms();

        v_flex()
            .id(("terminal-history-modal", self.tab_id))
            .w_full()
            .overflow_hidden()
            .rounded(theme.radius_lg)
            .capture_action(
                cx.listener(|this, _: &crate::shortcuts::NewTerminalPicker, _, cx| {
                    if !cfg!(target_os = "macos")
                        && cx
                            .try_global::<crate::shortcuts::ShortcutsGlobal>()
                            .and_then(|s| {
                                crate::shortcuts::ParsedShortcut::parse(
                                    s.binding(
                                        crate::shortcuts::ShortcutActionId::NewTerminalPicker,
                                    ),
                                )
                            })
                            .is_some_and(|p| p.mod_key && !p.shift && !p.alt && p.key == "n")
                    {
                        this.move_selection(1, true, cx);
                        cx.stop_propagation();
                    }
                }),
            )
            .capture_action(cx.listener(|this, _: &MoveUp, _, cx| {
                this.move_selection(-1, false, cx);
                cx.stop_propagation();
            }))
            .capture_action(cx.listener(|this, _: &MoveDown, _, cx| {
                this.move_selection(1, false, cx);
                cx.stop_propagation();
            }))
            .capture_action(cx.listener(|this, ev: &InputEnter, window, cx| {
                this.confirm(ev.shift || ev.secondary, window, cx);
                cx.stop_propagation();
            }))
            .capture_action(cx.listener(|this, _: &InputEscape, window, cx| {
                this.dismiss(window, cx);
                cx.stop_propagation();
            }))
            .on_key_down(cx.listener(Self::on_key_down))
            .child(
                h_flex()
                    .w_full()
                    .px_3()
                    .py_2()
                    .gap_2()
                    .items_center()
                    .border_b_1()
                    .border_color(theme.border)
                    .child(
                        Icon::new(IconName::Search)
                            .small()
                            .text_color(theme.muted_foreground),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(Input::new(&self.query_input).appearance(false).small()),
                    )
                    .child(
                        div()
                            .flex_none()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(count_label),
                    ),
            )
            .child(if shown == 0 {
                div()
                    .w_full()
                    .h(px(120.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .px_4()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child(if total == 0 {
                        "No commands in this terminal yet."
                    } else {
                        "No matching commands."
                    })
                    .into_any_element()
            } else {
                div()
                    .relative()
                    .w_full()
                    .h(px(list_height))
                    .child(
                        uniform_list(
                            ("terminal-history-list", self.tab_id),
                            shown,
                            cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                                let theme = cx.theme();
                                let palette = OxideTheme::read(cx).palette;
                                range
                                    .filter_map(|row_ix| {
                                        let entry_id = *this.filtered.get(row_ix)?;
                                        let entry = this.entries.get(entry_id)?;
                                        Some((row_ix, entry.clone()))
                                    })
                                    .map(|(row_ix, entry)| {
                                        let is_selected = row_ix == this.selected;
                                        let display_cmd = entry.command.replace('\n', " ↵ ");
                                        let outcome = CommandOutcome::of_history(
                                            &entry.command,
                                            entry.exit_code,
                                        );
                                        let outcome_note = outcome.and_then(|o| {
                                            o.label().map(|label| (label, o.is_failure()))
                                        });
                                        let rel_time = format_relative_time(entry.at, now);
                                        let cmd_for_click = entry.command.clone();
                                        let on_pick = Rc::clone(&this.on_pick);

                                        h_flex()
                                            .id(("history-row", entry.id))
                                            .w_full()
                                            .h(px(ROW_HEIGHT))
                                            .px_3()
                                            .gap_2()
                                            .items_center()
                                            .rounded(theme.radius)
                                            .when(is_selected, |el| {
                                                el.bg(theme.list_active)
                                                    .text_color(palette.text_bright)
                                            })
                                            .when(!is_selected, |el| {
                                                el.text_color(theme.foreground)
                                                    .hover(|s| s.bg(theme.list_hover))
                                                    .active(|s| s.bg(palette.element_active))
                                            })
                                            .on_click(move |_, window, cx| {
                                                on_pick(cmd_for_click.clone(), false, window, cx);
                                            })
                                            .child(
                                                div()
                                                    .flex_none()
                                                    .font_family(mono.clone())
                                                    .text_xs()
                                                    .text_color(if is_selected {
                                                        palette.text_accent
                                                    } else {
                                                        theme.muted_foreground
                                                    })
                                                    .child("$"),
                                            )
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .truncate()
                                                    .font_family(mono.clone())
                                                    .text_xs()
                                                    .child(display_cmd),
                                            )
                                            .when_some(outcome_note, |el, (note, failed)| {
                                                el.child(
                                                    div()
                                                        .id(if failed {
                                                            "history-row-failed"
                                                        } else {
                                                            "history-row-ended"
                                                        })
                                                        .test_support()
                                                        .aria_label(note.clone())
                                                        .flex_none()
                                                        .text_xs()
                                                        .text_color(if failed {
                                                            palette.error
                                                        } else {
                                                            theme.muted_foreground
                                                        })
                                                        .child(note),
                                                )
                                            })
                                            .child(
                                                div()
                                                    .flex_none()
                                                    .text_xs()
                                                    .text_color(theme.muted_foreground)
                                                    .child(rel_time),
                                            )
                                    })
                                    .collect()
                            }),
                        )
                        .size_full()
                        .p_1()
                        .track_scroll(&self.scroll_handle),
                    )
                    .child(Scrollbar::vertical(&self.scroll_handle))
                    .into_any_element()
            })
            .child(
                h_flex()
                    .w_full()
                    .px_3()
                    .py_2()
                    .gap_4()
                    .items_center()
                    .border_t_1()
                    .border_color(theme.border)
                    .bg(theme.muted)
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(
                        h_flex()
                            .gap_1p5()
                            .items_center()
                            .child(Kbd::label("↑↓"))
                            .child("Navigate"),
                    )
                    .child(
                        h_flex()
                            .gap_1p5()
                            .items_center()
                            .child(Kbd::label(if cfg!(target_os = "macos") {
                                "↵"
                            } else {
                                "Enter"
                            }))
                            .child("Insert"),
                    )
                    .child(
                        h_flex()
                            .gap_1p5()
                            .items_center()
                            .child(Kbd::label(if cfg!(target_os = "macos") {
                                "⇧↵"
                            } else {
                                "Shift+Enter"
                            }))
                            .child("Run"),
                    )
                    .child(
                        h_flex()
                            .gap_1p5()
                            .items_center()
                            .child(Kbd::label("Esc"))
                            .child("Close"),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};

    fn cmd(command: &str, at: i64, exit_code: Option<i32>) -> CommandHistory {
        CommandHistory {
            command: command.to_string(),
            at,
            exit_code,
        }
    }

    #[test]
    fn deduplicates_preserving_most_recent_and_ranks_matches() {
        let history = vec![
            cmd("git status", 100, Some(0)),
            cmd("cargo test", 200, Some(1)),
            cmd("git status", 300, Some(0)),
            cmd("echo git", 400, Some(0)),
        ];
        let deduped = deduplicate_history(&history);
        assert_eq!(deduped.len(), 3);
        assert_eq!(deduped[0].command, "echo git");
        assert_eq!(deduped[1].command, "git status");
        assert_eq!(deduped[1].at, 300);
        assert_eq!(deduped[2].command, "cargo test");

        let ranked = filter_and_rank_history(&deduped, "git");
        assert_eq!(ranked[0].command, "git status");
        assert_eq!(ranked[1].command, "echo git");
    }

    #[test]
    fn formats_relative_times() {
        let now = 1_000_000_000;
        assert_eq!(format_relative_time(now - 10_000, now), "now");
        assert_eq!(format_relative_time(now - 180_000, now), "3m");
        assert_eq!(format_relative_time(now - 7_200_000, now), "2h");
        assert_eq!(format_relative_time(now - 172_800_000, now), "2d");
    }

    #[gpui_kit::test]
    async fn exit_and_ctrl_c_are_not_shown_as_failures(cx: &mut gpui_kit::TestAppContext) {
        use gpui_kit::test::TestWindowExt as _;
        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::theme::apply_theme(crate::theme::Appearance::default(), cx);
        });
        let history = vec![
            cmd("false", 100, Some(1)),
            cmd("sleep 30", 200, Some(130)),
            cmd("exit", 300, None),
        ];
        let (_, window) = cx.add_window_view(|window, cx| {
            TerminalHistoryModal::new(
                1,
                &history,
                Rc::new(|_, _, _, _| {}),
                Rc::new(|_, _| {}),
                window,
                cx,
            )
        });
        window.run_until_parked();
        window.update(|window, cx| {
            window.render_frame(cx);
            // Newest first: exit (0), sleep 30 (1), false (2).
            let failed = window.find_all("history-row-failed");
            assert_eq!(failed.len(), 1);
            assert_eq!(failed[0].label(), Some("exit 1"));
            let ended: Vec<_> = window
                .find_all("history-row-ended")
                .iter()
                .filter_map(|e| e.label().map(str::to_string))
                .collect();
            assert_eq!(ended, ["shell exited", "interrupted"]);
        });
    }

    #[gpui_kit::test]
    async fn arrow_keys_enter_and_escape_work_inside_history_modal(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::theme::apply_theme(crate::theme::Appearance::default(), cx);
        });
        let picked: Rc<RefCell<Option<(String, bool)>>> = Rc::new(RefCell::new(None));
        let dismissed = Rc::new(Cell::new(false));
        let picked_cb = Rc::clone(&picked);
        let dismissed_cb = Rc::clone(&dismissed);

        let history = vec![
            cmd("ls -la", 100, Some(0)),
            cmd("cargo test -p oxide-app", 200, Some(0)),
            cmd("git status", 300, Some(0)),
        ];
        let (modal_entity, window) = cx.add_window_view(|window, cx| {
            TerminalHistoryModal::new(
                1,
                &history,
                Rc::new(move |cmd, run, _, _| {
                    *picked_cb.borrow_mut() = Some((cmd, run));
                }),
                Rc::new(move |_, _| {
                    dismissed_cb.set(true);
                }),
                window,
                cx,
            )
        });

        window.run_until_parked();
        window.simulate_keystrokes("down");
        window.run_until_parked();
        modal_entity.read_with(window, |m, _| {
            assert_eq!(m.selected, 1);
        });

        window.simulate_keystrokes("enter");
        window.run_until_parked();
        assert_eq!(
            picked.borrow().as_ref(),
            Some(&("cargo test -p oxide-app".to_string(), false))
        );

        window.simulate_keystrokes("escape");
        window.run_until_parked();
        assert!(dismissed.get());
    }
}
