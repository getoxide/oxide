//! The Footer's SSH hosts item: the hosts of `~/.ssh/config`, read-only, and the list that
//! connects to one.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::{Confirm, DialogId};
use gpui_kit::component::popover::Popover;
use gpui_kit::component::{Sizable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    Anchor, App, AppContext as _, AsyncApp, Context, Entity, FocusHandle, Focusable,
    InteractiveElement as _, IntoElement, KeyDownEvent, ParentElement as _, Render, Role,
    ScrollHandle, SharedString, StatefulInteractiveElement as _, Styled as _, Subscription, Task,
    TestSupportExt as _, Window, div, px,
};

use super::{FooterShown, footer_shown};
use crate::assets::LucideIcon;
use crate::bridge::CoreGlobal;
use crate::shared::step_list_index;
use crate::theme::OxideTheme;

/// How long after one reading of the SSH config the next one starts.
const REFRESH: Duration = Duration::from_secs(5);

/// Where a host comes from, as its row says.
const SSH_CONFIG: &str = "SSH config";

/// What the item calls to connect to a host.
pub(super) type ConnectHost = Rc<dyn Fn(String, &mut Window, &mut App)>;

/// The list of hosts, shown in the item's popover, or in a dialog while the Footer is hidden.
struct HostList {
    hosts: Vec<String>,
    highlighted: usize,
    focus_handle: FocusHandle,
    scroll: ScrollHandle,
    on_choose: ConnectHost,
}

impl HostList {
    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let delta = match event.keystroke.key.as_str() {
            "up" => -1,
            "down" => 1,
            "enter" | "space" => {
                self.choose_highlighted(window, cx);
                cx.stop_propagation();
                return;
            }
            _ => return,
        };
        if let Some(next) = step_list_index(self.highlighted, self.hosts.len(), delta) {
            self.highlighted = next;
            self.scroll.scroll_to_item(next);
            cx.notify();
        }
        cx.stop_propagation();
    }

    fn choose_highlighted(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(host) = self.hosts.get(self.highlighted).cloned() {
            self.choose(host, window, cx);
        }
    }

    fn choose(&self, host: String, window: &mut Window, cx: &mut Context<Self>) {
        let on_choose = Rc::clone(&self.on_choose);
        // Deferred: choosing closes what holds this list.
        window.defer(cx, move |window, cx| on_choose(host, window, cx));
    }
}

impl Render for HostList {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = OxideTheme::read(cx).palette;
        let highlighted = self.highlighted.min(self.hosts.len().saturating_sub(1));
        v_flex()
            .id("footer-ssh-host-list")
            .test_support()
            .track_focus(&self.focus_handle)
            .track_scroll(&self.scroll)
            .overflow_y_scroll()
            .max_h(px(320.0))
            .w_full()
            .text_size(px(12.0))
            .on_key_down(cx.listener(Self::on_key_down))
            // In a dialog, Enter arrives as its Confirm action and would only close it.
            .on_action(cx.listener(|this, _: &Confirm, window, cx| {
                this.choose_highlighted(window, cx);
            }))
            .when(self.hosts.is_empty(), |list| {
                list.child(
                    div()
                        .px_2()
                        .py_1()
                        .text_color(palette.text_muted)
                        .child("No hosts in ~/.ssh/config."),
                )
            })
            .children(self.hosts.iter().enumerate().map(|(index, host)| {
                let chosen = host.clone();
                h_flex()
                    .id(SharedString::from(format!("footer-ssh-host-{host}")))
                    .test_support()
                    .role(Role::ListItem)
                    .aria_label(SharedString::from(format!("{host}, {SSH_CONFIG}")))
                    .flex_none()
                    .w_full()
                    .min_h(px(28.0))
                    .px_2()
                    .gap_2()
                    .items_center()
                    .justify_between()
                    .rounded(px(6.0))
                    .border_1()
                    .border_color(if index == highlighted {
                        palette.focus_ring
                    } else {
                        gpui_kit::transparent_black()
                    })
                    .when(index == highlighted, |row| row.bg(palette.element_hover))
                    .cursor_pointer()
                    .hover(|style| style.bg(palette.element_hover))
                    .active(|style| style.bg(palette.element_active))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.choose(chosen.clone(), window, cx);
                    }))
                    .child(div().min_w_0().truncate().child(host.clone()))
                    .child(
                        div()
                            .flex_none()
                            .text_color(palette.text_muted)
                            .child(SSH_CONFIG),
                    )
            }))
    }
}

pub(super) struct SshHostsItem {
    list: Entity<HostList>,
    focus_handle: FocusHandle,
    open: bool,
    /// The dialog that holds the list while the Footer is hidden.
    dialog: Rc<Cell<Option<DialogId>>>,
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
        let dialog = Rc::new(Cell::new(None::<DialogId>));
        let list = {
            let item = cx.entity().downgrade();
            let dialog = Rc::clone(&dialog);
            cx.new(|cx| HostList {
                hosts: Vec::new(),
                highlighted: 0,
                focus_handle: cx.focus_handle(),
                scroll: ScrollHandle::new(),
                on_choose: Rc::new(move |host, window, cx| {
                    if let Some(id) = dialog.take() {
                        window.close_dialog_by_id(id, cx);
                    }
                    let _updated = item.update(cx, |item, cx| item.set_open(false, cx));
                    connect(host, window, cx);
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
            open: false,
            dialog,
            reading: None,
            _subscriptions,
        };
        item.sync_reading(cx);
        item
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
        let slot = Rc::clone(&self.dialog);
        let id = window.open_dialog(cx, move |dialog, _, _| {
            dialog
                .title("Connect to SSH host")
                .w(px(360.0))
                .child(list.clone())
        });
        slot.set(Some(id));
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
                .spawn(async move { core.ssh_hosts() })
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
