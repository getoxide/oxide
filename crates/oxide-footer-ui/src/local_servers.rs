//! The Footer's Local servers item: the ports listening on the machine, what runs in each
//! Terminal and what was started outside Oxide (ADR-0034).

use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariant, ButtonVariants as _};
use gpui_kit::component::dialog::{Confirm, DialogId};
use gpui_kit::component::popover::Popover;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    Anchor, AnyElement, App, ClipboardItem, Context, Entity, FocusHandle, Focusable, FontWeight,
    InteractiveElement as _, IntoElement, KeyDownEvent, ParentElement as _, Render, Role,
    ScrollHandle, SharedString, StatefulInteractiveElement as _, Styled as _, Subscription,
    TestSupportExt as _, Window, div, px,
};
use oxide_core::{LocalProgram, LocalServers, local_server_url};

use super::reading::MachineReading;
use super::{SelectTerminal, Terminals, panel};
use oxide_ui::assets::LucideIcon;
use oxide_ui::bridge::{CoreGlobal, run_core_in};
use oxide_ui::preferences::{self, FooterShown, footer_shown};
use oxide_ui::theme::OxideTheme;
use oxide_ui::widgets::step_list_index;

/// Something to do with an entry, in the order its buttons are shown.
#[derive(Clone, Copy)]
enum Action {
    Open(u16),
    Copy(u16),
    GoToTerminal(u32),
    /// Stop a program, by its Terminal's Core id and its pid.
    Stop(u32, u32),
    /// Show or hide the servers started outside Oxide.
    ShowOthers,
}

impl Action {
    fn parts(self) -> (&'static str, &'static str, LucideIcon) {
        match self {
            Self::Open(_) => ("open", "Open in browser", LucideIcon::ExternalLink),
            Self::Copy(_) => ("copy", "Copy URL", LucideIcon::Copy),
            Self::GoToTerminal(_) => ("terminal", "Go to Terminal", LucideIcon::SquareTerminal),
            Self::ShowOthers => (
                "others",
                "Show servers started outside Oxide",
                LucideIcon::Eye,
            ),
            Self::Stop(..) => ("stop", "Stop", LucideIcon::Square),
        }
    }
}

/// What tells one entry from another between readings: its process and port.
type EntryKey = (u32, Option<u16>);

/// The key of the switch that shows the servers started outside Oxide, which no process has.
const OTHERS_KEY: EntryKey = (u32::MAX, None);

/// One line of the list that can be acted on: a program, once per port it listens on, or the
/// switch that shows the servers started outside Oxide.
struct Entry {
    key: EntryKey,
    name: SharedString,
    /// Whether it runs in an Oxide Terminal, which its port chip shows.
    in_oxide: bool,
    actions: Vec<Action>,
}

enum Line {
    Section(&'static str, &'static str),
    Terminal {
        tab_id: u32,
        title: SharedString,
    },
    Entry(Entry),
    /// Said where a section has nothing to list.
    Note(&'static str),
}

/// The entries of one program. `terminal` is the Terminal it runs in, if any, as its tab id and
/// its Core id.
fn entries(program: &LocalProgram, terminal: Option<(u32, u32)>) -> impl Iterator<Item = Line> {
    let ports: Vec<Option<u16>> = if program.ports.is_empty() {
        vec![None]
    } else {
        program.ports.iter().copied().map(Some).collect()
    };
    ports.into_iter().map(move |port| {
        let browse = port
            .into_iter()
            .flat_map(|port| [Action::Open(port), Action::Copy(port)]);
        let go_to = terminal.map(|(tab_id, _)| Action::GoToTerminal(tab_id));
        let stop = terminal
            .filter(|_| !program.shell)
            .map(|(_, terminal_id)| Action::Stop(terminal_id, program.pid));
        Line::Entry(Entry {
            key: (program.pid, port),
            name: program.name.clone().into(),
            in_oxide: terminal.is_some(),
            actions: browse.chain(go_to).chain(stop).collect(),
        })
    })
}

/// The distinct ports `programs` listen on.
fn port_count<'a>(programs: impl IntoIterator<Item = &'a LocalProgram>) -> usize {
    let mut ports: Vec<u16> = programs
        .into_iter()
        .flat_map(|program| program.ports.iter().copied())
        .collect();
    ports.sort_unstable();
    ports.dedup();
    ports.len()
}

pub(super) struct LocalServersItem {
    terminal_list: Terminals,
    select_terminal: SelectTerminal,
    density: Entity<crate::FooterDensity>,
    focus_handle: FocusHandle,
    popover_focus: FocusHandle,
    scroll: ScrollHandle,
    open: bool,
    /// The highlighted entry, and its index for when it is gone.
    highlighted: (Option<EntryKey>, usize),
    /// The highlighted action of that entry.
    column: usize,
    /// The last reading of the Footer's shared [`MachineReading`].
    servers: Option<LocalServers>,
    machine: Entity<MachineReading>,
    /// Whether the servers started outside Oxide are listed; remembered across launches.
    show_others: bool,
    /// The dialog that holds the list while the Footer is hidden.
    dialog: Option<DialogId>,
    _subscriptions: [Subscription; 4],
}

impl Focusable for LocalServersItem {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl LocalServersItem {
    pub(super) fn new(
        terminal_list: Terminals,
        select_terminal: SelectTerminal,
        machine: Entity<MachineReading>,
        density: Entity<crate::FooterDensity>,
        cx: &mut Context<Self>,
    ) -> Self {
        let _subscriptions = [
            // Terminal names change under an open list.
            cx.observe(&terminal_list, |_, _, cx| cx.notify()),
            cx.observe(&density, |_, _, cx| cx.notify()),
            cx.observe_global::<FooterShown>(|this, cx| this.sync_shown(cx)),
            cx.observe(&machine, |this, machine, cx| {
                this.servers = machine.read(cx).servers.clone();
                cx.notify();
            }),
        ];
        Self {
            terminal_list,
            select_terminal,
            density,
            focus_handle: cx.focus_handle().tab_stop(true),
            popover_focus: cx.focus_handle(),
            scroll: ScrollHandle::new(),
            open: false,
            highlighted: (None, 0),
            column: 0,
            servers: machine.read(cx).servers.clone(),
            machine,
            show_others: preferences::servers_outside_oxide(&CoreGlobal::read(cx).storage),
            dialog: None,
            _subscriptions,
        }
    }

    /// Opens the list, from the command palette: in the item's popover, or in a dialog while the
    /// Footer is hidden.
    pub(super) fn show(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if footer_shown(cx) {
            // Closing the popover gives the focus back to what had it.
            self.focus_handle.focus(window, cx);
            self.set_open(true, cx);
            return;
        }
        self.set_open(false, cx);
        if self.dialog.is_some() {
            self.popover_focus.focus(window, cx);
            return;
        }
        let item = cx.entity();
        let id = window.open_dialog(cx, move |dialog, _, cx| {
            let closed = item.downgrade();
            dialog
                .title("Local servers")
                .w(px(360.0))
                .on_close(move |_, _, cx| {
                    let _updated = closed.update(cx, |this, cx| {
                        if this.dialog.take().is_some() {
                            this.machine.update(cx, |machine, cx| machine.release(cx));
                        }
                    });
                })
                .child(Self::list(&item, cx))
        });
        self.dialog = Some(id);
        self.machine.update(cx, |machine, cx| machine.hold(cx));
        self.popover_focus.focus(window, cx);
    }

    /// A hidden Footer closes the popover.
    fn sync_shown(&mut self, cx: &mut Context<Self>) {
        if !footer_shown(cx) {
            self.open = false;
            cx.notify();
        }
    }

    /// Closes the list's dialog, which no longer needs readings while the Footer is hidden.
    fn close_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(id) = self.dialog.take() {
            window.close_dialog_by_id(id, cx);
            self.machine.update(cx, |machine, cx| machine.release(cx));
        }
    }

    /// The Terminals that run something, in Core's order, as tab id, Core id and title, with
    /// what runs in each. A Terminal of Core the shell did not pass is left out.
    fn terminals<'a>(
        &'a self,
        cx: &'a App,
    ) -> impl Iterator<Item = (u32, u32, SharedString, &'a [LocalProgram])> + 'a {
        let known = self.terminal_list.read(cx);
        self.servers
            .iter()
            .flat_map(|servers| &servers.terminals)
            .filter_map(move |terminal| {
                let shown = known
                    .iter()
                    .find(|shown| shown.shell_id == Some(terminal.terminal_id))?;
                Some((
                    shown.tab_id,
                    terminal.terminal_id,
                    shown.title.clone(),
                    terminal.programs.as_slice(),
                ))
            })
    }

    /// The ports listening in Oxide's Terminals, which the item's badge counts.
    fn oxide_port_count(&self, cx: &App) -> usize {
        port_count(
            self.terminals(cx)
                .flat_map(|(_, _, _, programs)| programs.iter()),
        )
    }

    /// The list, section by section, then the switch for the servers started outside Oxide.
    fn lines(&self, cx: &App) -> Vec<Line> {
        let Some(servers) = &self.servers else {
            return Vec::new();
        };
        let mut lines = vec![Line::Section("footer-local-servers-in-oxide", "In Oxide")];
        for (tab_id, terminal_id, title, programs) in self.terminals(cx) {
            lines.push(Line::Terminal { tab_id, title });
            for program in programs {
                lines.extend(entries(program, Some((tab_id, terminal_id))));
            }
        }
        if lines.len() == 1 {
            lines.push(Line::Note("Nothing is running in your Terminals."));
        }
        if self.show_others {
            lines.push(Line::Section("footer-local-servers-other", "Outside Oxide"));
            if servers.others.is_empty() {
                lines.push(Line::Note("Nothing else is listening."));
            }
            for program in &servers.others {
                lines.extend(entries(program, None));
            }
        }
        lines.push(Line::Entry(Entry {
            key: OTHERS_KEY,
            name: "Show servers started outside Oxide".into(),
            in_oxide: false,
            actions: vec![Action::ShowOthers],
        }));
        lines
    }

    fn set_show_others(&mut self, show: bool, cx: &mut Context<Self>) {
        self.show_others = show;
        preferences::set_servers_outside_oxide(&CoreGlobal::read(cx).storage, show);
        cx.notify();
    }

    /// The index among `entries` of the highlighted one.
    fn highlighted_index(&self, entries: &[&Entry]) -> usize {
        let (key, index) = self.highlighted;
        entries
            .iter()
            .position(|entry| Some(entry.key) == key)
            .unwrap_or_else(|| index.min(entries.len().saturating_sub(1)))
    }

    fn set_open(&mut self, open: bool, cx: &mut Context<Self>) {
        self.open = open;
        self.highlighted = (None, 0);
        self.column = 0;
        cx.notify();
    }

    /// Asks before stopping a program, naming it and its Terminal.
    fn confirm_stop(
        &self,
        terminal_id: u32,
        pid: u32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(name) = self
            .servers
            .iter()
            .flat_map(|servers| &servers.terminals)
            .filter(|terminal| terminal.terminal_id == terminal_id)
            .flat_map(|terminal| &terminal.programs)
            .find(|program| program.pid == pid)
            .map(|program| program.name.clone())
        else {
            return;
        };
        let Some(terminal) = self
            .terminal_list
            .read(cx)
            .iter()
            .find(|shown| shown.shell_id == Some(terminal_id))
            .map(|shown| shown.title.clone())
        else {
            return;
        };
        // Windows has no interrupt to send, so the program's process tree ends.
        let effect = if cfg!(windows) {
            format!("It and the programs it started end. “{terminal}” stays open.")
        } else {
            format!("It is interrupted as Ctrl+C would, and “{terminal}” stays open.")
        };
        let item = cx.entity();
        let trigger = footer_shown(cx).then(|| self.focus_handle.clone());
        // After the list has closed. The prompt gives the focus back to what has it now: the
        // item's trigger, or while the Footer is hidden what had it before the list's dialog.
        window.defer(cx, move |window, cx| {
            if let Some(trigger) = &trigger {
                trigger.focus(window, cx);
            }
            window.open_alert_dialog(cx, move |alert, _, _| {
                let item = item.clone();
                let trigger = trigger.clone();
                let name_for_stop = name.clone();
                alert
                    .confirm()
                    .title(format!("Stop {name}?"))
                    .description(
                        div()
                            .id("footer-local-servers-stop-prompt")
                            .test_support()
                            .role(Role::Label)
                            .aria_label(SharedString::from(effect.clone()))
                            .child(effect.clone()),
                    )
                    .ok_text("Stop")
                    .ok_variant(ButtonVariant::Danger)
                    .on_ok(move |_, window, cx| {
                        let name = name_for_stop.clone();
                        item.update(cx, |_, cx| {
                            Self::stop(terminal_id, pid, name, window, cx);
                        });
                        // A confirmed prompt closes with a transition, during which the
                        // workspace would take the lost focus to the Terminal.
                        if let Some(trigger) = trigger.clone() {
                            window.defer(cx, move |window, cx| trigger.focus(window, cx));
                        }
                        true
                    })
            });
        });
    }

    fn stop(terminal_id: u32, pid: u32, name: String, window: &mut Window, cx: &mut Context<Self>) {
        run_core_in(
            window,
            cx,
            move |core| core.stop_program(terminal_id, pid),
            move |_, stopped, window, cx| {
                if let Err(error) = stopped {
                    window.push_notification(format!("Could not stop {name}: {error}"), cx);
                }
            },
        )
        .detach();
    }

    fn run(&mut self, action: Action, window: &mut Window, cx: &mut Context<Self>) {
        // The switch keeps the list open.
        if let Action::ShowOthers = action {
            self.set_show_others(!self.show_others, cx);
            return;
        }
        // Read before the list is closed, which forgets the last reading.
        if let Action::Stop(terminal_id, pid) = action {
            self.confirm_stop(terminal_id, pid, window, cx);
        }
        self.set_open(false, cx);
        self.close_dialog(window, cx);
        match action {
            Action::Stop(..) | Action::ShowOthers => {}
            Action::Open(port) => CoreGlobal::read(cx).core.open_local_server(port),
            Action::Copy(port) => {
                cx.write_to_clipboard(ClipboardItem::new_string(local_server_url(port)));
            }
            Action::GoToTerminal(tab_id) => {
                let select = Rc::clone(&self.select_terminal);
                // After a closing dialog has given its focus back.
                window.defer(cx, move |window, cx| select(tab_id, window, cx));
            }
        }
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.on_key(event.keystroke.key.as_str(), window, cx);
    }

    fn on_key(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        let lines = self.lines(cx);
        let entries: Vec<&Entry> = lines
            .iter()
            .filter_map(|line| match line {
                Line::Entry(entry) => Some(entry),
                _ => None,
            })
            .collect();
        let index = self.highlighted_index(&entries);
        let Some(entry) = entries.get(index) else {
            return;
        };
        let column = self.column.min(entry.actions.len().saturating_sub(1));
        match key {
            "up" | "down" => {
                let delta = if key == "up" { -1 } else { 1 };
                if let Some(next) = step_list_index(index, entries.len(), delta) {
                    self.highlighted = (Some(entries[next].key), next);
                    // The switch sits below the scrolling list.
                    if let Some(line) = lines.iter().position(|line| {
                        matches!(line, Line::Entry(entry)
                            if entry.key == entries[next].key && entry.key != OTHERS_KEY)
                    }) {
                        self.scroll.scroll_to_item(line);
                    }
                }
            }
            "left" | "right" => {
                let delta = if key == "left" { -1 } else { 1 };
                if let Some(next) = step_list_index(column, entry.actions.len(), delta) {
                    self.column = next;
                }
            }
            "enter" | "space" => {
                if let Some(&action) = entry.actions.get(column) {
                    self.run(action, window, cx);
                }
            }
            _ => return,
        }
        cx.notify();
        cx.stop_propagation();
    }

    /// The list itself, in the popover or the dialog: the sections, then the switch for the
    /// servers started outside Oxide.
    fn list(item: &Entity<Self>, cx: &App) -> impl IntoElement + use<> {
        let this = item.read(cx);
        let scroll = this.scroll.clone();
        let popover_focus = this.popover_focus.clone();
        let mut lines = this.lines(cx);
        let switch = match lines.last() {
            Some(Line::Entry(entry)) if entry.key == OTHERS_KEY => lines.pop(),
            _ => None,
        };
        let entries: Vec<&Entry> = lines
            .iter()
            .chain(switch.as_ref())
            .filter_map(|line| match line {
                Line::Entry(entry) => Some(entry),
                _ => None,
            })
            .collect();
        let highlighted = entries
            .get(this.highlighted_index(&entries))
            .map(|entry| (entry.key, this.column.min(entry.actions.len() - 1)));
        let others = this
            .servers
            .as_ref()
            .map_or(0, |servers| port_count(&servers.others));
        let show_others = this.show_others;
        let palette = OxideTheme::read(cx).palette;
        let keys = item.clone();
        let confirm = item.clone();
        let toggle = item.clone();
        v_flex()
            .id("footer-local-servers-list")
            .test_support()
            .track_focus(&popover_focus)
            .w_full()
            .text_size(px(panel::ROW_TEXT))
            .on_key_down(move |event, window, cx| {
                keys.update(cx, |this, cx| this.on_key_down(event, window, cx));
            })
            // In a dialog, Enter arrives as its Confirm action and would only close it.
            .on_action(move |_: &Confirm, window, cx| {
                confirm.update(cx, |this, cx| this.on_key("enter", window, cx));
            })
            .child(
                v_flex()
                    .id("footer-local-servers-lines")
                    .track_scroll(&scroll)
                    .overflow_y_scroll()
                    .max_h(px(340.0))
                    .w_full()
                    .p_1()
                    .when(this.servers.is_none(), |list| {
                        list.child(
                            div()
                                .px_2()
                                .py_1()
                                .text_color(palette.text_muted)
                                .child("Reading ports…"),
                        )
                    })
                    .children(lines.iter().map(|line| {
                        match line {
                            Line::Section(id, title) => panel::section(title, cx)
                                .id(*id)
                                .test_support()
                                .into_any_element(),
                            Line::Terminal { tab_id, title } => h_flex()
                                .id(SharedString::from(format!(
                                    "footer-local-servers-terminal-{tab_id}"
                                )))
                                .test_support()
                                .flex_none()
                                .w_full()
                                .px_2()
                                .pt_1p5()
                                .pb_1()
                                .gap_1p5()
                                .items_center()
                                .text_size(px(panel::DETAIL_TEXT))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(palette.text)
                                .child(
                                    Icon::new(LucideIcon::SquareTerminal)
                                        .xsmall()
                                        .text_color(palette.text_muted),
                                )
                                .child(div().min_w_0().truncate().child(title.clone()))
                                .into_any_element(),
                            Line::Entry(entry) => Self::render_entry(
                                entry,
                                highlighted
                                    .and_then(|(key, column)| (key == entry.key).then_some(column)),
                                item,
                                cx,
                            ),
                            Line::Note(text) => div()
                                .px_2()
                                .py_1()
                                .text_size(px(panel::DETAIL_TEXT))
                                .text_color(palette.text_muted)
                                .child(*text)
                                .into_any_element(),
                        }
                    })),
            )
            .children(switch.map(|_| {
                let on = highlighted.is_some_and(|(key, _)| key == OTHERS_KEY);
                let band = panel::footer_band(cx);
                panel::highlight(band, on, cx)
                    .id("footer-local-servers-others")
                    .test_support()
                    .role(Role::Switch)
                    .aria_label(SharedString::from(if show_others {
                        "Showing servers started outside Oxide"
                    } else {
                        "Show servers started outside Oxide"
                    }))
                    .cursor_pointer()
                    .on_click(move |_, window, cx| {
                        toggle.update(cx, |this, cx| this.run(Action::ShowOthers, window, cx));
                    })
                    .child(
                        Switch::new("footer-local-servers-others-switch")
                            .checked(show_others)
                            .tab_stop(false)
                            .small(),
                    )
                    .child(
                        div()
                            .flex_1()
                            .text_color(palette.text)
                            .child("Show servers started outside Oxide"),
                    )
                    .child(
                        div()
                            .px_1p5()
                            .rounded(px(4.0))
                            .bg(palette.element)
                            .font_family(cx.theme().mono_font_family.clone())
                            .child(others.to_string()),
                    )
            }))
    }

    fn render_entry(
        entry: &Entry,
        highlighted: Option<usize>,
        item: &Entity<Self>,
        cx: &App,
    ) -> AnyElement {
        let palette = OxideTheme::read(cx).palette;
        let (pid, port) = entry.key;
        let id = match port {
            Some(port) => format!("footer-local-server-{pid}-{port}"),
            None => format!("footer-local-server-{pid}"),
        };
        let label = match port {
            Some(port) => format!("{}, port {port}", entry.name),
            None => entry.name.to_string(),
        };
        let row = h_flex()
            .flex_none()
            .w_full()
            .min_h(px(28.0))
            .px_2()
            .gap_2()
            .items_center();
        panel::highlight(row, false, cx)
            .when(highlighted.is_some(), |row| row.bg(palette.element_hover))
            .id(SharedString::from(id.clone()))
            .test_support()
            .role(Role::ListItem)
            .aria_label(SharedString::from(label))
            .child(panel::port_chip(port, entry.in_oxide, cx))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(palette.text)
                    .child(entry.name.clone()),
            )
            .child(
                h_flex()
                    .flex_none()
                    .children(entry.actions.iter().enumerate().map(|(column, &action)| {
                        let (suffix, name, icon) = action.parts();
                        let item = item.clone();
                        div()
                            .rounded(px(6.0))
                            .border_1()
                            .border_color(if highlighted == Some(column) {
                                palette.focus_ring
                            } else {
                                gpui_kit::transparent_black()
                            })
                            .child(
                                Button::new(SharedString::from(format!("{id}-{suffix}")))
                                    .ghost()
                                    .xsmall()
                                    .tab_stop(false)
                                    .icon(icon)
                                    .tooltip(name)
                                    .accessibility_label(name)
                                    .on_click(move |_, window, cx| {
                                        item.update(cx, |this, cx| this.run(action, window, cx));
                                    }),
                            )
                    })),
            )
            .into_any_element()
    }
}

impl Render for LocalServersItem {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let count = self.oxide_port_count(cx);
        let description = match count {
            0 => "Local servers: no port listening in Oxide".to_string(),
            1 => "Local servers: 1 port listening in Oxide".to_string(),
            _ => format!("Local servers: {count} ports listening in Oxide"),
        };
        let status = match count {
            0 => "Nothing listening in Oxide".to_string(),
            1 => "1 port listening in Oxide".to_string(),
            _ => format!("{count} ports listening in Oxide"),
        };
        let muted = OxideTheme::read(cx).palette.text_muted;
        let icon = Icon::new(LucideIcon::RadioTower)
            .when(count == 0, |icon| icon.text_color(muted.opacity(0.5)));
        let item = cx.entity();
        let toggled = item.clone();
        let density = *self.density.read(cx);
        let scale_x = density.scale_x();
        let palette = OxideTheme::read(cx).palette;
        let font = gpui_kit::Font {
            family: cx.theme().font_family.clone(),
            ..Default::default()
        };

        Popover::new("footer-local-servers-popover")
            .anchor(Anchor::BottomLeft)
            .track_focus(&self.popover_focus)
            .open(self.open)
            .on_open_change(move |open, _, cx| {
                toggled.update(cx, |this, cx| this.set_open(*open, cx));
            })
            .w(px(360.0))
            .p_1()
            .trigger(
                Button::new("footer-local-servers")
                    .ghost()
                    .xsmall()
                    .when(density.compact_padding(), |button| button.px_1())
                    .icon(icon)
                    .when(count > 0, |button| {
                        button.child(crate::condensed_text::CondensedText::new(
                            count.to_string(),
                            font,
                            px(12.0),
                            palette.text_muted.into(),
                            scale_x,
                        ))
                    })
                    .tooltip("Local servers")
                    .accessibility_label(description)
                    .track_focus(&self.focus_handle),
            )
            .content(move |_, _, cx| {
                v_flex()
                    .w_full()
                    .child(panel::header(
                        panel::icon_tile(LucideIcon::RadioTower, count > 0, cx),
                        "Local servers",
                        status.clone(),
                        None,
                        cx,
                    ))
                    .child(panel::divider(cx))
                    .child(Self::list(&item, cx))
            })
    }
}
