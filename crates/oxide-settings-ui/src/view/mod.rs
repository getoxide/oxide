//! Retained [`SettingsView`]: Settings over the whole window, with their own navigation, one page at
//! a time and a search over all of them.
//!
//! What the pages hold comes from [`crate::catalogue`]; the modules here read and write the values
//! (`values`), draw the frame (`navigation`, `page`, `controls`) and own the parts that load from
//! Core (`terminal`, `projects`, `languages`, `github`, `updates`).

mod controls;
mod font_panel;
mod github;
mod languages;
mod navigation;
mod page;
mod projects;
mod shortcut_rows;
mod terminal;
mod updates;
mod values;

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use gpui_kit::component::IndexPath;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::select::{SearchableVec, SelectEvent, SelectItem, SelectState};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyView, App, AppContext as _, Context, Entity, FocusHandle, Focusable as _,
    InteractiveElement as _, IntoElement, KeyDownEvent, ParentElement as _, Render, ScrollHandle,
    SharedString, Styled as _, Subscription, Task, TestSupportExt as _, Window,
};
use oxide_core::DEFAULT_SSH_UPLOAD_MAX_MB;
use oxide_ui::bridge::CoreGlobal;
use oxide_ui::preferences::{
    self, CodeEditorSettings, CursorMovementSetting, FooterShown, Oxygen, OxygenUnavailable,
    ServersOutside,
};
use oxide_ui::shortcuts::{
    SETTINGS_CONTEXT, SettingsTab, SettingsTabPrev, ShortcutActionId, ShortcutCategory,
    ShortcutsGlobal,
};
use oxide_ui::theme::{FontRole, OxideTheme, THEME_SYSTEM, apply_theme};
use oxide_ui::updates::UpdatesGlobal;

use crate::catalogue::{Control, MAX_SIDE_BY_SIDE, OPTIONS, OptionId, Query, search};
use crate::shortcuts::ShortcutRange;
use font_panel::FontPanel;

pub use crate::catalogue::SettingsPage;
pub use navigation::navigation_text_width;
pub use updates::package_manager_command;

pub type SettingsCallback = Rc<dyn Fn(&mut Window, &mut App)>;

/// Invoked with every Project once a rescan has indexed them.
pub type ProjectsChangedCallback = Rc<dyn Fn(Vec<oxide_core::ProjectSummary>, &mut App)>;

/// One choice of a menu; its value is its index in the catalogue.
#[derive(Clone)]
struct MenuChoice {
    label: SharedString,
    index: usize,
}

impl SelectItem for MenuChoice {
    type Value = usize;

    fn title(&self) -> SharedString {
        self.label.clone()
    }

    fn value(&self) -> &usize {
        &self.index
    }
}

type Menu = Entity<SelectState<SearchableVec<MenuChoice>>>;
type MenuEvent = SelectEvent<SearchableVec<MenuChoice>>;

fn menu_choices(labels: impl IntoIterator<Item = impl Into<SharedString>>) -> Vec<MenuChoice> {
    labels
        .into_iter()
        .enumerate()
        .map(|(index, label)| MenuChoice {
            label: label.into(),
            index,
        })
        .collect()
}

fn new_menu(
    choices: Vec<MenuChoice>,
    selected: Option<usize>,
    window: &mut Window,
    cx: &mut App,
) -> Menu {
    cx.new(|cx| {
        SelectState::new(
            SearchableVec::new(choices),
            selected.map(|index| IndexPath::default().row(index)),
            window,
            cx,
        )
        .searchable(false)
    })
}

/// Settings, mounted over the whole window under the title bar.
pub struct SettingsView {
    page: SettingsPage,
    search: Entity<InputState>,
    /// The Footer, which the shell lends while Settings hide the sidebar it sits in.
    footer: Option<AnyView>,
    /// The pages whose values Core has been asked for.
    loaded: HashSet<SettingsPage>,

    code_settings: CodeEditorSettings,
    /// The font or theme that could not be saved, and why.
    appearance_error: Option<(OptionId, String)>,
    /// The options with more choices than fit side by side.
    menus: HashMap<OptionId, Menu>,
    font_panel: Option<(FontRole, Entity<FontPanel>)>,
    fonts: font_panel::InstalledFonts,

    terminal: terminal::TerminalPage,
    projects: projects::ProjectsPage,
    languages: languages::LanguagesPage,
    github: github::GithubPage,

    shortcut_filter: Option<ShortcutCategory>,
    open_ranges: HashSet<ShortcutRange>,
    recording: Option<ShortcutActionId>,
    shortcut_error: Option<String>,

    copied_update_command: bool,
    _copy_reset_task: Option<Task<()>>,

    /// Holds everything in Settings.
    focus_handle: FocusHandle,
    page_focus: [FocusHandle; SettingsPage::ALL.len()],
    content_focus: FocusHandle,
    /// Holds the focus while a shortcut is recorded.
    record_focus: FocusHandle,
    /// The handles of controls that move the focus among themselves, by element id.
    control_focus: HashMap<SharedString, FocusHandle>,
    /// One handle per line of the page, to tell which line holds the focus.
    line_focus: Vec<FocusHandle>,
    scroll: ScrollHandle,
    navigation_scroll: ScrollHandle,
    on_close: SettingsCallback,
    on_code_settings_changed: SettingsCallback,
    _subscriptions: Vec<Subscription>,
}

impl SettingsView {
    pub fn new(
        on_close: SettingsCallback,
        on_code_settings_changed: SettingsCallback,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let storage = CoreGlobal::read(cx).storage.clone();
        let update_model = UpdatesGlobal::read(cx).model.clone();
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search settings"));
        let upload_limit = cx.new(|cx| {
            let mut input = InputState::new(window, cx);
            input.set_value(DEFAULT_SSH_UPLOAD_MAX_MB.to_string(), window, cx);
            input
        });
        let record_focus = cx.focus_handle();

        let mut subscriptions = vec![
            cx.subscribe_in(
                &search,
                window,
                |this, _, event: &InputEvent, window, cx| {
                    if matches!(event, InputEvent::Change) {
                        this.search_changed(window, cx);
                    }
                },
            ),
            cx.subscribe(&upload_limit, |this, input, event: &InputEvent, cx| {
                if matches!(
                    event,
                    InputEvent::Change | InputEvent::PressEnter { .. } | InputEvent::Blur
                ) {
                    let typed = input.read(cx).value().to_string();
                    this.apply_upload_limit(&typed, cx);
                }
            }),
            cx.on_blur(&record_focus, window, |this, _, cx| {
                if this.recording.take().is_some() {
                    this.shortcut_error = None;
                    cx.notify();
                }
            }),
            cx.observe(&update_model, |_, _, cx| cx.notify()),
            cx.observe_global::<OxideTheme>(|_, cx| cx.notify()),
            cx.observe_global::<ShortcutsGlobal>(|_, cx| cx.notify()),
            cx.observe_global::<CursorMovementSetting>(|_, cx| cx.notify()),
            cx.observe_global::<preferences::PanelHover>(|_, cx| cx.notify()),
            cx.observe_global::<FooterShown>(|_, cx| cx.notify()),
            cx.observe_global::<Oxygen>(|_, cx| cx.notify()),
            cx.observe_global::<OxygenUnavailable>(|_, cx| cx.notify()),
            cx.observe_global::<ServersOutside>(|_, cx| cx.notify()),
            window.observe_window_appearance(|_, cx| {
                let appearance = OxideTheme::read(cx).appearance.clone();
                if appearance.theme_name == THEME_SYSTEM {
                    apply_theme(appearance, cx);
                }
            }),
        ];

        let mut menus = HashMap::new();
        for option in OPTIONS {
            let choices = match option.control {
                Control::Choice(choices) if choices.len() > MAX_SIDE_BY_SIDE => choices,
                Control::Shell => &[],
                _ => continue,
            };
            let id = option.id;
            let menu = new_menu(menu_choices(choices.iter().copied()), None, window, cx);
            subscriptions.push(cx.subscribe_in(
                &menu,
                window,
                move |this, _, event: &MenuEvent, window, cx| {
                    if let SelectEvent::Confirm(Some(index)) = event {
                        this.set_choice(id, *index, window, cx);
                    }
                },
            ));
            menus.insert(id, menu);
        }

        let view = Self {
            page: SettingsPage::General,
            search,
            footer: None,
            loaded: HashSet::new(),
            code_settings: preferences::code_editor(&storage),
            appearance_error: None,
            menus,
            font_panel: None,
            fonts: font_panel::InstalledFonts::default(),
            terminal: terminal::TerminalPage::new(upload_limit, window.window_handle()),
            projects: projects::ProjectsPage::default(),
            languages: languages::LanguagesPage::new(window, cx),
            github: github::GithubPage::default(),
            shortcut_filter: None,
            open_ranges: HashSet::new(),
            recording: None,
            shortcut_error: None,
            copied_update_command: false,
            _copy_reset_task: None,
            focus_handle: cx.focus_handle(),
            page_focus: SettingsPage::ALL.map(|_| cx.focus_handle()),
            content_focus: cx.focus_handle(),
            record_focus,
            control_focus: HashMap::new(),
            line_focus: Vec::new(),
            scroll: ScrollHandle::new(),
            navigation_scroll: ScrollHandle::new(),
            on_close,
            on_code_settings_changed,
            _subscriptions: subscriptions,
        };
        view.sync_menus(window, cx);
        view
    }

    /// Registers a listener invoked with every Project after a rescan indexes them.
    pub fn set_on_projects_changed(&mut self, callback: ProjectsChangedCallback) {
        self.projects.on_changed = Some(callback);
    }

    /// Sets the Footer to draw under the navigation while *Show footer* is on.
    pub fn set_footer(&mut self, footer: AnyView) {
        self.footer = Some(footer);
    }

    /// Prepares Settings each time they open: the last page, up to date and without a search.
    pub fn opened(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.clear_search(window, cx);
        // Tools may have been installed and accounts signed in since.
        self.loaded.clear();
        self.load(self.page, window, cx);
    }

    /// The page open under any search.
    pub fn page(&self) -> SettingsPage {
        self.page
    }

    /// Focuses the open page in the navigation, in view.
    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        self.navigation_scroll
            .scroll_to_item(navigation::entry_index(self.page));
        self.page_focus[self.page as usize].focus(window, cx);
    }

    pub fn focus_handle(&self) -> &FocusHandle {
        &self.focus_handle
    }

    /// Focuses the search field, for the platform's Find shortcut.
    pub fn focus_search(&self, window: &mut Window, cx: &mut App) {
        let search = self.search.read(cx).focus_handle(cx);
        search.focus(window, cx);
    }

    /// Opens `page` from its top, ending any search.
    pub fn show_page(&mut self, page: SettingsPage, window: &mut Window, cx: &mut Context<Self>) {
        self.clear_search(window, cx);
        self.leave_page();
        self.page = page;
        self.load(page, window, cx);
        cx.notify();
    }

    /// Opens General with the Updates group in view.
    pub fn show_updates(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.show_page(SettingsPage::General, window, cx);
        if let Some(line) =
            self.group_line(SettingsPage::General, OptionId::Updates.spec().group, cx)
        {
            self.scroll.scroll_to_top_of_item(line);
        }
    }

    fn escape(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.step_back(window, cx) {
            (self.on_close)(window, cx);
        }
    }

    /// What Esc ends before Settings themselves: the recording of a shortcut, else the open font
    /// panel, else the search. False when none is left and Settings should close.
    pub fn step_back(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.recording.is_some() {
            self.finish_recording(window, cx);
        } else if self.font_panel.is_some() {
            self.close_font_panel(window, cx);
        } else if !self.search.read(cx).value().is_empty() {
            let in_content = self.content_focus.contains_focused(window, cx);
            self.clear_search(window, cx);
            if in_content {
                self.focus(window, cx);
            }
        } else {
            return false;
        }
        true
    }

    fn query(&self, cx: &App) -> Query {
        Query::new(&self.search.read(cx).value())
    }

    fn clear_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.search.read(cx).value().is_empty() {
            return;
        }
        self.search
            .update(cx, |search, cx| search.set_value("", window, cx));
        self.search_changed(window, cx);
    }

    fn search_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.leave_page();
        let found: HashSet<SettingsPage> = search(&self.query(cx))
            .into_iter()
            .map(|option| option.page)
            .filter(|page| !self.loaded.contains(page))
            .collect();
        for page in found {
            self.load(page, window, cx);
        }
        cx.notify();
    }

    /// Ends what belongs to the lines on screen before others replace them.
    fn leave_page(&mut self) {
        self.recording = None;
        self.shortcut_error = None;
        self.font_panel = None;
        self.scroll
            .set_offset(gpui_kit::point(gpui_kit::px(0.0), gpui_kit::px(0.0)));
    }

    /// Asks Core for what `page` shows.
    fn load(&mut self, page: SettingsPage, window: &mut Window, cx: &mut Context<Self>) {
        self.loaded.insert(page);
        match page {
            SettingsPage::Terminal => self.load_terminal_settings(window, cx),
            SettingsPage::Languages => self.load_language_tools(cx),
            SettingsPage::Projects => self.load_scan_folders(cx),
            SettingsPage::Github => self.load_github(cx),
            SettingsPage::General
            | SettingsPage::Appearance
            | SettingsPage::Shortcuts
            | SettingsPage::Code => {}
        }
    }

    /// The focus handle of the control with element id `id`, the same one for as long as Settings
    /// live.
    fn control_handle(&mut self, id: impl Into<SharedString>, cx: &App) -> FocusHandle {
        self.control_focus
            .entry(id.into())
            .or_insert_with(|| cx.focus_handle())
            .clone()
    }

    fn input_focused(&self, window: &Window, cx: &App) -> bool {
        let [language, command] = self.languages.inputs();
        [
            &self.search,
            self.terminal.upload_limit(),
            language,
            command,
        ]
        .into_iter()
        .any(|input| input.read(cx).focus_handle(cx).is_focused(window))
    }

    /// Moves the focus into the page, to its first control.
    fn focus_content(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.content_focus.focus(window, cx);
        window.focus_next(cx);
        self.reveal_focus(window, cx);
    }

    /// Scrolls the line with the control `id` into view.
    fn reveal_control(&mut self, id: impl Into<SharedString>, window: &Window, cx: &App) {
        let control = self.control_handle(id, cx);
        if let Some(line) = self
            .line_focus
            .iter()
            .position(|line| line.contains(&control, window))
        {
            self.scroll.scroll_to_item(line);
        }
    }

    /// Scrolls the line that holds the focus into view.
    fn reveal_focus(&self, window: &Window, cx: &App) {
        if let Some(line) = self
            .line_focus
            .iter()
            .position(|line| line.contains_focused(window, cx))
        {
            self.scroll.scroll_to_item(line);
        }
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.recording.is_some() {
            self.record_key(event, window, cx);
            cx.stop_propagation();
            return;
        }
        if event.keystroke.modifiers.modified() {
            return;
        }
        match event.keystroke.key.as_str() {
            "escape" => {
                self.escape(window, cx);
                cx.stop_propagation();
            }
            "left"
                if self.content_focus.contains_focused(window, cx)
                    && !self.input_focused(window, cx) =>
            {
                self.focus(window, cx);
                cx.stop_propagation();
            }
            _ => {}
        }
    }
}

impl Render for SettingsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = OxideTheme::read(cx).palette;
        let navigation = self.render_navigation(window, cx);
        let page = self.render_page(window, cx);
        gpui_kit::component::h_flex()
            .id("settings-view")
            .test_support()
            .key_context(SETTINGS_CONTEXT)
            .track_focus(&self.focus_handle)
            .size_full()
            .items_start()
            .bg(p.background)
            .on_action(
                cx.listener(|this, _: &gpui_kit::component::input::Escape, window, cx| {
                    this.escape(window, cx);
                    cx.stop_propagation();
                }),
            )
            .on_action(cx.listener(|this, _: &SettingsTab, window, cx| {
                window.focus_next(cx);
                this.reveal_focus(window, cx);
                cx.stop_propagation();
            }))
            .on_action(cx.listener(|this, _: &SettingsTabPrev, window, cx| {
                window.focus_prev(cx);
                this.reveal_focus(window, cx);
                cx.stop_propagation();
            }))
            .on_key_down(cx.listener(Self::on_key_down))
            .child(navigation)
            .child(page)
    }
}

/// A text field of Settings, named for screen readers.
fn text_field(
    id: &'static str,
    name: &'static str,
    state: &Entity<InputState>,
    width: Option<f32>,
) -> impl IntoElement {
    use gpui_kit::component::Sizable as _;
    gpui_kit::div()
        .id(id)
        .test_support()
        .when_some(width, |field, width| {
            field.w(gpui_kit::rems(width)).flex_none()
        })
        .when(width.is_none(), |field| field.flex_1().min_w_0())
        .child(Input::new(state).small().aria_label(name))
}
