//! The font control: a button that shows family and size and opens a panel with every family, the
//! size and the weight. The panel stays open while the text changes behind it.

use std::collections::HashSet;

use gpui_kit::component::button::Button;
use gpui_kit::component::input::{Escape, Input, InputEvent, InputState, MoveDown, MoveUp};
use gpui_kit::component::popover::Popover;
use gpui_kit::component::select::{Select, SelectEvent};
use gpui_kit::component::{Disableable as _, Icon, IconName, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    Anchor, AnyElement, App, AppContext as _, Context, Entity, Focusable as _,
    InteractiveElement as _, IntoElement, ParentElement as _, Render, Role, ScrollStrategy,
    SharedString, StatefulInteractiveElement as _, Styled as _, Subscription, TestSupportExt as _,
    UniformListScrollHandle, WeakEntity, Window, div, rems, uniform_list,
};
use oxide_ui::bridge::run_core;
use oxide_ui::theme::{Appearance, FontRole, OxideTheme};

use super::{Menu, MenuEvent, SettingsView, menu_choices, new_menu};
use crate::catalogue::{OptionId, OptionSpec, Query};
use crate::components::{error_text, highlighted, note_text};

const WEIGHTS: [(u16, &str); 4] = [
    (400, "Regular"),
    (500, "Medium"),
    (600, "Semibold"),
    (700, "Bold"),
];
const SIZES: std::ops::RangeInclusive<u16> = 10..=22;

const PANEL_WIDTH: f32 = 20.0;
const LIST_HEIGHT: f32 = 14.0;
/// What the panel needs besides its list, with the space around it.
const REST_HEIGHT: f32 = 9.0;
const FAMILY_HEIGHT: f32 = 1.875;

const SYSTEM_UI_FONT: &str = if cfg!(target_os = "macos") {
    "SF Pro Text"
} else if cfg!(windows) {
    "Segoe UI"
} else {
    "Ubuntu"
};
const SYSTEM_MONO_FONT: &str = if cfg!(target_os = "macos") {
    "Menlo"
} else if cfg!(windows) {
    "Consolas"
} else {
    "DejaVu Sans Mono"
};

/// The fonts installed on this computer, asked for when a panel first opens.
#[derive(Default)]
pub(super) struct InstalledFonts {
    families: Option<Vec<String>>,
    loading: bool,
    error: Option<&'static str>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Family {
    label: String,
    family: String,
    recommended: bool,
}

impl Family {
    fn spoken_name(&self) -> SharedString {
        if self.recommended {
            format!("{}, recommended", self.label).into()
        } else {
            self.label.clone().into()
        }
    }
}

fn is_monospace(role: FontRole) -> bool {
    matches!(role, FontRole::Code | FontRole::Terminal)
}

/// The platform's own font for `role`. Linux has no single one: the first installed of the usual
/// ones is taken.
fn system_font(role: FontRole, installed: &[String]) -> &'static str {
    let candidates: &[&'static str] = match (
        cfg!(target_os = "macos") || cfg!(windows),
        is_monospace(role),
    ) {
        (true, _) => &[],
        (false, false) => &[
            "Cantarell",
            "Adwaita Sans",
            "Noto Sans",
            "Ubuntu",
            "DejaVu Sans",
        ],
        (false, true) => &[
            "DejaVu Sans Mono",
            "Liberation Mono",
            "Noto Sans Mono",
            "Ubuntu Mono",
        ],
    };
    candidates
        .iter()
        .find(|candidate| {
            installed
                .iter()
                .any(|font| font.eq_ignore_ascii_case(candidate))
        })
        .copied()
        .unwrap_or(if is_monospace(role) {
            SYSTEM_MONO_FONT
        } else {
            SYSTEM_UI_FONT
        })
}

/// The families of the list: the two Oxide recommends for `role`, then the font in use if it is
/// neither of them nor installed, then every installed one. `query` filters them all.
fn families(role: FontRole, current: &str, installed: &[String], query: &Query) -> Vec<Family> {
    let (bundled, system_label) = if is_monospace(role) {
        ("JetBrains Mono", "System monospace")
    } else {
        ("Inter", "System")
    };
    let system = system_font(role, installed);
    let mut list = vec![
        Family {
            label: bundled.to_string(),
            family: bundled.to_string(),
            recommended: true,
        },
        Family {
            label: format!("{system_label} ({system})"),
            family: system.to_string(),
            recommended: true,
        },
    ];
    let missing = !installed
        .iter()
        .any(|family| family.eq_ignore_ascii_case(current));
    let in_use = missing.then_some(current);
    let mut seen: HashSet<String> = list
        .iter()
        .map(|listed| listed.family.to_ascii_lowercase())
        .collect();
    for family in in_use
        .into_iter()
        .chain(installed.iter().map(String::as_str))
    {
        if seen.insert(family.to_ascii_lowercase()) {
            list.push(Family {
                label: family.to_string(),
                family: family.to_string(),
                recommended: false,
            });
        }
    }
    if !query.is_empty() {
        list.retain(|family| query.matches([family.label.as_str()]));
    }
    list
}

/// Where `family` is in `list`, or its first line when the list has no such family.
fn line_of(list: &[Family], family: &str) -> usize {
    list.iter()
        .position(|listed| listed.family.eq_ignore_ascii_case(family))
        .unwrap_or(0)
}

fn set_family(appearance: &mut Appearance, role: FontRole, family: String) {
    let fonts = &mut appearance.fonts;
    match role {
        FontRole::Ui => fonts.ui = family,
        FontRole::Code => fonts.code = family,
        FontRole::Terminal => fonts.terminal = family,
        FontRole::Surfaces => fonts.surfaces = Some(family),
    }
}

/// Changes the size or weight of `role`; the issues and pull requests font starts from the
/// interface font it follows until then.
fn set_style(
    appearance: &mut Appearance,
    role: FontRole,
    change: impl FnOnce(&mut oxide_ui::theme::FontTypography),
) {
    let typography = &mut appearance.typography;
    change(match role {
        FontRole::Ui => &mut typography.ui,
        FontRole::Code => &mut typography.code,
        FontRole::Terminal => &mut typography.terminal,
        FontRole::Surfaces => typography.surfaces.get_or_insert(typography.ui),
    });
}

pub(super) struct FontPanel {
    role: FontRole,
    settings: WeakEntity<SettingsView>,
    search: Entity<InputState>,
    weight: Menu,
    scroll: UniformListScrollHandle,
    /// The family the arrow keys are on, by name: its line moves as the installed fonts arrive.
    highlighted: String,
    /// How many families the list last had.
    listed: usize,
    _subscriptions: [Subscription; 4],
}

impl FontPanel {
    fn new(
        role: FontRole,
        settings: &Entity<SettingsView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search fonts"));
        let weight = OxideTheme::read(cx).appearance.font_style(role).weight;
        let weight = new_menu(
            menu_choices(WEIGHTS.map(|(_, label)| label)),
            WEIGHTS.iter().position(|(value, _)| *value == weight),
            window,
            cx,
        );
        let _subscriptions = [
            cx.subscribe_in(
                &search,
                window,
                |this, _, event: &InputEvent, _, cx| match event {
                    InputEvent::Change => this.highlight(0, cx),
                    InputEvent::PressEnter { .. } => {
                        let line = line_of(&this.families(cx), &this.highlighted);
                        this.pick(line, cx);
                    }
                    _ => {}
                },
            ),
            cx.subscribe(&weight, |this, _, event: &MenuEvent, cx| {
                if let SelectEvent::Confirm(Some(index)) = event
                    && let Some((weight, _)) = WEIGHTS.get(*index)
                {
                    let role = this.role;
                    this.change(|a| set_style(a, role, |style| style.weight = *weight), cx);
                }
            }),
            cx.observe_global::<OxideTheme>(|_, cx| cx.notify()),
            // The installed fonts arrive after the panel opens.
            cx.observe(settings, |this, _, cx| {
                let families = this.families(cx);
                if families.len() != this.listed {
                    this.listed = families.len();
                    let line = line_of(&families, &this.highlighted);
                    this.scroll.scroll_to_item(line, ScrollStrategy::Nearest);
                }
                cx.notify();
            }),
        ];
        let highlighted = OxideTheme::read(cx)
            .appearance
            .font_family(role)
            .to_string();
        Self {
            role,
            settings: settings.downgrade(),
            search,
            weight,
            scroll: UniformListScrollHandle::new(),
            highlighted,
            listed: 0,
            _subscriptions,
        }
    }

    fn families(&self, cx: &App) -> Vec<Family> {
        let current = OxideTheme::read(cx).appearance.font_family(self.role);
        let query = Query::new(&self.search.read(cx).value());
        let settings = self.settings.upgrade();
        let installed = settings
            .as_ref()
            .and_then(|settings| settings.read(cx).fonts.families.as_deref())
            .unwrap_or(&[]);
        families(self.role, current, installed, &query)
    }

    fn highlight(&mut self, index: usize, cx: &mut Context<Self>) {
        if let Some(family) = self.families(cx).into_iter().nth(index) {
            self.highlighted = family.family;
        }
        self.scroll.scroll_to_item(index, ScrollStrategy::Nearest);
        cx.notify();
    }

    fn step(&mut self, down: bool, cx: &mut Context<Self>) {
        let families = self.families(cx);
        let line = line_of(&families, &self.highlighted);
        let next = if down {
            (line + 1).min(families.len().saturating_sub(1))
        } else {
            line.saturating_sub(1)
        };
        self.highlight(next, cx);
        cx.stop_propagation();
    }

    fn change(&self, change: impl FnOnce(&mut Appearance), cx: &mut Context<Self>) {
        let option = match self.role {
            FontRole::Ui => OptionId::InterfaceFont,
            FontRole::Surfaces => OptionId::ReadingFont,
            FontRole::Terminal => OptionId::TerminalFont,
            FontRole::Code => OptionId::EditorFont,
        };
        // The view may be gone, and the panel then goes with it.
        let _updated = self.settings.update(cx, |settings, cx| {
            settings.update_appearance(option, change, cx)
        });
    }

    fn pick(&mut self, index: usize, cx: &mut Context<Self>) {
        if let Some(family) = self.families(cx).into_iter().nth(index) {
            self.highlighted.clone_from(&family.family);
            let role = self.role;
            self.change(|a| set_family(a, role, family.family), cx);
            cx.notify();
        }
    }

    fn size_button(
        &self,
        id: &'static str,
        name: &'static str,
        icon: IconName,
        size: Option<u16>,
        cx: &mut Context<Self>,
    ) -> Button {
        Button::new(id)
            .outline()
            .small()
            .icon(Icon::new(icon))
            .accessibility_label(name)
            .disabled(size.is_none())
            .on_click(cx.listener(move |this, _, _, cx| {
                if let Some(size) = size {
                    let role = this.role;
                    this.change(|a| set_style(a, role, |style| style.size = size), cx);
                }
            }))
    }
}

impl Render for FontPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // With large text in a low window, the list gives way to the size and weight under it.
        let rem = window.rem_size();
        let list_height = (window.viewport_size().height - rem * REST_HEIGHT)
            .clamp(rem * FAMILY_HEIGHT * 2.0, rem * LIST_HEIGHT);
        let theme = OxideTheme::read(cx);
        let p = theme.palette;
        let current = theme.appearance.font_family(self.role).to_string();
        let size = theme.appearance.font_style(self.role).size;
        let list = self.families(cx);
        let count = list.len();
        let highlighted_line = line_of(&list, &self.highlighted);
        let highlighted_name = list.get(highlighted_line).map(Family::spoken_name);
        let query = Query::new(&self.search.read(cx).value());
        let settings = self.settings.upgrade();
        let (loading, error) = settings.map_or((false, None), |settings| {
            let fonts = &settings.read(cx).fonts;
            (fonts.loading, fonts.error)
        });

        v_flex()
            .id("settings-font-panel")
            .test_support()
            .w(rems(PANEL_WIDTH))
            .gap(rems(0.75))
            .capture_action(cx.listener(|this, _: &MoveDown, _, cx| this.step(true, cx)))
            .capture_action(cx.listener(|this, _: &MoveUp, _, cx| this.step(false, cx)))
            .on_action(cx.listener(|this, _: &Escape, window, cx| {
                let settings = this.settings.clone();
                window.defer(cx, move |window, cx| {
                    let _updated =
                        settings.update(cx, |settings, cx| settings.close_font_panel(window, cx));
                });
                cx.stop_propagation();
            }))
            .child(
                Input::new(&self.search)
                    .small()
                    .aria_label("Search fonts")
                    .prefix(
                        Icon::new(IconName::Search)
                            .xsmall()
                            .text_color(p.text_muted),
                    ),
            )
            // The focus stays in the search field, so a screen reader hears where the arrows are.
            .children(highlighted_name.map(|name| {
                div()
                    .id("settings-font-highlighted")
                    .test_support()
                    .role(Role::Status)
                    .aria_label(name)
                    .absolute()
                    .size_0()
            }))
            .child(
                div()
                    .id("settings-font-families")
                    .role(Role::ListBox)
                    .aria_label("Font family")
                    .h(list_height)
                    .w_full()
                    .when(count == 0, |families| {
                        families.child(note_text(p, "No fonts match.").p(rems(0.5)))
                    })
                    .child(
                        uniform_list(
                            "settings-font-list",
                            count,
                            cx.processor(move |_, range: std::ops::Range<usize>, _, cx| {
                                range
                                    .filter_map(|index| Some((index, list.get(index)?)))
                                    .map(|(index, family)| {
                                        let chosen = family.family == current;
                                        let on = index == highlighted_line;
                                        h_flex()
                                            .id(SharedString::from(format!(
                                                "settings-font-family-{}",
                                                family.family
                                            )))
                                            .test_support()
                                            .role(Role::ListBoxOption)
                                            .aria_label(family.spoken_name())
                                            .aria_selected(chosen)
                                            .w_full()
                                            .h(rems(FAMILY_HEIGHT))
                                            .px(rems(0.5))
                                            .gap(rems(0.5))
                                            .rounded(rems(0.375))
                                            .border_1()
                                            .border_color(if on {
                                                p.focus_ring
                                            } else {
                                                gpui_kit::transparent_black()
                                            })
                                            .when(chosen, |row| row.bg(p.element))
                                            .cursor_pointer()
                                            .hover(move |style| style.bg(p.element_hover))
                                            .text_size(rems(0.8125))
                                            .text_color(p.text)
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.pick(index, cx);
                                            }))
                                            .child(div().flex_1().min_w_0().truncate().child(
                                                highlighted(p, family.label.clone(), &query),
                                            ))
                                            .when(family.recommended, |row| {
                                                row.child(note_text(p, "Recommended").flex_none())
                                            })
                                            .when(chosen, |row| {
                                                row.child(
                                                    Icon::new(IconName::Check)
                                                        .size(rems(0.75))
                                                        .text_color(p.text_accent),
                                                )
                                            })
                                    })
                                    .collect::<Vec<_>>()
                            }),
                        )
                        .size_full()
                        .track_scroll(&self.scroll),
                    ),
            )
            .when(loading, |panel| {
                panel.child(note_text(p, "Looking for installed fonts…"))
            })
            .children(error.map(|error| error_text(p, error)))
            .child(
                h_flex()
                    .w_full()
                    .flex_wrap()
                    .justify_between()
                    .gap(rems(0.5))
                    .child(
                        h_flex()
                            .gap(rems(0.25))
                            .child(note_text(p, "Size").pr(rems(0.25)))
                            .child(self.size_button(
                                "settings-font-smaller",
                                "Smaller",
                                IconName::Minus,
                                size.checked_sub(1).filter(|size| *size >= *SIZES.start()),
                                cx,
                            ))
                            .child(
                                div()
                                    .id("settings-font-size")
                                    .test_support()
                                    .role(Role::Status)
                                    .aria_label(SharedString::from(format!("{size} px")))
                                    .min_w(rems(2.75))
                                    .text_center()
                                    .text_size(rems(0.8125))
                                    .text_color(p.text)
                                    .child(format!("{size} px")),
                            )
                            .child(self.size_button(
                                "settings-font-larger",
                                "Larger",
                                IconName::Plus,
                                Some(size + 1).filter(|size| *size <= *SIZES.end()),
                                cx,
                            )),
                    )
                    .child(
                        div().w(rems(8.0)).child(
                            Select::new(&self.weight)
                                .id("settings-font-weight")
                                .small()
                                .accessibility_label("Weight"),
                        ),
                    ),
            )
    }
}

impl SettingsView {
    pub(super) fn draw_font_control(
        &mut self,
        option: &'static OptionSpec,
        role: FontRole,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = SharedString::from(format!("settings-{:?}", option.id));
        let value = Self::font_value(role, cx);
        let panel = self
            .font_panel
            .as_ref()
            .filter(|(open, _)| *open == role)
            .map(|(_, panel)| panel.clone());
        let focus = self.control_handle(id.clone(), cx).tab_stop(true);
        let view = cx.entity().downgrade();
        Popover::new(SharedString::from(format!("{id}-panel")))
            .anchor(Anchor::TopRight)
            .open(panel.is_some())
            .on_open_change(move |open, window, cx| {
                // The view may be gone with the window.
                let _updated = view.update(cx, |this, cx| {
                    if *open {
                        this.open_font_panel(role, window, cx);
                    } else {
                        this.close_font_panel(window, cx);
                    }
                });
            })
            .trigger(
                Button::new(id)
                    .outline()
                    .small()
                    .track_focus(&focus)
                    .label(value.clone())
                    .dropdown_caret(true)
                    .accessibility_label(format!("{}: {value}", option.label)),
            )
            .content(move |_, _, _| div().children(panel.clone()))
            .into_any_element()
    }

    fn open_font_panel(&mut self, role: FontRole, window: &mut Window, cx: &mut Context<Self>) {
        let settings = cx.entity();
        let panel = cx.new(|cx| FontPanel::new(role, &settings, window, cx));
        let search = panel.read(cx).search.read(cx).focus_handle(cx);
        self.font_panel = Some((role, panel));
        // After the popover has taken the focus for itself.
        window.defer(cx, move |window, cx| search.focus(window, cx));
        self.load_fonts(cx);
        cx.notify();
    }

    pub(super) fn close_font_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((role, _)) = self.font_panel.take()
            && let Some(option) = crate::catalogue::OPTIONS
                .iter()
                .find(|option| option.control == crate::catalogue::Control::Font(role))
        {
            self.control_handle(format!("settings-{:?}", option.id), cx)
                .focus(window, cx);
        }
        cx.notify();
    }

    fn load_fonts(&mut self, cx: &mut Context<Self>) {
        if self.fonts.loading || self.fonts.families.is_some() {
            return;
        }
        self.fonts.loading = true;
        self.fonts.error = None;
        run_core(
            cx,
            |_| oxide_core::system_fonts(),
            |this, families, cx| {
                this.fonts.loading = false;
                if families.is_empty() {
                    this.fonts.error = Some("No other fonts were found on this computer.");
                } else {
                    this.fonts.families = Some(families);
                }
                cx.notify();
            },
        )
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn labels(list: &[Family]) -> Vec<&str> {
        list.iter().map(|family| family.label.as_str()).collect()
    }

    #[test]
    fn recommended_fonts_come_first_and_installed_ones_follow() {
        let installed: Vec<String> = ["Avenir", "inter", "Fira Code"].map(String::from).into();
        let list = families(FontRole::Ui, "Inter", &installed, &Query::default());
        assert_eq!(list[0].label, "Inter");
        assert!(list[0].recommended && list[1].recommended);
        assert_eq!(labels(&list[2..]), ["Avenir", "Fira Code"]);
        assert!(!list[2].recommended);
    }

    #[test]
    fn a_font_in_use_that_is_not_installed_is_still_listed() {
        let list = families(FontRole::Code, "Berkeley Mono", &[], &Query::default());
        assert_eq!(list[0].label, "JetBrains Mono");
        assert_eq!(labels(&list[2..]), ["Berkeley Mono"]);
    }

    #[test]
    fn the_font_in_use_keeps_its_place_and_the_arrows_stay_on_it() {
        let installed: Vec<String> = ["Avenir", "Fira Code", "Menlo Two"]
            .map(String::from)
            .into();
        let loading = families(FontRole::Ui, "Menlo Two", &[], &Query::default());
        assert_eq!(line_of(&loading, "Menlo Two"), 2);
        let before = families(FontRole::Ui, "Inter", &installed, &Query::default());
        let after = families(FontRole::Ui, "Menlo Two", &installed, &Query::default());
        assert_eq!(labels(&before), labels(&after));
        assert_eq!(line_of(&after, "Menlo Two"), 4);
        assert_eq!(line_of(&after, "Not there"), 0);
    }

    #[test]
    fn the_search_filters_every_family() {
        let installed: Vec<String> = ["Fira Code", "Fira Sans"].map(String::from).into();
        let list = families(
            FontRole::Code,
            "JetBrains Mono",
            &installed,
            &Query::new("fira c"),
        );
        assert_eq!(labels(&list), ["Fira Code"]);
    }

    #[test]
    fn the_reading_font_starts_from_the_interface_font() {
        let mut appearance = Appearance::default();
        appearance.typography.ui.size = 15;
        set_style(&mut appearance, FontRole::Surfaces, |style| {
            style.weight = 600
        });
        let style = appearance.font_style(FontRole::Surfaces);
        assert_eq!((style.size, style.weight), (15, 600));
        assert_eq!(appearance.typography.ui.weight, 400);
    }
}
