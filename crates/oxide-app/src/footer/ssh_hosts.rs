//! The Footer's SSH hosts item: the hosts of `~/.ssh/config`, read-only, and those added in
//! Oxide, in the list that connects to one, adds, edits and deletes.

use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui_kit::component::button::{Button, ButtonVariant, ButtonVariants as _};
use gpui_kit::component::dialog::{Confirm, DialogButtonProps, DialogId};
use gpui_kit::component::popover::Popover;
use gpui_kit::component::{Sizable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    Anchor, App, AppContext as _, AsyncApp, Context, Entity, FocusHandle, Focusable,
    InteractiveElement as _, IntoElement, KeyDownEvent, ParentElement as _, Render, Role,
    ScrollHandle, SharedString, StatefulInteractiveElement as _, Styled as _, Subscription, Task,
    TestSupportExt as _, Window, div, px,
};
use oxide_core::SshHost;

use super::ssh_host_form::{self, FormEvent};
use super::{FooterShown, footer_shown};
use crate::assets::LucideIcon;
use crate::bridge::{CoreGlobal, run_core_in};
use crate::shared::step_list_index;
use crate::theme::OxideTheme;

/// How long after one reading of the SSH config the next one starts.
const REFRESH: Duration = Duration::from_secs(5);

/// Where a host comes from, as its row says.
const SSH_CONFIG: &str = "SSH config";
const OXIDE: &str = "Oxide";

/// A host to connect to, by the list it is in.
pub(crate) enum SshHostRef {
    Config(String),
    Oxide(String),
}

/// What the item calls to connect to a host.
pub(super) type ConnectHost = Rc<dyn Fn(SshHostRef, &mut Window, &mut App)>;

/// What the list asks of its item.
enum ListAction {
    Connect(SshHostRef),
    Add,
    Edit(SshHost),
    Delete(String),
}

type ListHandler = Rc<dyn Fn(ListAction, &mut Window, &mut App)>;

/// What can be done with a row of an Oxide host, from left to right; a config host only connects.
#[derive(Clone, Copy)]
enum Column {
    Connect,
    Edit,
    Delete,
}

const COLUMNS: [Column; 3] = [Column::Connect, Column::Edit, Column::Delete];

#[derive(Default, PartialEq, Eq)]
struct Hosts {
    /// The aliases of `~/.ssh/config`.
    config: Vec<String>,
    /// The hosts added in Oxide.
    oxide: Vec<SshHost>,
    /// Why the hosts added in Oxide could not be read.
    error: Option<String>,
}

impl Hosts {
    fn len(&self) -> usize {
        self.config.len() + self.oxide.len()
    }
}

/// The list of hosts, shown in the item's popover, or in a dialog while the Footer is hidden.
/// *Add host…* is its last row.
struct HostList {
    hosts: Hosts,
    highlighted: usize,
    column: usize,
    focus_handle: FocusHandle,
    scroll: ScrollHandle,
    on_action: ListHandler,
}

impl HostList {
    fn on_key(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        let row = self.highlighted.min(self.hosts.len());
        match key {
            "up" | "down" => {
                let delta = if key == "up" { -1 } else { 1 };
                if let Some(next) = step_list_index(row, self.hosts.len() + 1, delta) {
                    self.highlighted = next;
                    self.scroll.scroll_to_item(next);
                }
            }
            "left" | "right" => {
                let delta = if key == "left" { -1 } else { 1 };
                let oxide_row = row >= self.hosts.config.len() && row < self.hosts.len();
                let columns = if oxide_row { COLUMNS.len() } else { 1 };
                if let Some(next) = step_list_index(self.column, columns, delta) {
                    self.column = next;
                }
            }
            "enter" | "space" => self.run(row, self.column, window, cx),
            _ => return,
        }
        cx.notify();
        cx.stop_propagation();
    }

    /// Runs what `column` of `row` does.
    fn run(&self, row: usize, column: usize, window: &mut Window, cx: &mut Context<Self>) {
        let action = if let Some(alias) = self.hosts.config.get(row) {
            ListAction::Connect(SshHostRef::Config(alias.clone()))
        } else if let Some(host) = self.hosts.oxide.get(row - self.hosts.config.len()) {
            match COLUMNS.get(column).copied().unwrap_or(Column::Connect) {
                Column::Connect => ListAction::Connect(SshHostRef::Oxide(host.alias.clone())),
                Column::Edit => ListAction::Edit(host.clone()),
                Column::Delete => ListAction::Delete(host.alias.clone()),
            }
        } else {
            ListAction::Add
        };
        let on_action = Rc::clone(&self.on_action);
        // Deferred: the action closes what holds this list.
        window.defer(cx, move |window, cx| on_action(action, window, cx));
    }

    /// A row of the list, without what it holds.
    fn row(
        &self,
        id: String,
        label: String,
        index: usize,
        cx: &mut Context<Self>,
    ) -> gpui_kit::Stateful<gpui_kit::Div> {
        let palette = OxideTheme::read(cx).palette;
        let highlighted = index == self.highlighted.min(self.hosts.len());
        h_flex()
            .id(SharedString::from(id))
            .role(Role::ListItem)
            .aria_label(SharedString::from(label))
            .flex_none()
            .w_full()
            .min_h(px(28.0))
            .px_2()
            .gap_2()
            .items_center()
            .rounded(px(6.0))
            .border_1()
            .border_color(if highlighted && self.column == 0 {
                palette.focus_ring
            } else {
                gpui_kit::transparent_black()
            })
            .when(highlighted, |row| row.bg(palette.element_hover))
            .cursor_pointer()
            .hover(|style| style.bg(palette.element_hover))
            .active(|style| style.bg(palette.element_active))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.run(index, 0, window, cx);
            }))
    }

    /// The Edit or Delete button of the Oxide host in the row `index`.
    fn row_button(
        &self,
        id: String,
        name: String,
        icon: LucideIcon,
        index: usize,
        column: usize,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let palette = OxideTheme::read(cx).palette;
        let highlighted = index == self.highlighted && column == self.column;
        div()
            .flex_none()
            .rounded(px(6.0))
            .border_1()
            .border_color(if highlighted {
                palette.focus_ring
            } else {
                gpui_kit::transparent_black()
            })
            .child(
                Button::new(SharedString::from(id))
                    .ghost()
                    .xsmall()
                    // The arrow keys reach it, as they reach the rows.
                    .tab_stop(false)
                    .icon(icon)
                    .tooltip(name.clone())
                    .accessibility_label(name)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        // Not a click on the row, which connects.
                        cx.stop_propagation();
                        this.run(index, column, window, cx);
                    })),
            )
    }
}

impl Render for HostList {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = OxideTheme::read(cx).palette;
        let source = |source: &'static str| {
            div()
                .flex_none()
                .text_color(palette.text_muted)
                .child(source)
        };
        let name = |name: &str| div().flex_1().min_w_0().truncate().child(name.to_owned());
        let mut rows = Vec::new();
        for (index, alias) in self.hosts.config.iter().enumerate() {
            let id = format!("footer-ssh-host-{alias}");
            rows.push(
                self.row(id, format!("{alias}, {SSH_CONFIG}"), index, cx)
                    .test_support()
                    .child(name(alias))
                    .child(source(SSH_CONFIG))
                    .into_any_element(),
            );
        }
        for (offset, host) in self.hosts.oxide.iter().enumerate() {
            let index = self.hosts.config.len() + offset;
            let alias = &host.alias;
            let id = format!("footer-ssh-oxide-host-{alias}");
            let edit = self.row_button(
                format!("{id}-edit"),
                format!("Edit “{alias}”"),
                LucideIcon::Pencil,
                index,
                1,
                cx,
            );
            let delete = self.row_button(
                format!("{id}-delete"),
                format!("Delete “{alias}”"),
                LucideIcon::Trash,
                index,
                2,
                cx,
            );
            rows.push(
                self.row(id, format!("{alias}, {OXIDE}"), index, cx)
                    .test_support()
                    .child(name(alias))
                    .child(source(OXIDE))
                    .child(h_flex().flex_none().child(edit).child(delete))
                    .into_any_element(),
            );
        }
        rows.push(
            self.row(
                "footer-ssh-add-host".into(),
                "Add host…".into(),
                self.hosts.len(),
                cx,
            )
            .test_support()
            .child("Add host…")
            .into_any_element(),
        );
        let note = self
            .hosts
            .error
            .clone()
            .or_else(|| (self.hosts.len() == 0).then(|| "No SSH hosts yet.".to_owned()));

        v_flex()
            .id("footer-ssh-host-list")
            .test_support()
            .track_focus(&self.focus_handle)
            .track_scroll(&self.scroll)
            .overflow_y_scroll()
            .max_h(px(320.0))
            .w_full()
            .text_size(px(12.0))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                this.on_key(event.keystroke.key.as_str(), window, cx);
            }))
            // In a dialog, Enter arrives as its Confirm action and would only close it.
            .on_action(cx.listener(|this, _: &Confirm, window, cx| {
                this.on_key("enter", window, cx);
            }))
            .children(rows)
            .children(note.map(|note| {
                div()
                    .px_2()
                    .py_1()
                    .text_color(palette.text_muted)
                    .child(note)
            }))
    }
}

pub(super) struct SshHostsItem {
    list: Entity<HostList>,
    focus_handle: FocusHandle,
    connect: ConnectHost,
    open: bool,
    /// The dialog that holds the list while the Footer is hidden.
    dialog: Option<DialogId>,
    /// Reads while the Footer is shown; dropping it stops the reads.
    reading: Option<Task<()>>,
    _subscriptions: [Subscription; 2],
}

impl Focusable for SshHostsItem {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl SshHostsItem {
    pub(super) fn new(connect: ConnectHost, cx: &mut Context<Self>) -> Self {
        let list = {
            let item = cx.entity().downgrade();
            cx.new(|cx| HostList {
                hosts: Hosts::default(),
                highlighted: 0,
                column: 0,
                focus_handle: cx.focus_handle(),
                scroll: ScrollHandle::new(),
                on_action: Rc::new(move |action, window, cx| {
                    let _updated = item.update(cx, |item, cx| item.run(action, window, cx));
                }),
            })
        };
        let _subscriptions = [
            // The count follows the list.
            cx.observe(&list, |_, _, cx| cx.notify()),
            cx.observe_global::<FooterShown>(|this, cx| this.sync_reading(cx)),
        ];
        let mut item = Self {
            list,
            focus_handle: cx.focus_handle().tab_stop(true),
            connect,
            open: false,
            dialog: None,
            reading: None,
            _subscriptions,
        };
        item.sync_reading(cx);
        item
    }

    fn run(&mut self, action: ListAction, window: &mut Window, cx: &mut Context<Self>) {
        self.close_list(window, cx);
        match action {
            ListAction::Connect(host) => (self.connect)(host, window, cx),
            ListAction::Add => self.open_form(None, window, cx),
            ListAction::Edit(host) => self.open_form(Some(&host), window, cx),
            ListAction::Delete(alias) => Self::confirm_delete(alias, window, cx),
        }
    }

    /// Closes the popover or the dialog that holds the list. A dialog opened next gives the focus
    /// back to the item when it closes.
    fn close_list(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(id) = self.dialog.take() {
            window.close_dialog_by_id(id, cx);
        }
        self.set_open(false, cx);
        if footer_shown(cx) {
            self.focus_handle.focus(window, cx);
        }
    }

    /// Opens the form that adds a host, or edits `host`.
    pub(super) fn open_form(
        &mut self,
        host: Option<&SshHost>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let item = cx.entity().downgrade();
        ssh_host_form::open(
            host,
            move |event, window, cx| {
                let _updated = item.update(cx, |this, cx| match event {
                    FormEvent::Saved => this.read_once(cx).detach(),
                    FormEvent::Connect(alias) => {
                        (this.connect)(SshHostRef::Oxide(alias), window, cx);
                    }
                });
            },
            window,
            cx,
        );
    }

    fn confirm_delete(alias: String, window: &mut Window, cx: &mut Context<Self>) {
        let item = cx.entity().downgrade();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let item = item.clone();
            let alias = alias.clone();
            alert
                .title(format!("Delete “{alias}”?"))
                .description("Oxide forgets this host. Nothing under ~/.ssh changes.")
                .button_props(
                    DialogButtonProps::default()
                        .ok_text("Delete")
                        .ok_variant(ButtonVariant::Danger)
                        .show_cancel(true),
                )
                .on_ok(move |_, window, cx| {
                    let _updated =
                        item.update(cx, |this, cx| this.delete(alias.clone(), window, cx));
                    true
                })
        });
    }

    fn delete(&mut self, alias: String, window: &mut Window, cx: &mut Context<Self>) {
        run_core_in(
            window,
            cx,
            move |core| core.delete_ssh_host(&alias),
            |this: &mut Self, deleted, window, cx| match deleted {
                Ok(()) => this.read_once(cx).detach(),
                Err(error) => window.push_notification(error.to_string(), cx),
            },
        )
        .detach();
    }

    /// Opens the list, from the command palette: in the item's popover, or in a dialog while the
    /// Footer is hidden.
    pub(super) fn open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if footer_shown(cx) {
            self.set_open(true, cx);
            return;
        }
        self.reset_list(cx);
        self.read_once(cx).detach();
        let list = self.list.clone();
        let id = window.open_dialog(cx, move |dialog, _, _| {
            dialog
                .title("Connect to SSH host")
                .w(px(360.0))
                .child(list.clone())
        });
        self.dialog = Some(id);
        self.list.read(cx).focus_handle.clone().focus(window, cx);
    }

    fn set_open(&mut self, open: bool, cx: &mut Context<Self>) {
        self.open = open;
        if open {
            self.reset_list(cx);
            // Shows what the files hold now.
            self.reading = None;
            self.sync_reading(cx);
        }
        cx.notify();
    }

    fn reset_list(&self, cx: &mut Context<Self>) {
        self.list.update(cx, |list, cx| {
            list.highlighted = 0;
            list.column = 0;
            list.scroll.scroll_to_item(0);
            cx.notify();
        });
    }

    fn read_once(&self, cx: &mut Context<Self>) -> Task<()> {
        let core = Arc::clone(&CoreGlobal::read(cx).core);
        let list = self.list.clone();
        cx.spawn(async move |_, cx: &mut AsyncApp| {
            let hosts = cx
                .background_executor()
                .spawn(async move {
                    let config = core.ssh_hosts();
                    match core.oxide_ssh_hosts() {
                        Ok(oxide) => Hosts {
                            config,
                            oxide,
                            error: None,
                        },
                        Err(error) => Hosts {
                            config,
                            oxide: Vec::new(),
                            error: Some(error.to_string()),
                        },
                    }
                })
                .await;
            list.update(cx, |list, cx| {
                if list.hosts != hosts {
                    list.hosts = hosts;
                    cx.notify();
                }
            });
        })
    }

    fn sync_reading(&mut self, cx: &mut Context<Self>) {
        if !footer_shown(cx) {
            self.reading = None;
            self.open = false;
            cx.notify();
        } else if self.reading.is_none() {
            self.reading = Some(cx.spawn(async move |this, cx: &mut AsyncApp| {
                loop {
                    let Ok(read) = this.update(cx, |this, cx| this.read_once(cx)) else {
                        break;
                    };
                    read.await;
                    cx.background_executor().timer(REFRESH).await;
                }
            }));
        }
    }
}

impl Render for SshHostsItem {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let count = self.list.read(cx).hosts.len().to_string();
        let list_focus = self.list.read(cx).focus_handle.clone();
        let list = self.list.clone();
        let item = cx.entity();

        Popover::new("footer-ssh-hosts-popover")
            .anchor(Anchor::BottomRight)
            .track_focus(&list_focus)
            .open(self.open)
            .on_open_change(move |open, _, cx| {
                item.update(cx, |this, cx| this.set_open(*open, cx));
            })
            .w(px(260.0))
            .p_1()
            .trigger(
                Button::new("footer-ssh-hosts")
                    .ghost()
                    .xsmall()
                    .icon(LucideIcon::Server)
                    .label(count)
                    .tooltip("SSH hosts")
                    .track_focus(&self.focus_handle),
            )
            .content(move |_, _, _| list.clone())
    }
}
