//! The rows of the Shortcuts page and of shortcuts a search found: recording new keys, putting the
//! default back, and the two rows that open into nine.

use std::collections::BTreeMap;
use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::kbd::Kbd;
use gpui_kit::component::{Icon, IconName, Sizable as _, ThemeStyled as _, h_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, ClickEvent, Context, FontWeight, InteractiveElement as _, IntoElement,
    KeyDownEvent, ParentElement as _, Role, SharedString, StatefulInteractiveElement as _,
    Styled as _, TestSupportExt as _, Window, div, rems,
};
use oxide_ui::bridge::CoreGlobal;
use oxide_ui::shortcuts::{
    ShortcutActionId, ShortcutCategory, ShortcutOverrides, ShortcutsGlobal, format_shortcut,
};
use oxide_ui::theme::{OxidePalette, OxideTheme};

use super::SettingsView;
use super::page::Drawn;
use crate::catalogue::Query;
use crate::components::{
    OnPick, PillKind, choice_group, controls, error_text, focus_shows, highlighted, label,
    note_text, pill, row,
};
use crate::shortcuts::{
    Recorded, ShortcutItem, ShortcutRange, ShortcutRow, action_using, category_name, recorded,
};

const IS_MAC: bool = cfg!(target_os = "macos");

fn bind_id(id: ShortcutActionId) -> String {
    format!("sc-bind-{id:?}")
}

fn key_cap(p: OxidePalette, text: impl Into<SharedString>) -> AnyElement {
    Kbd::label(text)
        .flex()
        .items_center()
        .justify_center()
        .min_w(rems(1.375))
        .h(rems(1.375))
        .px(rems(0.375))
        .py_0()
        .rounded(rems(0.3125))
        .border_1()
        .border_color(p.element_border)
        .bg(p.elevated)
        .text_size(rems(0.71875))
        .font_weight(FontWeight::MEDIUM)
        .text_color(p.text_bright)
        .into_any_element()
}

impl SettingsView {
    fn save_shortcuts(overrides: ShortcutOverrides, cx: &mut App) {
        let storage = CoreGlobal::read(cx).storage.clone();
        ShortcutsGlobal::save_and_apply(overrides, &storage, cx);
    }

    pub(super) fn reset_shortcuts(&mut self, cx: &mut Context<Self>) {
        self.recording = None;
        self.shortcut_error = None;
        Self::save_shortcuts(BTreeMap::new(), cx);
    }

    fn set_shortcut(id: ShortcutActionId, keys: String, cx: &mut App) {
        let mut overrides = cx.global::<ShortcutsGlobal>().overrides.clone();
        overrides.insert(id, keys);
        Self::save_shortcuts(overrides, cx);
    }

    fn start_recording(
        &mut self,
        id: ShortcutActionId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.recording = Some(id);
        self.shortcut_error = None;
        self.record_focus.focus(window, cx);
        self.reveal_control(bind_id(id), window, cx);
        cx.notify();
    }

    /// Ends the recording and gives the focus back to the shortcut.
    pub(super) fn finish_recording(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.shortcut_error = None;
        if let Some(id) = self.recording.take() {
            self.control_handle(bind_id(id), cx).focus(window, cx);
        }
        cx.notify();
    }

    pub(super) fn record_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(id) = self.recording else {
            return;
        };
        match recorded(&event.keystroke, IS_MAC) {
            Recorded::Waiting => return,
            Recorded::Cancel => {}
            Recorded::Remove => Self::set_shortcut(id, String::new(), cx),
            Recorded::Keys(keys) => {
                if let Some(other) = action_using(cx.global::<ShortcutsGlobal>(), id, &keys, IS_MAC)
                {
                    let keys = format_shortcut(&keys, IS_MAC);
                    self.shortcut_error = Some(format!(
                        "{keys} is already used by {other}. Press other keys, or Esc to cancel."
                    ));
                    // The message makes the row taller.
                    self.reveal_control(bind_id(id), window, cx);
                    cx.notify();
                    return;
                }
                Self::set_shortcut(id, keys, cx);
            }
        }
        self.finish_recording(window, cx);
    }

    pub(super) fn draw_shortcut_filter(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = OxideTheme::read(cx).palette;
        let mut names = vec!["All"];
        names.extend(ShortcutCategory::ALL.map(category_name));
        let selected = self.shortcut_filter.map_or(0, |filter| {
            1 + ShortcutCategory::ALL
                .iter()
                .position(|category| *category == filter)
                .unwrap_or(0)
        });
        let id = "settings-shortcut-filter";
        let focus = self.choice_focus(id, names.len(), cx);
        let view = cx.entity();
        let on_pick: OnPick = Rc::new(move |index, _: &mut Window, cx: &mut App| {
            view.update(cx, |this, cx| {
                this.shortcut_filter = index
                    .checked_sub(1)
                    .and_then(|index| ShortcutCategory::ALL.get(index).copied());
                cx.notify();
            });
        });
        let filter = choice_group(
            p,
            id,
            "Show shortcuts of",
            &names,
            Some(selected),
            &focus,
            &Query::default(),
            &on_pick,
            window,
            cx,
        );
        h_flex().pt(rems(1.5)).child(filter).into_any_element()
    }

    pub(super) fn draw_shortcut(
        &mut self,
        item: ShortcutItem,
        query: &Query,
        drawn: &mut Vec<Drawn>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match item {
            ShortcutItem::Single(shortcut) => {
                let content = self.draw_shortcut_row(&shortcut, false, query, window, cx);
                drawn.push(Drawn::Row(content));
            }
            ShortcutItem::Range {
                range,
                changed,
                rows,
                found_inside,
            } => {
                let open = found_inside || self.open_ranges.contains(&range);
                let content =
                    self.draw_range_row(range, changed, &rows, open, found_inside, query, cx);
                drawn.push(Drawn::Row(content));
                if open {
                    for shortcut in rows {
                        let content = self.draw_shortcut_row(&shortcut, true, query, window, cx);
                        drawn.push(Drawn::Row(content));
                    }
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_range_row(
        &mut self,
        range: ShortcutRange,
        changed: bool,
        rows: &[ShortcutRow],
        open: bool,
        found_inside: bool,
        query: &Query,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = OxideTheme::read(cx).palette;
        let id = SharedString::from(format!("settings-range-{range:?}"));
        let focus = self.control_handle(id.clone(), cx).tab_stop(true);
        let keys = match (rows.first(), rows.last()) {
            (Some(first), Some(last)) if !changed && !found_inside => Some(
                h_flex()
                    .gap(rems(0.25))
                    .children(first.keys.iter().map(|key| key_cap(p, key.clone())))
                    .child(note_text(p, "to").px(rems(0.125)))
                    .children(last.keys.iter().map(|key| key_cap(p, key.clone()))),
            ),
            _ => None,
        };
        let name = if open {
            format!("Hide each of {}", range.label())
        } else {
            format!("Show each of {}", range.label())
        };
        row(
            label(p, highlighted(p, range.label(), query)),
            controls()
                .when(changed, |controls| {
                    controls.child(
                        div()
                            .id(SharedString::from(format!(
                                "settings-range-changed-{range:?}"
                            )))
                            .test_support()
                            .child(pill(p, PillKind::Muted, "Changed", None)),
                    )
                })
                .children(keys)
                .when(!found_inside, |controls| {
                    controls.child(
                        Button::new(id)
                            .ghost()
                            .small()
                            .icon(Icon::new(if open {
                                IconName::ChevronDown
                            } else {
                                IconName::ChevronRight
                            }))
                            .track_focus(&focus)
                            .aria_expanded(open)
                            .accessibility_label(name.clone())
                            .tooltip(name)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if !this.open_ranges.remove(&range) {
                                    this.open_ranges.insert(range);
                                }
                                cx.notify();
                            })),
                    )
                }),
        )
    }

    fn draw_shortcut_row(
        &mut self,
        shortcut: &ShortcutRow,
        nested: bool,
        query: &Query,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = OxideTheme::read(cx).palette;
        let id = shortcut.id;
        let recording = self.recording == Some(id);
        let error = self.shortcut_error.clone().filter(|_| recording);
        let shared = (!shortcut.shared_with.is_empty())
            .then(|| format!("Also used by {}", shortcut.shared_with.join(", ")));
        let text = label(p, highlighted(p, shortcut.label, query))
            .when(nested, |label| label.pl(rems(1.0)))
            .children(shared.map(|shared| {
                if shortcut.shared_by_default {
                    note_text(p, shared)
                } else {
                    error_text(p, shared)
                }
            }))
            .when(shortcut.terminal_conflict, |label| {
                label.child(error_text(p, "Conflicts with Terminal control key"))
            })
            .children(error.map(|error| {
                div()
                    .id("settings-shortcut-error")
                    .test_support()
                    .role(Role::Alert)
                    .aria_label(SharedString::from(error.clone()))
                    .child(error_text(p, error))
            }));

        let reset = shortcut.changed.then(|| {
            let default = if shortcut.default_keys.is_empty() {
                "no shortcut"
            } else {
                shortcut.default_keys.as_str()
            };
            self.reset_button(
                format!("sc-reset-{id:?}"),
                format!("Reset {} to {default}", shortcut.label),
                format!("Reset to {default}"),
                move |this, _, cx| {
                    let mut overrides = cx.global::<ShortcutsGlobal>().overrides.clone();
                    overrides.remove(&id);
                    Self::save_shortcuts(overrides, cx);
                    this.recording = None;
                    this.shortcut_error = None;
                    cx.notify();
                },
                cx,
            )
        });
        row(
            text,
            controls()
                .children(reset)
                .child(self.draw_keys(shortcut, recording, window, cx)),
        )
    }

    /// The keys of a shortcut, as the button that records new ones.
    fn draw_keys(
        &mut self,
        shortcut: &ShortcutRow,
        recording: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = OxideTheme::read(cx).palette;
        let id = shortcut.id;
        let focus = self.control_handle(bind_id(id), cx).tab_stop(true);
        let keys = if shortcut.keys.is_empty() {
            "none".to_string()
        } else {
            shortcut.keys.join(if IS_MAC { "" } else { "+" })
        };
        let name = if recording {
            format!("{}: press the new keys", shortcut.label)
        } else {
            format!("Change {}, now {keys}", shortcut.label)
        };
        h_flex()
            .id(SharedString::from(bind_id(id)))
            .test_support()
            .role(Role::Button)
            .aria_label(name)
            .track_focus(&focus)
            .min_w(rems(7.0))
            .min_h(rems(1.875))
            .px(rems(0.5))
            .py(rems(0.1875))
            .gap(rems(0.25))
            .justify_center()
            .rounded(rems(0.375))
            .border_1()
            .border_color(if recording { p.text_accent } else { p.border })
            .bg(p.background)
            .cursor_pointer()
            .hover(move |style| style.bg(p.element_hover).border_color(p.element_border))
            .active(move |style| style.bg(p.element_active).border_color(p.text_accent))
            .when(focus_shows(&focus, window), |keys| {
                keys.focus_ring_style(window, cx)
            })
            .text_size(rems(0.75))
            .font_weight(FontWeight::MEDIUM)
            .text_color(if shortcut.keys.is_empty() && !recording {
                p.text_muted
            } else {
                p.text_bright
            })
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                if this.recording.is_some() || event.keystroke.modifiers.modified() {
                    return;
                }
                match event.keystroke.key.as_str() {
                    "enter" | "space" => {
                        this.start_recording(id, window, cx);
                        cx.stop_propagation();
                    }
                    direction @ ("up" | "down") => {
                        this.step_shortcut(id, direction == "down", window, cx);
                        cx.stop_propagation();
                    }
                    _ => {}
                }
            }))
            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                if matches!(event, ClickEvent::Mouse(_)) {
                    if this.recording == Some(id) {
                        this.finish_recording(window, cx);
                    } else {
                        this.start_recording(id, window, cx);
                    }
                }
            }))
            .when(recording, |keys| keys.child("Press keys…"))
            .when(!recording && shortcut.keys.is_empty(), |keys| {
                keys.child("Unassigned")
            })
            .when(!recording, |keys| {
                keys.children(shortcut.keys.iter().map(|key| key_cap(p, key.clone())))
            })
            .into_any_element()
    }

    /// Moves from the shortcut `id` to the one shown above or below it.
    fn step_shortcut(
        &mut self,
        id: ShortcutActionId,
        down: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let shown = self.shown_shortcuts(cx);
        let next = shown.iter().position(|shown| *shown == id).and_then(|at| {
            let next = if down {
                Some(at + 1)
            } else {
                at.checked_sub(1)
            };
            shown.get(next?).copied()
        });
        if let Some(next) = next {
            self.control_handle(bind_id(next), cx).focus(window, cx);
            self.reveal_focus(window, cx);
        }
    }
}
