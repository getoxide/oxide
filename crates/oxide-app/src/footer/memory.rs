//! The Footer's Memory item: what Oxide and everything running in it uses, and its breakdown.

use std::sync::Arc;
use std::time::Duration;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::popover::Popover;
use gpui_kit::component::{ActiveTheme as _, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    Anchor, App, AsyncApp, Context, ElementId, Entity, FocusHandle, Focusable, FontWeight,
    InteractiveElement as _, IntoElement, KeyDownEvent, ParentElement as _, Render, Role,
    ScrollHandle, SharedString, StatefulInteractiveElement as _, Styled as _, Subscription, Task,
    TestSupportExt as _, Window, div, px, relative,
};
use oxide_core::MemoryUsage;

use super::{FooterShown, SelectTerminal, footer_shown, panel};
use crate::assets::LucideIcon;
use crate::bridge::CoreGlobal;
use crate::shared::step_list_index;
use crate::terminal::sidebar_entries::terminal_display_title;
use crate::theme::OxideTheme;
use crate::workspace::model::WorkspaceModel;

/// How long after one reading of the process table the next one starts.
const REFRESH: Duration = Duration::from_secs(3);

/// One line of the breakdown; `terminal` is the tab it selects, and Oxide's own has none.
struct Row {
    terminal: Option<u32>,
    title: SharedString,
    bytes: u64,
}

pub(super) struct MemoryItem {
    model: Entity<WorkspaceModel>,
    select_terminal: SelectTerminal,
    focus_handle: FocusHandle,
    popover_focus: FocusHandle,
    scroll: ScrollHandle,
    open: bool,
    highlighted: usize,
    usage: Option<MemoryUsage>,
    /// Reads while the Footer is shown; dropping it stops the reads.
    reading: Option<Task<()>>,
    _subscriptions: [Subscription; 2],
}

impl Focusable for MemoryItem {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl MemoryItem {
    pub(super) fn new(
        model: Entity<WorkspaceModel>,
        select_terminal: SelectTerminal,
        cx: &mut Context<Self>,
    ) -> Self {
        let _subscriptions = [
            // Terminal names change under an open breakdown.
            cx.observe(&model, |_, _, cx| cx.notify()),
            cx.observe_global::<FooterShown>(|this, cx| this.sync_reading(cx)),
        ];
        let mut item = Self {
            model,
            select_terminal,
            focus_handle: cx.focus_handle().tab_stop(true),
            popover_focus: cx.focus_handle(),
            scroll: ScrollHandle::new(),
            open: false,
            highlighted: 0,
            usage: None,
            reading: None,
            _subscriptions,
        };
        item.sync_reading(cx);
        item
    }

    fn sync_reading(&mut self, cx: &mut Context<Self>) {
        if !footer_shown(cx) {
            self.reading = None;
            self.usage = None;
            self.open = false;
            cx.notify();
        } else if self.reading.is_none() {
            self.reading = Some(cx.spawn(async move |this, cx: &mut AsyncApp| {
                loop {
                    let core = cx.update(|cx| Arc::clone(&CoreGlobal::read(cx).core));
                    let usage = cx
                        .background_executor()
                        .spawn(async move { core.memory_usage() })
                        .await;
                    let updated = this.update(cx, |this, cx| {
                        // A failed reading keeps the last figure; the next one may succeed.
                        if let Ok(usage) = usage
                            && this.usage.as_ref() != Some(&usage)
                        {
                            this.usage = Some(usage);
                            cx.notify();
                        }
                    });
                    if updated.is_err() {
                        break;
                    }
                    cx.background_executor().timer(REFRESH).await;
                }
            }));
        }
    }

    /// Oxide first, then the Terminals, largest first. What Core attributes to a Terminal that has
    /// no row counts as Oxide, so the rows always add up to the total.
    fn rows(&self, cx: &App) -> Vec<Row> {
        let Some(usage) = &self.usage else {
            return Vec::new();
        };
        let tabs = &self.model.read(cx).tabs;
        let terminals: Vec<Row> = usage
            .terminals
            .iter()
            .filter_map(|terminal| {
                let tab = tabs
                    .iter()
                    .find(|tab| tab.shell_id == Some(terminal.terminal_id))?;
                Some(Row {
                    terminal: Some(tab.id),
                    title: terminal_display_title(tab).into(),
                    bytes: terminal.bytes,
                })
            })
            .collect();
        let listed: u64 = terminals.iter().map(|row| row.bytes).sum();
        let oxide = Row {
            terminal: None,
            title: "Oxide".into(),
            bytes: usage.total().saturating_sub(listed),
        };
        std::iter::once(oxide).chain(terminals).collect()
    }

    fn set_open(&mut self, open: bool, cx: &mut Context<Self>) {
        self.open = open;
        self.highlighted = 0;
        cx.notify();
    }

    fn select(&mut self, tab_id: u32, window: &mut Window, cx: &mut Context<Self>) {
        self.set_open(false, cx);
        (self.select_terminal)(tab_id, window, cx);
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let rows = self.rows(cx);
        let delta = match event.keystroke.key.as_str() {
            "up" => -1,
            "down" => 1,
            "enter" | "space" => {
                if let Some(tab_id) = rows.get(self.highlighted).and_then(|row| row.terminal) {
                    self.select(tab_id, window, cx);
                }
                cx.stop_propagation();
                return;
            }
            _ => return,
        };
        if let Some(next) = step_list_index(self.highlighted, rows.len(), delta) {
            self.highlighted = next;
            self.scroll.scroll_to_item(next);
            cx.notify();
        }
        cx.stop_propagation();
    }
}

/// `bytes` as `512 MB` or `1.2 GB`, in binary units.
fn format_memory(bytes: u64) -> String {
    const MIB: f64 = 1024.0 * 1024.0;
    let mib = (bytes as f64 / MIB).round();
    if mib < 1024.0 {
        format!("{mib} MB")
    } else {
        format!("{:.1} GB", mib / 1024.0)
    }
}

impl Render for MemoryItem {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let total = self
            .usage
            .as_ref()
            .map_or_else(|| "–".to_string(), |usage| format_memory(usage.total()));
        let item = cx.entity();
        let toggled = item.clone();

        Popover::new("footer-memory-popover")
            .anchor(Anchor::BottomRight)
            .track_focus(&self.popover_focus)
            .open(self.open)
            .on_open_change(move |open, _, cx| {
                toggled.update(cx, |this, cx| this.set_open(*open, cx));
            })
            .w(px(panel::WIDTH))
            .p_1()
            .trigger(
                Button::new("footer-memory")
                    .ghost()
                    .xsmall()
                    .icon(LucideIcon::Gauge)
                    .label(total)
                    .tooltip("Memory used by Oxide and everything running in it")
                    .track_focus(&self.focus_handle),
            )
            .content(move |_, _, cx| Self::breakdown(&item, cx))
    }
}

impl MemoryItem {
    /// The popover: the total, a bar split by share, then one row per part, largest first.
    fn breakdown(item: &Entity<Self>, cx: &App) -> impl IntoElement + use<> {
        let this = item.read(cx);
        let palette = OxideTheme::read(cx).palette;
        let mono = cx.theme().mono_font_family.clone();
        let rows = this.rows(cx);
        let total: u64 = rows.iter().map(|row| row.bytes).sum();
        let share = |bytes: u64| {
            if total == 0 {
                0.0
            } else {
                bytes as f32 / total as f32
            }
        };
        let highlighted = this.highlighted.min(rows.len().saturating_sub(1));
        let keys = item.clone();
        let figure = div()
            .flex_none()
            .font_family(mono.clone())
            .text_size(px(16.0))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(palette.text_bright)
            .child(if this.usage.is_some() {
                format_memory(total)
            } else {
                "–".to_string()
            });

        v_flex()
            .w_full()
            .child(panel::header(
                panel::icon_tile(LucideIcon::Gauge, false, cx),
                "Memory",
                "Oxide and everything running in it",
                Some(figure.into_any_element()),
                cx,
            ))
            .child(
                h_flex().mx_2().mb_2().h(px(8.0)).gap(px(2.0)).children(
                    rows.iter()
                        .enumerate()
                        .filter(|(_, row)| row.bytes > 0)
                        .map(|(index, row)| {
                            div()
                                .h_full()
                                .rounded(px(2.0))
                                .w(relative(share(row.bytes)))
                                .bg(panel::shade(index, cx))
                        }),
                ),
            )
            .child(panel::divider(cx))
            .child(
                v_flex()
                    .id("footer-memory-breakdown")
                    .test_support()
                    .track_focus(&this.popover_focus)
                    .track_scroll(&this.scroll)
                    .overflow_y_scroll()
                    .max_h(px(300.0))
                    .w_full()
                    .p_1()
                    .text_size(px(panel::ROW_TEXT))
                    .on_key_down(move |event, window, cx| {
                        keys.update(cx, |this, cx| this.on_key_down(event, window, cx));
                    })
                    .children(rows.iter().enumerate().map(|(index, row)| {
                        let value = format_memory(row.bytes);
                        let label = format!("{}, {value}", row.title);
                        let id: ElementId = row.terminal.map_or_else(
                            || "footer-memory-oxide".into(),
                            |tab_id| ("footer-memory-terminal", tab_id).into(),
                        );
                        let item = item.clone();
                        let terminal = row.terminal;
                        let line = h_flex()
                            .flex_none()
                            .w_full()
                            .min_h(px(28.0))
                            .px_2()
                            .gap_2()
                            .items_center();
                        panel::highlight(line, index == highlighted, cx)
                            .id(id)
                            .test_support()
                            .role(Role::ListItem)
                            .aria_label(SharedString::from(label))
                            .when_some(terminal, |el, tab_id| {
                                el.cursor_pointer()
                                    .hover(|style| style.bg(palette.element_hover))
                                    .active(|style| style.bg(palette.element_active))
                                    .on_click(move |_, window, cx| {
                                        item.update(cx, |this, cx| this.select(tab_id, window, cx));
                                    })
                            })
                            .child(
                                div()
                                    .flex_none()
                                    .size(px(8.0))
                                    .rounded(px(2.0))
                                    .bg(panel::shade(index, cx)),
                            )
                            .child(div().flex_1().min_w_0().truncate().child(row.title.clone()))
                            .child(
                                div()
                                    .flex_none()
                                    .w(px(36.0))
                                    .flex()
                                    .justify_end()
                                    .font_family(mono.clone())
                                    .text_size(px(panel::DETAIL_TEXT))
                                    .text_color(palette.text_muted)
                                    .child(format!("{:.0}%", share(row.bytes) * 100.0)),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .w(px(64.0))
                                    .flex()
                                    .justify_end()
                                    .font_family(mono.clone())
                                    .child(value),
                            )
                    })),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_reads_in_megabytes_below_a_gigabyte_and_in_gigabytes_from_it() {
        const MIB: u64 = 1024 * 1024;
        assert_eq!(format_memory(0), "0 MB");
        assert_eq!(format_memory(512 * MIB), "512 MB");
        assert_eq!(format_memory(1023 * MIB + MIB / 2), "1.0 GB");
        assert_eq!(format_memory(1229 * MIB), "1.2 GB");
    }
}
