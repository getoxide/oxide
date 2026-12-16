//! The Footer's Caffeinate item: keeps the computer from sleeping on idle (ADR-0031).

use std::sync::Arc;

use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    Anchor, App, AsyncApp, Context, Entity, FocusHandle, Focusable, InteractiveElement as _,
    IntoElement, ParentElement as _, Render, Styled as _, Subscription, Task, TestSupportExt as _,
    Window, div, px,
};
use oxide_core::{SleepAssertion, diag};
use serde::{Deserialize, Serialize};

use crate::assets::LucideIcon;
use crate::bridge::CoreGlobal;
use crate::storage::keys;
use crate::terminal::status::TerminalStatus;
use crate::theme::OxideTheme;
use crate::workspace::model::WorkspaceModel;

/// When Caffeinate keeps the computer awake.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum CaffeinateMode {
    #[default]
    Off,
    On,
    WhileWorking,
}

impl CaffeinateMode {
    /// In the order the menu and the command palette list them.
    pub(crate) const ALL: [Self; 3] = [Self::Off, Self::On, Self::WhileWorking];

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Off => "Off",
            Self::On => "On",
            Self::WhileWorking => "While working",
        }
    }
}

/// Whether `mode` needs the sleep assertion, given the Terminals' statuses.
fn holds_assertion(
    mode: CaffeinateMode,
    statuses: impl IntoIterator<Item = Option<TerminalStatus>>,
) -> bool {
    match mode {
        CaffeinateMode::Off => false,
        CaffeinateMode::On => true,
        CaffeinateMode::WhileWorking => statuses
            .into_iter()
            .any(|status| status == Some(TerminalStatus::Working)),
    }
}

pub(super) struct CaffeinateItem {
    model: Entity<WorkspaceModel>,
    focus_handle: FocusHandle,
    mode: CaffeinateMode,
    /// Held while the computer is kept awake; dropping it lets it sleep.
    assertion: Option<SleepAssertion>,
    /// Set while the OS is asked for an assertion; dropping it gives the answer up.
    taking: Option<Task<()>>,
    /// This computer cannot be kept from sleeping.
    unsupported: bool,
    /// The last request failed; the next one waits until the assertion is needed anew.
    refused: bool,
    _subscription: Subscription,
}

impl Focusable for CaffeinateItem {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl CaffeinateItem {
    pub(super) fn new(model: Entity<WorkspaceModel>, cx: &mut Context<Self>) -> Self {
        let core = CoreGlobal::read(cx);
        let mode = core
            .storage
            .read::<CaffeinateMode>(keys::CAFFEINATE)
            .unwrap_or_default();
        let unsupported = !core.core.can_prevent_idle_sleep();
        // The Terminal statuses live in the model, so nothing is polled.
        let _subscription = cx.observe(&model, |this, _, cx| this.sync(cx));
        let mut item = Self {
            model,
            focus_handle: cx.focus_handle().tab_stop(true),
            mode,
            assertion: None,
            taking: None,
            unsupported,
            refused: false,
            _subscription,
        };
        item.sync(cx);
        item
    }

    pub(super) fn set_mode(&mut self, mode: CaffeinateMode, cx: &mut Context<Self>) {
        CoreGlobal::read(cx).storage.write(keys::CAFFEINATE, &mode);
        self.mode = mode;
        self.refused = false;
        self.sync(cx);
        cx.notify();
    }

    /// Takes or releases the assertion, as the mode and the Terminals now ask.
    fn sync(&mut self, cx: &mut Context<Self>) {
        let statuses = self.model.read(cx).tabs.iter().map(|tab| tab.status);
        if !holds_assertion(self.mode, statuses) {
            self.taking = None;
            self.refused = false;
            if self.assertion.take().is_some() {
                cx.notify();
            }
        } else if !self.unsupported
            && !self.refused
            && self.assertion.is_none()
            && self.taking.is_none()
        {
            let core = Arc::clone(&CoreGlobal::read(cx).core);
            self.taking = Some(cx.spawn(async move |this, cx: &mut AsyncApp| {
                let taken = cx
                    .background_executor()
                    .spawn(async move { core.prevent_idle_sleep() })
                    .await;
                // The window may be gone, and the assertion is then dropped with it.
                let _updated = this.update(cx, |this, cx| {
                    this.taking = None;
                    match taken {
                        Ok(assertion) => this.assertion = Some(assertion),
                        Err(error) => {
                            diag::best_effort::<(), _>("prevent idle sleep", Err(error));
                            this.refused = true;
                        }
                    }
                    cx.notify();
                });
            }));
        }
    }
}

impl Render for CaffeinateItem {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = OxideTheme::read(cx).palette;
        let mode = self.mode;
        let unavailable = self.unsupported || self.refused;
        let awake = self.assertion.is_some();
        let (label, tooltip) = if unavailable {
            (
                "Unavailable",
                "Caffeinate is unavailable: this computer cannot be kept awake",
            )
        } else if awake {
            (mode.label(), "Caffeinate: keeping the computer awake")
        } else {
            (mode.label(), "Caffeinate: the computer can sleep")
        };
        // Filled or hollow, so the state does not rest on colour alone.
        let dot = div()
            .id(if awake {
                "footer-caffeinate-dot-lit"
            } else {
                "footer-caffeinate-dot"
            })
            .test_support()
            .flex_none()
            .size(px(6.0))
            .rounded_full()
            .map(|dot| {
                if awake {
                    dot.bg(palette.success)
                } else {
                    dot.border_1().border_color(palette.text_muted)
                }
            });
        let item = cx.entity().downgrade();

        Button::new("footer-caffeinate")
            .ghost()
            .xsmall()
            .icon(LucideIcon::Coffee)
            .label(label)
            .child(dot)
            .tooltip(tooltip)
            .track_focus(&self.focus_handle)
            .dropdown_menu_with_anchor(Anchor::BottomRight, move |menu, _, _| {
                CaffeinateMode::ALL.into_iter().fold(menu, |menu, option| {
                    let item = item.clone();
                    menu.item(
                        PopupMenuItem::new(option.label())
                            .checked(option == mode)
                            .on_click(move |_, _, cx| {
                                let _updated =
                                    item.update(cx, |item, cx| item.set_mode(option, cx));
                            }),
                    )
                })
            })
    }
}

#[cfg(test)]
mod tests {
    use super::CaffeinateMode::{Off, On, WhileWorking};
    use super::holds_assertion;
    use crate::terminal::status::TerminalStatus::{Done, Failed, NeedsInput, Working};

    #[test]
    fn off_never_keeps_the_computer_awake_and_on_always_does() {
        assert!(!holds_assertion(Off, [Some(Working)]));
        assert!(!holds_assertion(Off, []));
        assert!(holds_assertion(On, []));
        assert!(holds_assertion(On, [None, Some(Done)]));
    }

    #[test]
    fn while_working_needs_a_terminal_that_is_working() {
        assert!(!holds_assertion(WhileWorking, []));
        assert!(!holds_assertion(
            WhileWorking,
            [None, Some(Done), Some(Failed), Some(NeedsInput)]
        ));
        assert!(holds_assertion(WhileWorking, [Some(Done), Some(Working)]));
    }

    #[test]
    fn while_working_lets_go_when_the_working_terminal_is_done() {
        assert!(holds_assertion(WhileWorking, [None, Some(Working)]));
        assert!(!holds_assertion(WhileWorking, [None, Some(Done)]));
    }
}
