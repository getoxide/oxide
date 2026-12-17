//! The Footer of the Oxide desktop app (ADR-0034 and ADR-0036): the thin bar along the bottom of the window. Its left side is empty and
//! its right side holds its items, one module each. An item is a view with a focus handle on its
//! trigger; a new one is added to the list in [`FooterView::new`], at its place from the left.
//!
//! The Footer knows nothing of the workspace: the shell passes it what it shows of the Terminals
//! ([`FooterTerminal`]) and what to do when an item asks for one.
//!
//! # Owns
//!
//! The bar, its items (Oxygen, Memory, Local servers, SSH hosts) and the machine reading they share.
//!
//! # Does not own
//!
//! The Terminals, the window and the command palette: the shell drives it through [`FooterView`].
//! It depends on `gpui-kit`, `oxide-ui` and Core only, never on another capability or on
//! `oxide-app`.
//!
//! # Entry points
//!
//! [`FooterView`], [`FooterTerminal`] and [`SshHostRef`].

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
    AnyView, App, AppContext as _, Context, Entity, FocusHandle, Focusable,
    InteractiveElement as _, IntoElement, ParentElement as _, Render, SharedString, Styled as _,
    TestSupportExt as _, Window, div, px,
};

use local_servers::LocalServersItem;
use memory::MemoryItem;
use oxide_ui::preferences::{OxygenMode, footer_shown};
use oxide_ui::theme::OxideTheme;
use oxygen::OxygenItem;
use reading::MachineReading;
pub use ssh_hosts::SshHostRef;
use ssh_hosts::{ConnectHost, SshHostsItem};

/// Thinner than the Terminal's prompt bar and the Code workspace's status bar.
const HEIGHT: f32 = 24.0;

/// What an item calls to show a Terminal.
type SelectTerminal = Rc<dyn Fn(u32, &mut Window, &mut App)>;

/// What the Footer shows of one Terminal, as the shell passes it.
#[derive(Clone, PartialEq, Eq)]
pub struct FooterTerminal {
    pub tab_id: u32,
    /// Core's id of its shell, once it has one, which the machine reading names it by.
    pub shell_id: Option<u32>,
    pub title: SharedString,
    /// Whether it is working, which Oxygen's *While working* follows.
    pub working: bool,
}

/// The Terminals the items show, replaced by the shell when they change.
type Terminals = Entity<Vec<FooterTerminal>>;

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

/// Responsive density for the Footer inside the left sidebar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FooterDensity {
    /// Wide sidebar (>= 310px): full labels, including Oxygen's state suffix.
    Full,
    /// Default sidebar (240px .. 310px): "Oxygen" without "· state", Memory, Local servers, "SSH".
    Compact,
    /// Narrower sidebar (205px .. 240px): all labels remain visible, shrunk with tighter padding.
    Shrunk,
    /// Narrow sidebar (180px .. 205px): smaller text; Oxygen is icon-only while the other labels stay.
    Tight,
    /// Very narrow sidebar (< 180px): Oxygen and SSH are icon-only; Memory and Local servers use compact text.
    IconOnly,
}

impl FooterDensity {
    pub(crate) fn from_width(width: f32) -> Self {
        if width >= 310.0 {
            Self::Full
        } else if width >= 240.0 {
            Self::Compact
        } else if width >= 205.0 {
            Self::Shrunk
        } else if width >= 180.0 {
            Self::Tight
        } else {
            Self::IconOnly
        }
    }

    pub(crate) fn text_size(self) -> Option<f32> {
        match self {
            Self::Full | Self::Compact => None,
            Self::Shrunk => Some(10.5),
            Self::Tight | Self::IconOnly => Some(10.0),
        }
    }

    pub(crate) fn compact_padding(self) -> bool {
        matches!(self, Self::Shrunk | Self::Tight | Self::IconOnly)
    }
}

pub struct FooterView {
    /// Tracked by the bar, so focus anywhere in it (a popover included) is in the Footer.
    focus_handle: FocusHandle,
    /// Current width of the sidebar hosting the Footer, driving [`FooterDensity`].
    density: Entity<FooterDensity>,
    /// From left to right.
    items: Vec<FooterItem>,
    terminals: Terminals,
    /// Also in `items`; the command palette sets its mode.
    oxygen: Entity<OxygenItem>,
    /// Also in `items`; the command palette opens their lists.
    local_servers: Entity<LocalServersItem>,
    ssh_hosts: Entity<SshHostsItem>,
}

impl FooterView {
    pub fn new(
        terminals: Vec<FooterTerminal>,
        select_terminal: impl Fn(u32, &mut Window, &mut App) + 'static,
        connect_ssh_host: impl Fn(SshHostRef, &mut Window, &mut App) + 'static,
        cx: &mut Context<Self>,
    ) -> Self {
        let terminals = cx.new(|_| terminals);
        let density = cx.new(|_| FooterDensity::Compact);
        let oxygen = cx.new(|cx| OxygenItem::new(terminals.clone(), density.clone(), cx));
        let select_terminal: SelectTerminal = Rc::new(select_terminal);
        // One reading of the machine for both items.
        let machine = cx.new(MachineReading::new);
        let memory = cx.new(|cx| {
            MemoryItem::new(
                terminals.clone(),
                select_terminal.clone(),
                &machine,
                density.clone(),
                cx,
            )
        });
        let local_servers = cx.new(|cx| {
            LocalServersItem::new(
                terminals.clone(),
                select_terminal,
                machine.clone(),
                density.clone(),
                cx,
            )
        });
        let connect_ssh_host: ConnectHost = Rc::new(connect_ssh_host);
        let ssh_hosts = cx.new(|cx| SshHostsItem::new(connect_ssh_host, density.clone(), cx));
        Self {
            focus_handle: cx.focus_handle(),
            density,
            items: vec![
                FooterItem::new(oxygen.clone(), cx),
                FooterItem::new(memory, cx),
                FooterItem::new(local_servers.clone(), cx),
                FooterItem::new(ssh_hosts.clone(), cx),
            ],
            terminals,
            oxygen,
            local_servers,
            ssh_hosts,
        }
    }

    /// Updates the Footer's density for the current sidebar width.
    pub fn set_width(&mut self, width: f32, cx: &mut Context<Self>) {
        let next = FooterDensity::from_width(width);
        let changed = self.density.update(cx, |current, cx| {
            if *current != next {
                *current = next;
                cx.notify();
                true
            } else {
                false
            }
        });
        if changed {
            cx.notify();
        }
    }

    /// Takes the Terminals as they are now.
    pub fn set_terminals(&self, terminals: Vec<FooterTerminal>, cx: &mut App) {
        self.terminals.update(cx, |current, cx| {
            if *current != terminals {
                *current = terminals;
                cx.notify();
            }
        });
    }

    /// Sets the Oxygen mode, the Footer shown or not.
    pub fn set_oxygen(&self, mode: OxygenMode, cx: &mut App) {
        self.oxygen.update(cx, |item, cx| item.set_mode(mode, cx));
    }

    /// Opens the Local servers list, the Footer shown or not.
    pub fn show_local_servers(&self, window: &mut Window, cx: &mut App) {
        self.local_servers
            .update(cx, |item, cx| item.show(window, cx));
    }

    /// Opens the list of SSH hosts, the Footer shown or not.
    pub fn open_ssh_hosts(&self, window: &mut Window, cx: &mut App) {
        self.ssh_hosts.update(cx, |item, cx| item.open(window, cx));
    }

    /// Opens the form that adds an SSH host, the Footer shown or not.
    pub fn add_ssh_host(&self, window: &mut Window, cx: &mut App) {
        self.ssh_hosts.update(cx, |item, cx| {
            if footer_shown(cx) {
                item.focus_handle(cx).focus(window, cx);
            }
            item.open_form(None, window, cx);
        });
    }

    pub fn contains_focused(&self, window: &Window, cx: &App) -> bool {
        self.focus_handle.contains_focused(window, cx)
    }

    /// Focuses the first item, where the region focus cycle enters the Footer.
    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        if let Some(item) = self.items.first() {
            item.focus_handle.focus(window, cx);
        }
    }
}

impl Render for FooterView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = OxideTheme::read(cx).palette;
        let density = *self.density.read(cx);
        let (h_pad, gap) = match density {
            FooterDensity::Full => (8.0, 4.0),
            FooterDensity::Compact => (6.0, 2.0),
            FooterDensity::Shrunk => (3.0, 1.0),
            FooterDensity::Tight | FooterDensity::IconOnly => (4.0, 2.0),
        };
        div()
            .id("workspace-footer")
            .test_support()
            .track_focus(&self.focus_handle)
            .flex()
            .flex_none()
            .w_full()
            .h(px(HEIGHT))
            .overflow_hidden()
            .px(px(h_pad))
            .gap(px(gap))
            .items_center()
            .justify_between()
            .border_t_1()
            .border_color(cx.theme().border)
            .bg(cx.theme().tab_bar)
            .text_color(palette.text_muted)
            .children(self.items.iter().map(|item| item.view.clone()))
    }
}
