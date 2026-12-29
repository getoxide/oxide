//! The page beside the navigation: a title, then groups of rows, or the results of a search in the
//! same shape.

use gpui_kit::component::scroll::Scrollbar;
use gpui_kit::component::{Icon, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, Context, Div, FontWeight, InteractiveElement as _, IntoElement,
    ParentElement as _, Role, SharedString, StatefulInteractiveElement as _, Styled as _,
    TestSupportExt as _, Window, div, relative, rems,
};
use oxide_ui::preferences::{AutoSaveOption, oxygen_unavailable};
use oxide_ui::shortcuts::{
    SHORTCUT_RECORDER_CONTEXT, ShortcutActionId, ShortcutCategory, ShortcutsGlobal,
};
use oxide_ui::theme::{OxidePalette, OxideTheme};

use super::SettingsView;
use super::values::options_of;
use crate::catalogue::{Control, OptionId, OptionSpec, Query, SettingsPage, search};
use crate::components::{
    ButtonKind, Place, button, card_row, controls, error_text, highlighted, label, note_text, row,
};
use crate::shortcuts::{ShortcutItem, category_name, shortcut_groups};

/// The widest the options grow, in rems.
const COLUMN_WIDTH: f32 = 48.0;

/// One entry of the page, in the order it is drawn. An option that is a block draws several rows.
enum Line {
    Title(SettingsPage),
    ResultsTitle(String),
    NoResults(String),
    /// The category filter of the Shortcuts page.
    Filter,
    Group(SharedString),
    Option(OptionId),
    Shortcut(ShortcutItem),
    /// A page a search found by name.
    Page(SettingsPage),
}

/// Something drawn on the page: a row of a card, or what stands between cards.
pub(super) enum Drawn {
    Row(AnyElement),
    Between(AnyElement),
}

fn shortcut_lines(
    prefix: &str,
    groups: Vec<(ShortcutCategory, Vec<ShortcutItem>)>,
) -> impl Iterator<Item = Line> {
    groups.into_iter().flat_map(move |(category, items)| {
        let heading = format!("{prefix}{}", category_name(category));
        std::iter::once(Line::Group(heading.into())).chain(items.into_iter().map(Line::Shortcut))
    })
}

impl SettingsView {
    fn page_lines(&self, page: SettingsPage, cx: &App) -> Vec<Line> {
        let mut lines = vec![Line::Title(page)];
        if page == SettingsPage::Shortcuts {
            lines.push(Line::Filter);
            lines.extend(shortcut_lines(
                "",
                shortcut_groups(
                    cx.global::<ShortcutsGlobal>(),
                    self.shortcut_filter,
                    "",
                    cfg!(target_os = "macos"),
                ),
            ));
            return lines;
        }
        let mut group = None;
        for option in options_of(page).filter(|option| self.is_shown(option.id)) {
            if group != Some(option.group) {
                group = Some(option.group);
                lines.push(Line::Group(option.group.into()));
            }
            lines.push(Line::Option(option.id));
        }
        lines
    }

    /// Which line of `page` names `group`, for pages whose lines before it are single rows.
    pub(super) fn group_line(&self, page: SettingsPage, group: &str) -> Option<usize> {
        let mut index = 1;
        let mut current = None;
        for option in options_of(page).filter(|option| self.is_shown(option.id)) {
            if current != Some(option.group) {
                current = Some(option.group);
                if option.group == group {
                    return Some(index);
                }
                index += 1;
            }
            index += 1;
        }
        None
    }

    fn result_lines(&self, query: &Query, cx: &App) -> Vec<Line> {
        let text = self.search.read(cx).value().trim().to_string();
        let mut lines = Vec::new();
        let pages: Vec<_> = SettingsPage::ALL
            .into_iter()
            .filter(|page| query.matches([page.label()]))
            .collect();
        if !pages.is_empty() {
            lines.push(Line::Group("Pages".into()));
            lines.extend(pages.into_iter().map(Line::Page));
        }

        let mut options = Vec::new();
        let mut group = None;
        for option in search(query) {
            if group != Some((option.page, option.group)) {
                group = Some((option.page, option.group));
                options.push(Line::Group(
                    format!("{} › {}", option.page.label(), option.group).into(),
                ));
            }
            options.push(Line::Option(option.id));
        }
        let shortcuts = shortcut_lines(
            "Shortcuts › ",
            shortcut_groups(
                cx.global::<ShortcutsGlobal>(),
                None,
                &text,
                cfg!(target_os = "macos"),
            ),
        );
        if self.page == SettingsPage::Shortcuts {
            lines.extend(shortcuts);
            lines.extend(options);
        } else {
            lines.extend(options);
            lines.extend(shortcuts);
        }
        if lines.is_empty() {
            return vec![Line::NoResults(text)];
        }
        lines.insert(0, Line::ResultsTitle(text));
        lines
    }

    /// The shortcuts on screen that can be changed, from top to bottom.
    pub(super) fn shown_shortcuts(&self, cx: &App) -> Vec<ShortcutActionId> {
        let query = self.query(cx);
        let lines = if query.is_empty() {
            self.page_lines(self.page, cx)
        } else {
            self.result_lines(&query, cx)
        };
        let mut shown = Vec::new();
        for line in lines {
            match line {
                Line::Shortcut(ShortcutItem::Single(row)) => shown.push(row.id),
                Line::Shortcut(ShortcutItem::Range {
                    range,
                    rows,
                    found_inside,
                    ..
                }) if found_inside || self.open_ranges.contains(&range) => {
                    shown.extend(rows.into_iter().map(|row| row.id));
                }
                _ => {}
            }
        }
        shown
    }

    pub(super) fn render_page(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let query = self.query(cx);
        let lines = if query.is_empty() {
            self.page_lines(self.page, cx)
        } else {
            self.result_lines(&query, cx)
        };
        let mut drawn = Vec::new();
        for line in lines {
            self.draw_line(line, &query, &mut drawn, window, cx);
        }
        while self.line_focus.len() < drawn.len() {
            self.line_focus.push(cx.focus_handle());
        }

        let p = OxideTheme::read(cx).palette;
        let is_row: Vec<bool> = drawn
            .iter()
            .map(|line| matches!(line, Drawn::Row(_)))
            .collect();
        let children = drawn.into_iter().enumerate().map(|(index, line)| {
            let content = match line {
                Drawn::Row(content) => {
                    let place = Place {
                        first: index == 0 || !is_row[index - 1],
                        last: is_row.get(index + 1) != Some(&true),
                    };
                    card_row(p, place, content)
                }
                Drawn::Between(content) => content,
            };
            div()
                .track_focus(&self.line_focus[index])
                .flex_none()
                .w_full()
                .max_w(rems(COLUMN_WIDTH))
                .mx_auto()
                .px(rems(2.0))
                .child(content)
        });

        div()
            .id("settings-content")
            .test_support()
            .relative()
            .flex_1()
            .min_w_0()
            .h_full()
            .track_focus(&self.content_focus)
            .child(
                div()
                    .size_full()
                    .track_focus(&self.record_focus)
                    .when(self.recording.is_some(), |page| {
                        page.key_context(SHORTCUT_RECORDER_CONTEXT)
                    })
                    .child(
                        v_flex()
                            .id("settings-page-scroll")
                            .size_full()
                            .overflow_y_scroll()
                            .track_scroll(&self.scroll)
                            .children(children)
                            .child(div().flex_none().h(rems(4.0))),
                    ),
            )
            .child(Scrollbar::vertical(&self.scroll))
            .into_any_element()
    }

    fn draw_line(
        &mut self,
        line: Line,
        query: &Query,
        drawn: &mut Vec<Drawn>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let p = OxideTheme::read(cx).palette;
        match line {
            Line::Title(page) => drawn.push(Drawn::Between(self.draw_title(page, window, cx))),
            Line::ResultsTitle(text) => drawn.push(Drawn::Between(
                self.heading(p, format!("Results for “{text}”"))
                    .id("settings-results")
                    .test_support()
                    .pt(rems(2.5))
                    .into_any_element(),
            )),
            Line::NoResults(text) => drawn.push(Drawn::Between(
                v_flex()
                    .id("settings-no-results")
                    .test_support()
                    .role(Role::Status)
                    .aria_label(SharedString::from(format!("No settings match “{text}”")))
                    .pt(rems(2.5))
                    .gap(rems(0.5))
                    .child(self.heading(p, format!("No settings match “{text}”")))
                    .child(
                        self.lead("Try a simpler word, such as font, save or shell.")
                            .text_color(p.text_muted),
                    )
                    .into_any_element(),
            )),
            Line::Filter => {
                drawn.push(Drawn::Between(self.draw_shortcut_filter(window, cx)));
            }
            Line::Group(name) => drawn.push(Drawn::Between(
                div()
                    .pt(rems(2.0))
                    .pb(rems(0.625))
                    .child(
                        div()
                            .id(SharedString::from(format!("settings-group-{name}")))
                            .test_support()
                            .role(Role::Heading)
                            .aria_level(2)
                            .aria_label(name.clone())
                            .text_size(rems(0.9375))
                            .line_height(relative(1.4))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(p.text_bright)
                            .child(highlighted(p, name, query)),
                    )
                    .into_any_element(),
            )),
            Line::Page(page) => drawn.push(Drawn::Row(row(
                h_flex()
                    .flex_1()
                    .min_w(rems(13.0))
                    .gap(rems(0.75))
                    .child(
                        Icon::new(page.icon())
                            .size(rems(1.0))
                            .text_color(p.text_muted),
                    )
                    .child(
                        label(p, highlighted(p, page.label(), query))
                            .child(note_text(p, page.lead())),
                    ),
                button(
                    p,
                    SharedString::from(format!("settings-open-{}", page.label())),
                    format!("Open {}", page.label()),
                    ButtonKind::Normal,
                    false,
                    Self::click(cx, move |this, window, cx| {
                        this.show_page(page, window, cx);
                        this.focus(window, cx);
                    }),
                    window,
                    cx,
                ),
            ))),
            Line::Shortcut(item) => self.draw_shortcut(item, query, drawn, window, cx),
            Line::Option(id) => match id {
                OptionId::Updates => self.draw_updates(drawn, window, cx),
                OptionId::OtherFonts => {
                    let content = self.draw_other_fonts(query, window, cx);
                    drawn.push(Drawn::Row(content));
                }
                OptionId::LanguageServers => self.draw_languages(drawn, window, cx),
                OptionId::ScanFolders => self.draw_scan_folders(drawn, window, cx),
                OptionId::GithubAccount => self.draw_github_account(drawn, window, cx),
                OptionId::CommandLineTools => self.draw_tools(drawn, window, cx),
                _ => {
                    let content = self.draw_option(id.spec(), query, window, cx);
                    drawn.push(Drawn::Row(content));
                }
            },
        }
    }

    fn heading(&self, p: OxidePalette, text: impl Into<SharedString>) -> Div {
        div()
            .min_w_0()
            .text_size(rems(1.625))
            .line_height(relative(1.25))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(p.text_bright)
            .child(text.into())
    }

    fn lead(&self, text: &'static str) -> Div {
        div()
            .text_size(rems(0.875))
            .line_height(relative(1.5))
            .child(text)
    }

    fn draw_title(
        &mut self,
        page: SettingsPage,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = OxideTheme::read(cx).palette;
        let name = page.label();
        let reset = self.page_changed(page, cx).then(|| {
            button(
                p,
                "settings-reset-page",
                format!("Reset {name}"),
                ButtonKind::Normal,
                false,
                Self::click(cx, move |this, window, cx| {
                    this.reset_page(page, window, cx);
                    // The button goes away with the last change.
                    this.focus(window, cx);
                }),
                window,
                cx,
            )
        });
        h_flex()
            .id(SharedString::from(format!("settings-page-{name}")))
            .test_support()
            .w_full()
            .pt(rems(2.5))
            .gap(rems(1.0))
            .items_start()
            .justify_between()
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap(rems(0.375))
                    .child(
                        self.heading(p, name)
                            .id("settings-page-title")
                            .test_support()
                            .role(Role::Heading)
                            .aria_level(1)
                            .aria_label(name),
                    )
                    .child(self.lead(page.lead()).text_color(p.text_muted)),
            )
            .children(reset.map(|reset| div().flex_none().pt(rems(0.25)).child(reset)))
            .into_any_element()
    }

    /// What the row says under the option's name.
    fn note(&self, option: &OptionSpec, cx: &App) -> Option<&'static str> {
        match option.id {
            OptionId::Oxygen if oxygen_unavailable(cx) => {
                Some("This computer can't be kept awake.")
            }
            // Only search shows it then: on its page the option appears with the choice it needs.
            OptionId::AutoSaveDelay
                if self.code_settings.auto_save != AutoSaveOption::AfterDelay =>
            {
                Some("Used when files are saved automatically after a pause.")
            }
            _ => option.note,
        }
    }

    fn option_error(&self, id: OptionId) -> Option<String> {
        match id.spec().control {
            // On Appearance the theme, the first row, says it once.
            Control::Font(_) if id.spec().page != SettingsPage::Appearance => {
                self.appearance_error.clone()
            }
            Control::Shell => self.terminal.error.clone(),
            Control::Number => self.terminal.upload_error.clone(),
            _ if id == OptionId::Theme => self.appearance_error.clone(),
            _ => None,
        }
    }

    fn draw_option(
        &mut self,
        option: &'static OptionSpec,
        query: &Query,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = OxideTheme::read(cx).palette;
        let id = option.id;
        let reset = self
            .is_changed(id, cx)
            .then(|| self.draw_reset(option, window, cx));
        let control = self.draw_control(option, query, window, cx);
        let text = label(p, highlighted(p, option.label, query))
            .children(self.note(option, cx).map(|note| {
                div()
                    .id(SharedString::from(format!("settings-note-{id:?}")))
                    .test_support()
                    .role(Role::Label)
                    .aria_label(note)
                    .child(note_text(p, highlighted(p, note, query)))
            }))
            .children(self.option_error(id).map(|error| error_text(p, error)));
        let content = if id == OptionId::Theme {
            v_flex()
                .w_full()
                .gap(rems(0.75))
                .child(
                    h_flex()
                        .w_full()
                        .min_h(rems(1.5))
                        .child(text)
                        .children(reset),
                )
                .child(control)
                .into_any_element()
        } else {
            row(text, controls().children(reset).child(control))
        };
        div()
            .id(SharedString::from(format!("settings-row-{id:?}")))
            .test_support()
            .w_full()
            .child(content)
            .into_any_element()
    }

    /// Appearance leads to the fonts that live on the pages of what they change.
    fn draw_other_fonts(
        &mut self,
        query: &Query,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = OxideTheme::read(cx).palette;
        let option = OptionId::OtherFonts.spec();
        let mut buttons = controls();
        for (id, text, page) in [
            (
                "settings-to-terminal-font",
                "Terminal font",
                SettingsPage::Terminal,
            ),
            ("settings-to-editor-font", "Editor font", SettingsPage::Code),
        ] {
            buttons = buttons.child(button(
                p,
                id,
                text,
                ButtonKind::Normal,
                false,
                Self::click(cx, move |this, window, cx| {
                    this.show_page(page, window, cx);
                    this.focus(window, cx);
                }),
                window,
                cx,
            ));
        }
        row(
            label(p, highlighted(p, option.label, query)).children(
                option
                    .note
                    .map(|note| note_text(p, highlighted(p, note, query))),
            ),
            buttons,
        )
    }
}
