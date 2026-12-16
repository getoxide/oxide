//! The Footer's Oxygen item: keeps the computer from sleeping on idle (ADR-0034). Its mark is
//! Oxide's own: two oxygen atoms, the larger ring open where the second binds, filled while the
//! computer is kept awake.

use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::popover::Popover;
use gpui_kit::component::{Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    Anchor, Animation, AnimationExt as _, App, AsyncApp, Context, Entity, FocusHandle, Focusable,
    InteractiveElement as _, IntoElement, KeyDownEvent, ParentElement as _, Render, Role,
    SharedString, StatefulInteractiveElement as _, Styled as _, Subscription, Task,
    TestSupportExt as _, Window, div, ease_in_out, px,
};
use oxide_core::{SleepAssertion, diag};
use serde::{Deserialize, Serialize};

use super::panel;
use crate::assets::LucideIcon;
use crate::bridge::CoreGlobal;
use crate::shared::step_list_index;
use crate::storage::keys;
use crate::terminal::status::TerminalStatus;
use crate::theme::OxideTheme;
use crate::workspace::model::WorkspaceModel;

/// Oxygen's mark, idle and lit.
const MARK: &str = "status-icons/oxygen.svg";
const MARK_LIT: &str = "status-icons/oxygen-lit.svg";

/// How long the mark takes to light up.
const LIGHT_UP: Duration = Duration::from_millis(500);

/// When Oxygen keeps the computer awake.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum OxygenMode {
    #[default]
    Off,
    Always,
    WhileWorking,
}

impl OxygenMode {
    /// In the order the popover and the command palette list them.
    pub(crate) const ALL: [Self; 3] = [Self::Off, Self::Always, Self::WhileWorking];

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Off => "Off",
            Self::Always => "Always",
            Self::WhileWorking => "While working",
        }
    }

    fn description(self) -> &'static str {
        match self {
            Self::Off => "Your computer sleeps as usual.",
            Self::Always => "It never sleeps on idle while Oxide is open.",
            Self::WhileWorking => "It stays awake only while a Terminal is working.",
        }
    }

    /// The part of an element id that names the mode.
    fn slug(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Always => "always",
            Self::WhileWorking => "while-working",
        }
    }
}

/// Whether `mode` needs the sleep assertion, given the Terminals' statuses.
fn holds_assertion(
    mode: OxygenMode,
    statuses: impl IntoIterator<Item = Option<TerminalStatus>>,
) -> bool {
    match mode {
        OxygenMode::Off => false,
        OxygenMode::Always => true,
        OxygenMode::WhileWorking => statuses
            .into_iter()
            .any(|status| status == Some(TerminalStatus::Working)),
    }
}

/// Oxygen's mark, in the accent while `lit`.
fn mark(lit: bool, cx: &App) -> Icon {
    let palette = OxideTheme::read(cx).palette;
    Icon::empty()
        .path(if lit { MARK_LIT } else { MARK })
        .text_color(if lit {
            palette.text_accent
        } else {
            palette.text_muted
        })
}

pub(super) struct OxygenItem {
    model: Entity<WorkspaceModel>,
    focus_handle: FocusHandle,
    popover_focus: FocusHandle,
    open: bool,
    /// The mode the arrow keys are on in the open popover.
    highlighted: usize,
    mode: OxygenMode,
    /// Held while the computer is kept awake; dropping it lets it sleep.
    assertion: Option<SleepAssertion>,
    /// Since when the assertion has been held.
    lit_since: Option<Instant>,
    /// How many times the mark has lit up, so each time plays its animation.
    lit_count: u64,
    /// Set while the OS is asked for an assertion; dropping it gives the answer up.
    taking: Option<Task<()>>,
    /// This computer cannot be kept from sleeping.
    unsupported: bool,
    /// The last request failed; the next one waits until the assertion is needed anew.
    refused: bool,
    _subscription: Subscription,
}

impl Focusable for OxygenItem {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl OxygenItem {
    pub(super) fn new(model: Entity<WorkspaceModel>, cx: &mut Context<Self>) -> Self {
        let core = CoreGlobal::read(cx);
        let mode = core
            .storage
            .read::<OxygenMode>(keys::OXYGEN)
            .unwrap_or_default();
        let unsupported = !core.core.can_prevent_idle_sleep();
        // The Terminal statuses live in the model, so nothing is polled.
        let _subscription = cx.observe(&model, |this, _, cx| this.sync(cx));
        let mut item = Self {
            model,
            focus_handle: cx.focus_handle().tab_stop(true),
            popover_focus: cx.focus_handle(),
            open: false,
            highlighted: 0,
            mode,
            assertion: None,
            lit_since: None,
            lit_count: 0,
            taking: None,
            unsupported,
            refused: false,
            _subscription,
        };
        item.sync(cx);
        item
    }

    pub(super) fn set_mode(&mut self, mode: OxygenMode, cx: &mut Context<Self>) {
        CoreGlobal::read(cx).storage.write(keys::OXYGEN, &mode);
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
            self.lit_since = None;
            if let Some(assertion) = self.assertion.take() {
                // Releasing it can wait on the OS (a child to end on Linux, a thread on Windows).
                cx.background_executor()
                    .spawn(async move { drop(assertion) })
                    .detach();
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
                        Ok(assertion) => {
                            this.assertion = Some(assertion);
                            this.lit_since = Some(Instant::now());
                            this.lit_count += 1;
                        }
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

    fn unavailable(&self) -> bool {
        self.unsupported || self.refused
    }

    /// One line on what Oxygen is doing now.
    fn status(&self, cx: &App) -> String {
        if self.unavailable() {
            return "This computer can't be kept awake".to_string();
        }
        if self.assertion.is_some() {
            return match self.lit_since.map(|since| since.elapsed().as_secs() / 60) {
                Some(minutes) if minutes > 0 => {
                    format!("Keeping this computer awake for {minutes} min")
                }
                _ => "Keeping this computer awake".to_string(),
            };
        }
        match self.mode {
            OxygenMode::Off => "Your computer can sleep".to_string(),
            OxygenMode::Always => "Starting…".to_string(),
            OxygenMode::WhileWorking => {
                let working = self
                    .model
                    .read(cx)
                    .tabs
                    .iter()
                    .any(|tab| tab.status == Some(TerminalStatus::Working));
                if working {
                    "Starting…".to_string()
                } else {
                    "Waiting for a Terminal to start working".to_string()
                }
            }
        }
    }

    fn set_open(&mut self, open: bool, cx: &mut Context<Self>) {
        self.open = open;
        self.highlighted = OxygenMode::ALL
            .iter()
            .position(|mode| *mode == self.mode)
            .unwrap_or(0);
        cx.notify();
    }

    /// Sets `mode` from the popover, which closes and gives the focus back to the item.
    fn pick(&mut self, mode: OxygenMode, window: &mut Window, cx: &mut Context<Self>) {
        self.set_mode(mode, cx);
        self.set_open(false, cx);
        self.focus_handle.focus(window, cx);
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let delta = match event.keystroke.key.as_str() {
            "up" => -1,
            "down" => 1,
            "enter" | "space" => {
                if let Some(&mode) = OxygenMode::ALL.get(self.highlighted) {
                    self.pick(mode, window, cx);
                }
                cx.stop_propagation();
                return;
            }
            _ => return,
        };
        if let Some(next) = step_list_index(self.highlighted, OxygenMode::ALL.len(), delta) {
            self.highlighted = next;
            cx.notify();
        }
        cx.stop_propagation();
    }

    /// The popover: what Oxygen is doing, then one card per mode.
    fn content(item: &Entity<Self>, cx: &App) -> impl IntoElement + use<> {
        let this = item.read(cx);
        let palette = OxideTheme::read(cx).palette;
        let lit = this.assertion.is_some();
        let keys = item.clone();
        v_flex()
            .id("footer-oxygen-modes")
            .test_support()
            .track_focus(&this.popover_focus)
            .w_full()
            .on_key_down(move |event, window, cx| {
                keys.update(cx, |this, cx| this.on_key_down(event, window, cx));
            })
            .child(panel::header(
                panel::tile(mark(lit, cx).small(), lit, cx),
                "Oxygen",
                this.status(cx),
                None,
                cx,
            ))
            .child(panel::divider(cx))
            .child(
                v_flex().w_full().gap_1().p_1().children(
                    OxygenMode::ALL
                        .into_iter()
                        .enumerate()
                        .map(|(index, mode)| {
                            let chosen = mode == this.mode;
                            let item = item.clone();
                            let card = h_flex()
                                .w_full()
                                .gap_2()
                                .px_2()
                                .py_1p5()
                                .items_start()
                                .when(chosen, |card| card.bg(palette.tint(palette.accent, 0.08)));
                            panel::highlight(card, index == this.highlighted, cx)
                                .when(chosen && index != this.highlighted, |card| {
                                    card.border_color(palette.tint(palette.accent, 0.5))
                                })
                                .id(SharedString::from(format!(
                                    "footer-oxygen-mode-{}",
                                    mode.slug()
                                )))
                                .test_support()
                                .role(Role::RadioButton)
                                .aria_label(SharedString::from(mode.label()))
                                .cursor_pointer()
                                .hover(|style| style.bg(palette.element_hover))
                                .on_click(move |_, window, cx| {
                                    item.update(cx, |this, cx| this.pick(mode, window, cx));
                                })
                                .child(
                                    div().pt(px(1.0)).child(
                                        Icon::new(if chosen {
                                            LucideIcon::CircleDot
                                        } else {
                                            LucideIcon::Circle
                                        })
                                        .small()
                                        .text_color(
                                            if chosen {
                                                palette.text_accent
                                            } else {
                                                palette.text_muted
                                            },
                                        ),
                                    ),
                                )
                                .child(
                                    v_flex()
                                        .flex_1()
                                        .gap(px(1.0))
                                        .child(
                                            div()
                                                .text_size(px(panel::ROW_TEXT))
                                                .text_color(palette.text_bright)
                                                .child(mode.label()),
                                        )
                                        .child(
                                            div()
                                                .text_size(px(panel::DETAIL_TEXT))
                                                .text_color(palette.text_muted)
                                                .child(mode.description()),
                                        ),
                                )
                                .when(chosen, |card| {
                                    card.child(
                                        div().id("footer-oxygen-chosen").test_support().flex_none(),
                                    )
                                })
                        }),
                ),
            )
            .child(panel::footer_band(cx).child("The display can still sleep."))
    }
}

impl Render for OxygenItem {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = OxideTheme::read(cx).palette;
        let lit = self.assertion.is_some();
        let state = if self.unavailable() {
            "Unavailable"
        } else {
            self.mode.label()
        };
        // The mark lights up once each time the computer starts being kept awake, unless the
        // system asks for less motion.
        let mark_id = SharedString::from(if lit {
            "footer-oxygen-mark-lit"
        } else {
            "footer-oxygen-mark"
        });
        let mark = div()
            .id(mark_id)
            .test_support()
            .flex_none()
            .child(mark(lit, cx).small());
        let mark = if lit && !cx.reduce_motion() {
            mark.with_animation(
                ("footer-oxygen-light-up", self.lit_count),
                Animation::new(LIGHT_UP).with_easing(ease_in_out),
                |mark, delta| mark.opacity(0.35 + 0.65 * delta),
            )
            .into_any_element()
        } else {
            mark.into_any_element()
        };
        let item = cx.entity();
        let toggled = item.clone();

        Popover::new("footer-oxygen-popover")
            .anchor(Anchor::BottomRight)
            .track_focus(&self.popover_focus)
            .open(self.open)
            .on_open_change(move |open, _, cx| {
                toggled.update(cx, |this, cx| this.set_open(*open, cx));
            })
            .w(px(panel::WIDTH))
            .p_1()
            .trigger(
                Button::new("footer-oxygen")
                    .ghost()
                    .xsmall()
                    .child(mark)
                    .child("Oxygen")
                    .when(
                        self.mode != OxygenMode::Off || self.unavailable(),
                        |button| {
                            button.child(
                                div()
                                    .text_color(palette.text_muted)
                                    .child(format!("· {state}")),
                            )
                        },
                    )
                    .tooltip(SharedString::from(format!("Oxygen: {}", self.status(cx))))
                    .accessibility_label(SharedString::from(format!("Oxygen: {state}")))
                    .track_focus(&self.focus_handle),
            )
            .content(move |_, _, cx| Self::content(&item, cx))
    }
}

#[cfg(test)]
mod tests {
    use super::OxygenMode::{Always, Off, WhileWorking};
    use super::holds_assertion;
    use crate::terminal::status::TerminalStatus::{Done, Failed, NeedsInput, Working};

    #[test]
    fn off_never_keeps_the_computer_awake_and_always_does() {
        assert!(!holds_assertion(Off, [Some(Working)]));
        assert!(!holds_assertion(Off, []));
        assert!(holds_assertion(Always, []));
        assert!(holds_assertion(Always, [None, Some(Done)]));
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
