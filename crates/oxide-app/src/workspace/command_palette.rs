//! Global fuzzy-searchable Command Palette (`Mod+Shift+P`).

use std::cell::Cell;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::dialog::DialogId;
use gpui_kit::component::input::{
    Input, InputEvent, InputState, MoveDown, MoveEnd, MoveHome, MovePageDown, MovePageUp, MoveUp,
};
use gpui_kit::component::{Sizable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::{
    App, AppContext as _, Context, Entity, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, ScrollStrategy, SharedString, StatefulInteractiveElement as _,
    Styled as _, Subscription, TestSupportExt as _, UniformListScrollHandle, Window, div,
    prelude::FluentBuilder as _, px, uniform_list,
};

use crate::shortcuts::{
    COMMAND_PALETTE_CONTEXT, CommandPaletteDown, CommandPaletteEnd, CommandPaletteHome,
    CommandPalettePageDown, CommandPalettePageUp, CommandPaletteUp,
};
use crate::theme::OxideTheme;

const PAGE_STEP: isize = 8;
const LIST_HEIGHT_PX: f32 = 320.0;
const ROW_HEIGHT_PX: f32 = 34.0;

/// Callback executed when a Command Palette entry is triggered.
pub type CommandExecuteCallback = Rc<dyn Fn(&mut Window, &mut App)>;

/// One executable command surfaced by the Command Palette.
#[derive(Clone)]
pub struct CommandEntry {
    pub id: String,
    pub category: &'static str,
    pub label: String,
    pub subtitle: Option<String>,
    pub shortcut: Option<String>,
    pub on_execute: CommandExecuteCallback,
}

/// Scores a single case-insensitive subsequence match of `needle` inside `haystack`.
/// Higher scores indicate tighter, earlier, or word-boundary matches.
pub fn fuzzy_match_score(needle: &str, haystack: &str) -> Option<i32> {
    let needle_chars: Vec<char> = needle.chars().flat_map(|c| c.to_lowercase()).collect();
    if needle_chars.is_empty() {
        return Some(0);
    }
    let hay_chars: Vec<char> = haystack.chars().flat_map(|c| c.to_lowercase()).collect();
    if needle_chars.len() > hay_chars.len() {
        return None;
    }

    let mut score: i32 = 0;
    let mut n_idx = 0usize;
    let mut prev_match_idx: Option<usize> = None;

    for (h_idx, &hc) in hay_chars.iter().enumerate() {
        if n_idx < needle_chars.len() && hc == needle_chars[n_idx] {
            score += 10;
            if h_idx == 0 {
                score += 20;
            } else {
                let prev = hay_chars[h_idx - 1];
                if matches!(prev, ' ' | ':' | '/' | '-' | '_') {
                    score += 15;
                }
            }
            if let Some(prev_idx) = prev_match_idx {
                if h_idx == prev_idx + 1 {
                    score += 12;
                } else {
                    score -= ((h_idx - prev_idx - 1) as i32).min(8);
                }
            }
            prev_match_idx = Some(h_idx);
            n_idx += 1;
        }
    }

    if n_idx == needle_chars.len() {
        Some(score)
    } else {
        None
    }
}

/// Filters and ranks `entries` against `query` (splitting on whitespace into AND terms).
pub fn filter_commands(entries: &[CommandEntry], query: &str) -> Vec<usize> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return (0..entries.len()).collect();
    }

    let terms: Vec<&str> = trimmed.split_whitespace().collect();
    let mut scored: Vec<(i32, usize)> = Vec::new();

    for (idx, entry) in entries.iter().enumerate() {
        let mut total_score = 0i32;
        let mut matched_all = true;

        for term in &terms {
            let label_score = fuzzy_match_score(term, &entry.label).map(|s| s * 2 + 25);
            let combined = match &entry.subtitle {
                Some(sub) => format!("{} {} {}", entry.category, entry.label, sub),
                None => format!("{} {}", entry.category, entry.label),
            };
            let full_score = fuzzy_match_score(term, &combined);

            match (label_score, full_score) {
                (Some(ls), Some(fs)) => total_score += ls.max(fs),
                (Some(ls), None) => total_score += ls,
                (None, Some(fs)) => total_score += fs,
                (None, None) => {
                    matched_all = false;
                    break;
                }
            }
        }

        if matched_all {
            scored.push((total_score, idx));
        }
    }

    scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    scored.into_iter().map(|(_, idx)| idx).collect()
}

/// Modal view rendered inside the Command Palette dialog.
pub struct CommandPalette {
    entries: Vec<CommandEntry>,
    filtered: Vec<usize>,
    selected: usize,
    input: Entity<InputState>,
    scroll_handle: UniformListScrollHandle,
    dialog_id: Rc<Cell<Option<DialogId>>>,
    executed: Rc<AtomicBool>,
    _sub: Subscription,
}

impl CommandPalette {
    pub fn new(
        entries: Vec<CommandEntry>,
        dialog_id: Rc<Cell<Option<DialogId>>>,
        executed: Rc<AtomicBool>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("Type a command or search shortcuts…")
        });
        let filtered: Vec<usize> = (0..entries.len()).collect();
        let sub = cx.subscribe_in(
            &input,
            window,
            |this, state, ev: &InputEvent, window, cx| match ev {
                InputEvent::Change => {
                    let q = state.read(cx).value().to_string();
                    this.refresh(&q, cx);
                }
                InputEvent::PressEnter { .. } => {
                    this.execute_selected(window, cx);
                }
                _ => {}
            },
        );
        Self {
            entries,
            filtered,
            selected: 0,
            input,
            scroll_handle: UniformListScrollHandle::new(),
            dialog_id,
            executed,
            _sub: sub,
        }
    }

    pub fn focus_input(&self, window: &mut Window, cx: &mut App) {
        self.input.update(cx, |s, cx| s.focus(window, cx));
    }

    pub fn selected_index(&self) -> usize {
        self.selected
    }

    pub fn filtered_len(&self) -> usize {
        self.filtered.len()
    }

    pub fn selected_entry_id(&self) -> Option<&str> {
        let entry_idx = *self.filtered.get(self.selected)?;
        self.entries.get(entry_idx).map(|e| e.id.as_str())
    }

    fn refresh(&mut self, query: &str, cx: &mut Context<Self>) {
        self.filtered = filter_commands(&self.entries, query);
        self.selected = 0;
        if !self.filtered.is_empty() {
            self.scroll_handle
                .scroll_to_item(0, ScrollStrategy::Nearest);
        }
        cx.notify();
    }

    fn move_selection(&mut self, delta: isize, cx: &mut Context<Self>) {
        if self.filtered.is_empty() {
            return;
        }
        let max_idx = self.filtered.len() - 1;
        let next = if delta >= 0 {
            self.selected.saturating_add(delta as usize).min(max_idx)
        } else {
            self.selected.saturating_sub((-delta) as usize)
        };
        if next != self.selected {
            self.selected = next;
            self.scroll_handle
                .scroll_to_item(self.selected, ScrollStrategy::Nearest);
            cx.notify();
        }
    }

    fn jump_selection(&mut self, index: usize, cx: &mut Context<Self>) {
        if self.filtered.is_empty() {
            return;
        }
        let next = index.min(self.filtered.len() - 1);
        if next != self.selected {
            self.selected = next;
            self.scroll_handle
                .scroll_to_item(self.selected, ScrollStrategy::Nearest);
            cx.notify();
        }
    }

    fn execute_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.execute_at(self.selected, window, cx);
    }

    fn execute_at(&mut self, filtered_pos: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(&entry_idx) = self.filtered.get(filtered_pos) else {
            return;
        };
        let Some(entry) = self.entries.get(entry_idx) else {
            return;
        };
        let on_execute = Rc::clone(&entry.on_execute);
        self.executed.store(true, Ordering::Relaxed);
        if let Some(id) = self.dialog_id.take() {
            window.close_dialog_by_id(id, cx);
        }
        on_execute(window, cx);
    }
}

impl Render for CommandPalette {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let filtered_len = self.filtered.len();
        let selected = self.selected;

        v_flex()
            .id("command-palette")
            .test_support()
            .key_context(COMMAND_PALETTE_CONTEXT)
            .w_full()
            .gap_2()
            .capture_action(cx.listener(|this, _: &MoveDown, _, cx| {
                this.move_selection(1, cx);
                cx.stop_propagation();
            }))
            .capture_action(cx.listener(|this, _: &MoveUp, _, cx| {
                this.move_selection(-1, cx);
                cx.stop_propagation();
            }))
            .capture_action(cx.listener(|this, _: &MovePageDown, _, cx| {
                this.move_selection(PAGE_STEP, cx);
                cx.stop_propagation();
            }))
            .capture_action(cx.listener(|this, _: &MovePageUp, _, cx| {
                this.move_selection(-PAGE_STEP, cx);
                cx.stop_propagation();
            }))
            .capture_action(cx.listener(|this, _: &MoveHome, _, cx| {
                this.jump_selection(0, cx);
                cx.stop_propagation();
            }))
            .capture_action(cx.listener(|this, _: &MoveEnd, _, cx| {
                let last = this.filtered.len().saturating_sub(1);
                this.jump_selection(last, cx);
                cx.stop_propagation();
            }))
            .on_action(cx.listener(|this, _: &CommandPaletteDown, _, cx| {
                this.move_selection(1, cx);
                cx.stop_propagation();
            }))
            .on_action(cx.listener(|this, _: &CommandPaletteUp, _, cx| {
                this.move_selection(-1, cx);
                cx.stop_propagation();
            }))
            .on_action(cx.listener(|this, _: &CommandPalettePageDown, _, cx| {
                this.move_selection(PAGE_STEP, cx);
                cx.stop_propagation();
            }))
            .on_action(cx.listener(|this, _: &CommandPalettePageUp, _, cx| {
                this.move_selection(-PAGE_STEP, cx);
                cx.stop_propagation();
            }))
            .on_action(cx.listener(|this, _: &CommandPaletteHome, _, cx| {
                this.jump_selection(0, cx);
                cx.stop_propagation();
            }))
            .on_action(cx.listener(|this, _: &CommandPaletteEnd, _, cx| {
                let last = this.filtered.len().saturating_sub(1);
                this.jump_selection(last, cx);
                cx.stop_propagation();
            }))
            .child(Input::new(&self.input).small())
            .child(if filtered_len == 0 {
                div()
                    .id("command-palette-empty")
                    .test_support()
                    .px_3()
                    .py_6()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child("No matching commands")
                    .into_any_element()
            } else {
                div()
                    .h(px(LIST_HEIGHT_PX))
                    .w_full()
                    .child(
                        uniform_list(
                            "command-palette-list",
                            filtered_len,
                            cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                                let theme = cx.theme();
                                let palette = OxideTheme::read(cx).palette;
                                range
                                    .filter_map(|pos| {
                                        let entry_idx = *this.filtered.get(pos)?;
                                        let entry = this.entries.get(entry_idx)?;
                                        let is_selected = pos == selected;
                                        let row_id = SharedString::from(format!(
                                            "command-palette-row-{}",
                                            entry.id
                                        ));
                                        Some(
                                            h_flex()
                                                .id(row_id)
                                                .test_support()
                                                .h(px(ROW_HEIGHT_PX))
                                                .w_full()
                                                .px_2p5()
                                                .gap_2()
                                                .items_center()
                                                .justify_between()
                                                .rounded(theme.radius)
                                                .cursor_pointer()
                                                .border_1()
                                                .border_color(if is_selected {
                                                    palette.focus_ring
                                                } else {
                                                    gpui_kit::transparent_black()
                                                })
                                                .when(is_selected, |el| el.bg(theme.list_active))
                                                .when(!is_selected, |el| {
                                                    el.hover(|h| h.bg(theme.list_hover))
                                                })
                                                .active(|h| h.bg(palette.element_active))
                                                .on_click(cx.listener(
                                                    move |this, _, window, cx| {
                                                        this.execute_at(pos, window, cx);
                                                    },
                                                ))
                                                .child(
                                                    h_flex()
                                                        .flex_1()
                                                        .min_w_0()
                                                        .gap_2()
                                                        .items_center()
                                                        .child(
                                                            div()
                                                                .text_xs()
                                                                .text_color(theme.muted_foreground)
                                                                .flex_shrink_0()
                                                                .child(entry.category),
                                                        )
                                                        .child(
                                                            div()
                                                                .text_sm()
                                                                .text_color(theme.foreground)
                                                                .truncate()
                                                                .child(entry.label.clone()),
                                                        )
                                                        .when_some(
                                                            entry.subtitle.clone(),
                                                            |el, sub| {
                                                                el.child(
                                                                    div()
                                                                        .text_xs()
                                                                        .text_color(
                                                                            theme.muted_foreground,
                                                                        )
                                                                        .truncate()
                                                                        .child(sub),
                                                                )
                                                            },
                                                        ),
                                                )
                                                .when_some(entry.shortcut.clone(), |el, sc| {
                                                    let sc_id = SharedString::from(format!(
                                                        "command-palette-shortcut-{}-{sc}",
                                                        entry.id
                                                    ));
                                                    el.child(
                                                        div()
                                                            .id(sc_id)
                                                            .test_support()
                                                            .px_1p5()
                                                            .py_0p5()
                                                            .rounded(px(4.0))
                                                            .bg(theme.muted)
                                                            .text_xs()
                                                            .text_color(theme.muted_foreground)
                                                            .flex_shrink_0()
                                                            .child(sc),
                                                    )
                                                })
                                                .into_any_element(),
                                        )
                                    })
                                    .collect()
                            }),
                        )
                        .track_scroll(&self.scroll_handle)
                        .size_full(),
                    )
                    .into_any_element()
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_entries() -> Vec<CommandEntry> {
        let noop: CommandExecuteCallback = Rc::new(|_, _| {});
        vec![
            CommandEntry {
                id: "open-settings".into(),
                category: "Settings",
                label: "Open Settings".into(),
                subtitle: None,
                shortcut: Some("Ctrl+,".into()),
                on_execute: Rc::clone(&noop),
            },
            CommandEntry {
                id: "settings-shortcuts".into(),
                category: "Settings",
                label: "Settings: Shortcuts".into(),
                subtitle: Some("Customize keyboard shortcuts".into()),
                shortcut: None,
                on_execute: Rc::clone(&noop),
            },
            CommandEntry {
                id: "focus-code-half".into(),
                category: "View",
                label: "Focus Code Half".into(),
                subtitle: None,
                shortcut: Some("Ctrl+Shift+D".into()),
                on_execute: Rc::clone(&noop),
            },
            CommandEntry {
                id: "terminal-1".into(),
                category: "Terminal",
                label: "Switch to Terminal: api-server".into(),
                subtitle: Some("my-project".into()),
                shortcut: None,
                on_execute: Rc::clone(&noop),
            },
        ]
    }

    #[test]
    fn empty_query_returns_all_entries_in_order() {
        let entries = sample_entries();
        assert_eq!(filter_commands(&entries, "   "), vec![0, 1, 2, 3]);
    }

    #[test]
    fn fuzzy_search_matches_across_category_label_and_subtitle() {
        let entries = sample_entries();
        let res = filter_commands(&entries, "set short");
        assert_eq!(res.first().copied(), Some(1));

        let term_res = filter_commands(&entries, "my-proj api");
        assert_eq!(term_res, vec![3]);
    }

    #[test]
    fn fuzzy_search_prefers_label_prefix_and_word_boundary() {
        let entries = sample_entries();
        let res = filter_commands(&entries, "focus code");
        assert_eq!(res, vec![2]);

        let settings_res = filter_commands(&entries, "open set");
        assert_eq!(settings_res.first().copied(), Some(0));
    }

    #[test]
    fn fuzzy_search_returns_empty_when_no_match() {
        let entries = sample_entries();
        assert!(filter_commands(&entries, "zzzznotacommand").is_empty());
    }
}
