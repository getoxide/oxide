//! The Footer's SSH hosts item: the hosts of `~/.ssh/config`, read-only, and those added in
//! Oxide, in the list that connects to one, adds, edits and deletes.

use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui_kit::component::button::{Button, ButtonVariant, ButtonVariants as _};
use gpui_kit::component::dialog::{Confirm, DialogButtonProps, DialogId};
use gpui_kit::component::popover::Popover;
use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    Anchor, AnyElement, App, AppContext as _, AsyncApp, Context, Entity, FocusHandle, Focusable,
    FontWeight, InteractiveElement as _, IntoElement, KeyDownEvent, ParentElement as _, Render,
    Role, ScrollHandle, SharedString, StatefulInteractiveElement as _, Styled as _, Subscription,
    Task, TestSupportExt as _, Window, div, px,
};
use oxide_core::{SshAuthMode, SshConfigHost, SshHost};

use super::panel;
use super::ssh_host_form::{self, FormEvent};
use oxide_ui::assets::LucideIcon;
use oxide_ui::bridge::{CoreGlobal, run_core_in};
use oxide_ui::preferences::{FooterShown, footer_shown};
use oxide_ui::theme::OxideTheme;
use oxide_ui::widgets::step_list_index;

/// How long after one reading of the SSH config the next one starts.
const REFRESH: Duration = Duration::from_secs(5);

/// Where a host comes from, as its row says.
const SSH_CONFIG: &str = "SSH config";
const OXIDE: &str = "Oxide";

/// A host to connect to, by the list it is in.
pub enum SshHostRef {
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
    /// The parsed entries of `~/.ssh/config`.
    config: Vec<SshConfigHost>,
    /// The hosts added in Oxide.
    oxide: Vec<SshHost>,
    /// Aliases of currently connected SSH hosts.
    connected: Vec<String>,
    /// Why the hosts added in Oxide could not be read.
    error: Option<String>,
}

impl Hosts {
    fn len(&self) -> usize {
        self.config.len() + self.oxide.len()
    }
}

/// A row of the list of hosts, as the filter lets it through.
#[derive(Clone)]
enum Row {
    Config(SshConfigHost),
    Oxide(SshHost),
    /// *Add host…*, always last and never filtered out.
    Add,
}

/// The list of hosts, shown in the item's popover, or in a dialog while the Footer is hidden.
/// Typing filters it; *Add host…* is its last row.
struct HostList {
    hosts: Hosts,
    /// What was typed to filter the list.
    query: String,
    highlighted: usize,
    column: usize,
    focus_handle: FocusHandle,
    scroll: ScrollHandle,
    on_action: ListHandler,
}

/// `host` as `ssh` would reach it: `user@address:port`, the port left out when it is 22.
fn host_address(host: &SshHost) -> String {
    let user = host
        .user
        .as_ref()
        .map_or_else(String::new, |user| format!("{user}@"));
    if host.port == 22 {
        format!("{user}{}", host.address)
    } else {
        format!("{user}{}:{}", host.address, host.port)
    }
}

fn config_host_detail(host: &SshConfigHost) -> String {
    let mut parts = Vec::new();
    let endpoint = match (&host.user, &host.hostname, host.port) {
        (Some(user), Some(hostname), Some(port)) if port != 22 => {
            format!("{user}@{hostname}:{port}")
        }
        (Some(user), Some(hostname), _) => format!("{user}@{hostname}"),
        (None, Some(hostname), Some(port)) if port != 22 => format!("{hostname}:{port}"),
        (None, Some(hostname), _) => hostname.clone(),
        _ => format!("ssh {}", host.alias),
    };
    parts.push(endpoint);
    if let Some(jump) = &host.proxy_jump {
        parts.push(format!("via {jump}"));
    }
    if let Some(key) = &host.identity_file {
        parts.push(format!("key {key}"));
    }
    parts.join(" · ")
}

fn oxide_host_detail(host: &SshHost) -> String {
    let mut parts = vec![host_address(host)];
    let auth = match host.auth_mode {
        SshAuthMode::Agent => "Agent",
        SshAuthMode::KeyFile => "Key",
        SshAuthMode::Password => "Password",
    };
    parts.push(auth.to_owned());
    if let Some(jump) = &host.jump_host {
        parts.push(format!("via {jump}"));
    }
    parts.join(" · ")
}

impl HostList {
    /// The hosts the filter lets through, config hosts first, then *Add host…*.
    fn rows(&self) -> Vec<Row> {
        let query = self.query.to_lowercase();
        let matches = |text: &str| text.to_lowercase().contains(&query);
        let config = self
            .hosts
            .config
            .iter()
            .filter(|host| {
                matches(&host.alias)
                    || host.hostname.as_deref().is_some_and(&matches)
                    || host.user.as_deref().is_some_and(&matches)
                    || host.proxy_jump.as_deref().is_some_and(&matches)
            })
            .cloned()
            .map(Row::Config);
        let oxide = self
            .hosts
            .oxide
            .iter()
            .filter(|host| {
                matches(&host.alias)
                    || matches(&host_address(host))
                    || host.jump_host.as_deref().is_some_and(&matches)
            })
            .cloned()
            .map(Row::Oxide);
        config.chain(oxide).chain([Row::Add]).collect()
    }

    /// Where `row` sits among the scrolling list's children, after the section labels.
    fn child_index(rows: &[Row], row: usize) -> usize {
        let config = rows.iter().filter(|r| matches!(r, Row::Config(_))).count();
        let labels = match rows.get(row) {
            Some(Row::Config(_)) => 1,
            Some(Row::Oxide(_)) => 1 + usize::from(config > 0),
            _ => 0,
        };
        row + labels
    }

    fn on_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = event.keystroke.key.as_str();
        let rows = self.rows();
        let row = self.highlighted.min(rows.len() - 1);
        match key {
            "up" | "down" => {
                let delta = if key == "up" { -1 } else { 1 };
                if let Some(next) = step_list_index(row, rows.len(), delta) {
                    self.highlighted = next;
                    self.column = 0;
                    if !matches!(rows[next], Row::Add) {
                        self.scroll.scroll_to_item(Self::child_index(&rows, next));
                    }
                }
            }
            "left" | "right" => {
                let delta = if key == "left" { -1 } else { 1 };
                let columns = if matches!(rows[row], Row::Oxide(_)) {
                    COLUMNS.len()
                } else {
                    1
                };
                if let Some(next) = step_list_index(self.column, columns, delta) {
                    self.column = next;
                }
            }
            "enter" | "space" => self.run(&rows[row], self.column, window, cx),
            "backspace" if !self.query.is_empty() => {
                self.query.pop();
                self.highlighted = 0;
                self.column = 0;
            }
            _ => {
                let modifiers = &event.keystroke.modifiers;
                let typed = event
                    .keystroke
                    .key_char
                    .as_deref()
                    .filter(|_| !modifiers.control && !modifiers.platform && !modifiers.alt)
                    .filter(|text| !text.is_empty() && !text.chars().any(char::is_control));
                let Some(text) = typed else {
                    return;
                };
                self.query.push_str(text);
                self.highlighted = 0;
                self.column = 0;
            }
        }
        cx.notify();
        cx.stop_propagation();
    }

    /// Runs what `column` of `row` does.
    fn run(&self, row: &Row, column: usize, window: &mut Window, cx: &mut Context<Self>) {
        let action = match row {
            Row::Config(host) => ListAction::Connect(SshHostRef::Config(host.alias.clone())),
            Row::Oxide(host) => match COLUMNS.get(column).copied().unwrap_or(Column::Connect) {
                Column::Connect => ListAction::Connect(SshHostRef::Oxide(host.alias.clone())),
                Column::Edit => ListAction::Edit(host.clone()),
                Column::Delete => ListAction::Delete(host.alias.clone()),
            },
            Row::Add => ListAction::Add,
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
        row: Row,
        index: usize,
        cx: &mut Context<Self>,
    ) -> gpui_kit::Stateful<gpui_kit::Div> {
        let palette = OxideTheme::read(cx).palette;
        let highlighted = index == self.highlighted;
        let line = h_flex()
            .flex_none()
            .w_full()
            .min_h(px(32.0))
            .px_2()
            .gap_2()
            .items_center();
        panel::highlight(line, highlighted && self.column == 0, cx)
            .when(highlighted, |line| line.bg(palette.element_hover))
            .id(SharedString::from(id))
            .role(Role::ListItem)
            .aria_label(SharedString::from(label))
            .cursor_pointer()
            .hover(|style| style.bg(palette.element_hover))
            .active(|style| style.bg(palette.element_active))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.run(&row, 0, window, cx);
            }))
    }

    /// A host's initial in a small tile, then its alias over how it is reached.
    fn identity(alias: &str, detail: String, cx: &App) -> [AnyElement; 2] {
        let palette = OxideTheme::read(cx).palette;
        let initial = alias
            .chars()
            .next()
            .map(|c| c.to_uppercase().to_string())
            .unwrap_or_default();
        [
            div()
                .flex_none()
                .size(px(22.0))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(5.0))
                .bg(palette.tint(palette.accent, 0.14))
                .text_color(palette.text_accent)
                .text_size(px(panel::DETAIL_TEXT))
                .font_weight(FontWeight::SEMIBOLD)
                .child(initial)
                .into_any_element(),
            v_flex()
                .flex_1()
                .min_w_0()
                .child(
                    div()
                        .truncate()
                        .text_color(palette.text_bright)
                        .child(alias.to_owned()),
                )
                .child(
                    div()
                        .truncate()
                        .font_family(cx.theme().mono_font_family.clone())
                        .text_size(px(10.5))
                        .text_color(palette.text_muted)
                        .child(detail),
                )
                .into_any_element(),
        ]
    }

    /// The Edit (`column` 1) or Delete (2) button of the Oxide host in the row `index`.
    fn row_button(
        &self,
        id: &str,
        row: Row,
        index: usize,
        column: usize,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let palette = OxideTheme::read(cx).palette;
        let alias = match &row {
            Row::Oxide(host) => host.alias.as_str(),
            _ => "",
        };
        let (suffix, name, icon) = if column == 1 {
            ("edit", format!("Edit “{alias}”"), LucideIcon::Pencil)
        } else {
            ("delete", format!("Delete “{alias}”"), LucideIcon::Trash)
        };
        let id = format!("{id}-{suffix}");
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
                        this.run(&row, column, window, cx);
                    })),
            )
    }
}

impl Render for HostList {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = OxideTheme::read(cx).palette;
        let rows = self.rows();
        self.highlighted = self.highlighted.min(rows.len() - 1);
        let mut lines = Vec::new();
        let mut add = None;
        for (index, row) in rows.iter().enumerate() {
            match row {
                Row::Config(host) => {
                    if index == 0 {
                        lines.push(panel::section(SSH_CONFIG, cx).into_any_element());
                    }
                    let alias = &host.alias;
                    let id = format!("footer-ssh-host-{alias}");
                    lines.push(
                        self.row(id, format!("{alias}, {SSH_CONFIG}"), row.clone(), index, cx)
                            .test_support()
                            .children(Self::identity(alias, config_host_detail(host), cx))
                            .into_any_element(),
                    );
                }
                Row::Oxide(host) => {
                    if !matches!(rows.get(index.wrapping_sub(1)), Some(Row::Oxide(_))) {
                        lines.push(panel::section("Added in Oxide", cx).into_any_element());
                    }
                    let alias = &host.alias;
                    let id = format!("footer-ssh-oxide-host-{alias}");
                    let edit = self.row_button(&id, row.clone(), index, 1, cx);
                    let delete = self.row_button(&id, row.clone(), index, 2, cx);
                    lines.push(
                        self.row(id, format!("{alias}, {OXIDE}"), row.clone(), index, cx)
                            .test_support()
                            .children(Self::identity(alias, oxide_host_detail(host), cx))
                            .child(h_flex().flex_none().child(edit).child(delete))
                            .into_any_element(),
                    );
                }
                Row::Add => {
                    add = Some(
                        self.row(
                            "footer-ssh-add-host".into(),
                            "Add host…".into(),
                            Row::Add,
                            index,
                            cx,
                        )
                        .test_support()
                        .child(
                            Icon::new(LucideIcon::Plus)
                                .small()
                                .text_color(palette.text_muted),
                        )
                        .child(div().text_color(palette.text).child("Add host…")),
                    );
                }
            }
        }
        let note = self.hosts.error.clone().or_else(|| {
            if self.hosts.len() == 0 {
                Some("No SSH hosts yet.".to_owned())
            } else if rows.len() == 1 {
                Some(format!("No host matches “{}”.", self.query))
            } else {
                None
            }
        });
        let filter = h_flex()
            .id("footer-ssh-filter")
            .test_support()
            .flex_none()
            .w_full()
            .px_3()
            .py_1p5()
            .gap_2()
            .items_center()
            .border_b_1()
            .border_color(palette.border)
            .child(
                Icon::new(LucideIcon::Search)
                    .xsmall()
                    .text_color(palette.text_muted),
            )
            .child(if self.query.is_empty() {
                div().text_color(palette.text_muted).child("Type to filter")
            } else {
                div()
                    .text_color(palette.text_bright)
                    .child(self.query.clone())
            });

        v_flex()
            .id("footer-ssh-host-list")
            .test_support()
            .track_focus(&self.focus_handle)
            .w_full()
            .text_size(px(panel::ROW_TEXT))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                this.on_key(event, window, cx);
            }))
            // In a dialog, Enter arrives as its Confirm action and would only close it.
            .on_action(cx.listener(|this, _: &Confirm, window, cx| {
                let rows = this.rows();
                let row = this.highlighted.min(rows.len() - 1);
                this.run(&rows[row], this.column, window, cx);
            }))
            .child(filter)
            .child(
                v_flex()
                    .id("footer-ssh-host-rows")
                    .track_scroll(&self.scroll)
                    .overflow_y_scroll()
                    .max_h(px(300.0))
                    .w_full()
                    .p_1()
                    .children(lines)
                    .children(note.map(|note| {
                        div()
                            .px_2()
                            .py_1()
                            .text_size(px(panel::DETAIL_TEXT))
                            .text_color(palette.text_muted)
                            .child(note)
                    })),
            )
            .child(
                div()
                    .flex_none()
                    .w_full()
                    .p_1()
                    .border_t_1()
                    .border_color(palette.border)
                    .children(add),
            )
    }
}

pub(super) struct SshHostsItem {
    list: Entity<HostList>,
    density: Entity<crate::FooterDensity>,
    focus_handle: FocusHandle,
    connect: ConnectHost,
    open: bool,
    /// The dialog that holds the list while the Footer is hidden.
    dialog: Option<DialogId>,
    /// Reads while the Footer is shown; dropping it stops the reads.
    reading: Option<Task<()>>,
    _subscriptions: [Subscription; 3],
}

impl Focusable for SshHostsItem {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl SshHostsItem {
    pub(super) fn new(
        connect: ConnectHost,
        density: Entity<crate::FooterDensity>,
        cx: &mut Context<Self>,
    ) -> Self {
        let list = {
            let item = cx.entity().downgrade();
            cx.new(|cx| HostList {
                hosts: Hosts::default(),
                query: String::new(),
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
            cx.observe(&density, |_, _, cx| cx.notify()),
            cx.observe_global::<FooterShown>(|this, cx| this.sync_reading(cx)),
        ];
        let mut item = Self {
            list,
            density,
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
            list.query.clear();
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
                    let config = core.ssh_config_hosts();
                    let connected: Vec<String> = core
                        .connected_ssh_hosts()
                        .into_iter()
                        .map(|c| c.alias)
                        .collect();
                    match core.oxide_ssh_hosts() {
                        Ok(oxide) => Hosts {
                            config,
                            oxide,
                            connected,
                            error: None,
                        },
                        Err(error) => Hosts {
                            config,
                            oxide: Vec::new(),
                            connected,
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
        let palette = OxideTheme::read(cx).palette;
        let hosts_read = &self.list.read(cx).hosts;
        let count = hosts_read.len();
        let connected = hosts_read.connected.clone();
        let has_connected = !connected.is_empty();
        let connected_label = match connected.as_slice() {
            [] => None,
            [single] => Some(single.clone()),
            [first, rest @ ..] => Some(format!("{first} +{}", rest.len())),
        };
        let list_focus = self.list.read(cx).focus_handle.clone();
        let list = self.list.clone();
        let item = cx.entity();
        let density = *self.density.read(cx);
        let show_label = density.show_ssh_label();
        let icon_size = if density.width >= 310.0 { 15.0 } else { 14.0 };

        Popover::new("footer-ssh-hosts-popover")
            .anchor(Anchor::BottomLeft)
            .track_focus(&list_focus)
            .open(self.open)
            .on_open_change(move |open, _, cx| {
                item.update(cx, |this, cx| this.set_open(*open, cx));
            })
            .w(px(panel::WIDTH))
            .p_1()
            // Its mark and its name only, a little larger than the other items: the hosts are
            // counted in the popover.
            .trigger(
                Button::new("footer-ssh-hosts")
                    .ghost()
                    .xsmall()
                    .when(density.compact_padding(), |button| button.px_1())
                    .child(
                        Icon::new(LucideIcon::Server)
                            .size(px(icon_size))
                            .text_color(if has_connected {
                                palette.accent
                            } else {
                                palette.text
                            }),
                    )
                    .when(show_label, |button| {
                        button.child(
                            div()
                                .text_size(px(12.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(palette.text)
                                .child("SSH"),
                        )
                    })
                    .when_some(connected_label, |button, label| {
                        button.child(
                            div()
                                .id("footer-ssh-connected-chip")
                                .test_support()
                                .px(px(5.))
                                .py(px(1.))
                                .rounded(px(4.))
                                .bg(palette.accent.opacity(0.16))
                                .text_size(px(11.))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(palette.accent)
                                .child(label),
                        )
                    })
                    .tooltip("SSH hosts")
                    .accessibility_label(SharedString::from(format!("SSH hosts, {count}")))
                    .track_focus(&self.focus_handle),
            )
            .content(move |_, _, cx| {
                let count = list.read(cx).hosts.len();
                let status = match count {
                    1 => "1 host · each opens in a new Terminal".to_string(),
                    _ => format!("{count} hosts · each opens in a new Terminal"),
                };
                v_flex()
                    .w_full()
                    .child(panel::header(
                        panel::icon_tile(LucideIcon::Server, false, cx),
                        "SSH hosts",
                        status,
                        None,
                        cx,
                    ))
                    .child(list.clone())
            })
    }
}
