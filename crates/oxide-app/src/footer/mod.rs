//! The Footer (ADR-0031): the thin bar along the bottom of the window. Its left side is empty and
//! its right side holds its items, one module each. An item is a view with a focus handle on its
//! trigger; a new one is added to the list in [`FooterView::new`], at its place from the left.

mod local_servers;
mod memory;
mod oxygen;
mod panel;
mod reading;
mod ssh_host_form;
mod ssh_hosts;

use std::rc::Rc;

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::{
    AnyView, App, AppContext as _, Context, Entity, FocusHandle, Focusable, Global,
    InteractiveElement as _, IntoElement, ParentElement as _, Render, Styled as _,
    TestSupportExt as _, Window, div, px,
};

use crate::bridge::CoreGlobal;
use crate::storage::{UiStorage, keys};
use crate::theme::OxideTheme;
use crate::workspace::model::WorkspaceModel;
use local_servers::LocalServersItem;
use memory::MemoryItem;
use oxygen::OxygenItem;
pub(crate) use oxygen::OxygenMode;
use reading::MachineReading;
pub(crate) use ssh_hosts::SshHostRef;
use ssh_hosts::{ConnectHost, SshHostsItem};

/// Thinner than the Terminal's prompt bar and the Code workspace's status bar.
const HEIGHT: f32 = 24.0;

/// What an item calls to show a Terminal.
type SelectTerminal = Rc<dyn Fn(u32, &mut Window, &mut App)>;

/// The *Show footer* setting, which every window and the Settings page follow.
pub(crate) struct FooterShown(bool);

impl Global for FooterShown {}

/// Reads the stored setting; the Footer is shown unless it was turned off.
pub(crate) fn init(storage: &UiStorage, cx: &mut App) {
    let shown = storage.read::<bool>(keys::SHOW_FOOTER) != Some(false);
    cx.set_global(FooterShown(shown));
}

pub(crate) fn footer_shown(cx: &App) -> bool {
    cx.try_global::<FooterShown>().is_none_or(|footer| footer.0)
}

pub(crate) fn set_footer_shown(shown: bool, cx: &mut App) {
    CoreGlobal::read(cx)
        .storage
        .write(keys::SHOW_FOOTER, &shown);
    cx.set_global(FooterShown(shown));
}

struct FooterItem {
    view: AnyView,
    focus_handle: FocusHandle,
}

impl FooterItem {
    fn new<V: Render + Focusable>(item: Entity<V>, cx: &App) -> Self {
        Self {
            focus_handle: item.focus_handle(cx),
            view: item.into(),
        }
    }
}

pub(crate) struct FooterView {
    /// Tracked by the bar, so focus anywhere in it (a popover included) is in the Footer.
    focus_handle: FocusHandle,
    /// From left to right.
    items: Vec<FooterItem>,
    /// Also in `items`; the command palette sets its mode.
    oxygen: Entity<OxygenItem>,
    /// Also in `items`; the command palette opens their lists.
    local_servers: Entity<LocalServersItem>,
    ssh_hosts: Entity<SshHostsItem>,
}

impl FooterView {
    pub(crate) fn new(
        model: Entity<WorkspaceModel>,
        select_terminal: impl Fn(u32, &mut Window, &mut App) + 'static,
        connect_ssh_host: impl Fn(SshHostRef, &mut Window, &mut App) + 'static,
        cx: &mut Context<Self>,
    ) -> Self {
        let oxygen = cx.new(|cx| OxygenItem::new(model.clone(), cx));
        let select_terminal: SelectTerminal = Rc::new(select_terminal);
        // One reading of the machine for both items.
        let machine = cx.new(MachineReading::new);
        let memory =
            cx.new(|cx| MemoryItem::new(model.clone(), select_terminal.clone(), &machine, cx));
        let local_servers =
            cx.new(|cx| LocalServersItem::new(model, select_terminal, machine.clone(), cx));
        let connect_ssh_host: ConnectHost = Rc::new(connect_ssh_host);
        let ssh_hosts = cx.new(|cx| SshHostsItem::new(connect_ssh_host, cx));
        Self {
            focus_handle: cx.focus_handle(),
            items: vec![
                FooterItem::new(oxygen.clone(), cx),
                FooterItem::new(memory, cx),
                FooterItem::new(local_servers.clone(), cx),
                FooterItem::new(ssh_hosts.clone(), cx),
            ],
            oxygen,
            local_servers,
            ssh_hosts,
        }
    }

    /// Sets the Oxygen mode, the Footer shown or not.
    pub(crate) fn set_oxygen(&self, mode: OxygenMode, cx: &mut App) {
        self.oxygen.update(cx, |item, cx| item.set_mode(mode, cx));
    }

    /// Opens the Local servers list, the Footer shown or not.
    pub(crate) fn show_local_servers(&self, window: &mut Window, cx: &mut App) {
        self.local_servers
            .update(cx, |item, cx| item.show(window, cx));
    }

    /// Opens the list of SSH hosts, the Footer shown or not.
    pub(crate) fn open_ssh_hosts(&self, window: &mut Window, cx: &mut App) {
        self.ssh_hosts.update(cx, |item, cx| item.open(window, cx));
    }

    /// Opens the form that adds an SSH host, the Footer shown or not.
    pub(crate) fn add_ssh_host(&self, window: &mut Window, cx: &mut App) {
        self.ssh_hosts.update(cx, |item, cx| {
            if footer_shown(cx) {
                item.focus_handle(cx).focus(window, cx);
            }
            item.open_form(None, window, cx);
        });
    }

    pub(crate) fn contains_focused(&self, window: &Window, cx: &App) -> bool {
        self.focus_handle.contains_focused(window, cx)
    }

    /// Focuses the first item, where the region focus cycle enters the Footer.
    pub(crate) fn focus(&self, window: &mut Window, cx: &mut App) {
        if let Some(item) = self.items.first() {
            item.focus_handle.focus(window, cx);
        }
    }
}

impl Render for FooterView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = OxideTheme::read(cx).palette;
        div()
            .id("workspace-footer")
            .test_support()
            .track_focus(&self.focus_handle)
            .flex()
            .flex_none()
            .w_full()
            .h(px(HEIGHT))
            .px_2()
            .gap_1()
            .items_center()
            .justify_end()
            .border_t_1()
            .border_color(cx.theme().border)
            .bg(cx.theme().tab_bar)
            .text_color(palette.text_muted)
            .children(self.items.iter().map(|item| item.view.clone()))
    }
}
