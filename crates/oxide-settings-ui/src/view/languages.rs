//! The language servers: which are installed, and the form that adds one or replaces a known one.

use gpui_kit::component::input::InputState;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AppContext as _, Context, Entity, FocusHandle, Focusable as _, IntoElement as _,
    ParentElement as _, SharedString, Styled as _, Window, rems,
};
use oxide_core::{LanguageServerConfig, LanguageTool};
use oxide_ui::bridge::CoreGlobal;
use oxide_ui::theme::OxideTheme;

use super::page::Drawn;
use super::{SettingsView, text_field};
use crate::components::{
    ButtonKind, ButtonText, PillKind, button, button_focus_handle, code_text, controls, error_text,
    label, note_text, pill, row,
};

pub(super) struct LanguagesPage {
    tools: Vec<LanguageTool>,
    language: Entity<InputState>,
    command: Entity<InputState>,
    /// Whether the form is open.
    adding: bool,
    /// The button that opens the form, which gets the focus back when it closes.
    open_focus: Option<FocusHandle>,
    status: Option<String>,
    error: Option<String>,
}

impl LanguagesPage {
    pub(super) fn new(window: &mut Window, cx: &mut Context<SettingsView>) -> Self {
        Self {
            tools: Vec::new(),
            language: cx.new(|cx| InputState::new(window, cx).placeholder("Language, such as go")),
            command: cx.new(|cx| InputState::new(window, cx).placeholder("Path or command")),
            adding: false,
            open_focus: None,
            status: None,
            error: None,
        }
    }

    pub(super) fn inputs(&self) -> [&Entity<InputState>; 2] {
        [&self.language, &self.command]
    }
}

impl SettingsView {
    pub(super) fn load_language_tools(&mut self, cx: &mut Context<Self>) {
        self.languages.tools = CoreGlobal::read(cx).core.language_tools();
        cx.notify();
    }

    fn open_server_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.languages.adding = true;
        self.languages.status = None;
        self.languages.error = None;
        let language = self.languages.language.read(cx).focus_handle(cx);
        language.focus(window, cx);
        cx.notify();
    }

    /// Closes the form and gives the focus back to the button that opens it.
    fn close_server_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.languages.adding = false;
        self.languages.error = None;
        for input in self.languages.inputs().map(Entity::clone) {
            input.update(cx, |input, cx| input.set_value("", window, cx));
        }
        if let Some(open) = &self.languages.open_focus {
            open.focus(window, cx);
        }
        cx.notify();
    }

    fn save_language_server(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let [language, command] = self
            .languages
            .inputs()
            .map(|input| input.read(cx).value().trim().to_string());
        let core = CoreGlobal::read(cx).core.clone();
        let config = LanguageServerConfig {
            command,
            args: Vec::new(),
            interpreter: None,
        };
        match core.configure_language_server(&language, config) {
            Ok(()) => {
                self.close_server_form(window, cx);
                self.languages.status = Some(format!(
                    "Added a language server for {}.",
                    language.to_ascii_lowercase()
                ));
                self.languages.tools = core.language_tools();
                (self.on_code_settings_changed)(window, cx);
            }
            Err(error) => self.languages.error = Some(error.to_string()),
        }
        cx.notify();
    }

    fn remove_language_server(
        &mut self,
        language: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let core = CoreGlobal::read(cx).core.clone();
        self.languages.status = None;
        self.languages.error = None;
        match core.remove_language_server(language) {
            Ok(()) => {
                self.languages.status =
                    Some(format!("Removed your language server for {language}."));
                self.languages.tools = core.language_tools();
                (self.on_code_settings_changed)(window, cx);
            }
            Err(error) => self.languages.error = Some(error.to_string()),
        }
        cx.notify();
    }

    pub(super) fn draw_languages(
        &mut self,
        drawn: &mut Vec<Drawn>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let p = OxideTheme::read(cx).palette;
        for (index, tool) in self.languages.tools.clone().into_iter().enumerate() {
            let place = tool
                .resolved_path
                .clone()
                .unwrap_or_else(|| tool.config.command.clone());
            let state = if tool.installed {
                pill(p, PillKind::Ok, "Ready", None)
            } else {
                pill(p, PillKind::Muted, "Not installed", None)
            };
            let language = tool.language.clone();
            let remove = tool.custom.then(|| {
                button(
                    p,
                    SharedString::from(format!("settings-lsp-remove-{index}")),
                    ButtonText::named("Remove", format!("Remove {} server", tool.language)),
                    ButtonKind::Normal,
                    false,
                    Self::click(cx, move |this, window, cx| {
                        this.remove_language_server(&language, window, cx);
                    }),
                    window,
                    cx,
                )
            });
            drawn.push(Drawn::Row(row(
                label(p, tool.name).child(code_text(p, place).truncate()),
                controls().child(state).children(remove),
            )));
        }

        let adding = self.languages.adding;
        self.languages.open_focus = Some(button_focus_handle("settings-lsp-add", window, cx));
        let text = label(p, "Another language")
            .child(note_text(
                p,
                "Add a server for a language that is not listed, or use another one for a language that is.",
            ))
            .children(
                self.languages
                    .status
                    .clone()
                    .map(|status| note_text(p, status)),
            )
            .when(!adding, |text| {
                text.children(
                    self.languages
                        .error
                        .clone()
                        .map(|error| error_text(p, error)),
                )
            });
        let open = (!adding).then(|| {
            button(
                p,
                "settings-lsp-add",
                "Add server…",
                ButtonKind::Normal,
                false,
                Self::click(cx, |this, window, cx| this.open_server_form(window, cx)),
                window,
                cx,
            )
        });
        let form = adding.then(|| {
            v_flex()
                .w_full()
                .gap(rems(0.5))
                .child(
                    h_flex()
                        .w_full()
                        .flex_wrap()
                        .gap(rems(0.5))
                        .child(text_field(
                            "settings-lsp-lang-input",
                            "Language",
                            &self.languages.language,
                            Some(11.0),
                        ))
                        .child(text_field(
                            "settings-lsp-path-input",
                            "Language server path or command",
                            &self.languages.command,
                            None,
                        )),
                )
                .children(
                    self.languages
                        .error
                        .clone()
                        .map(|error| error_text(p, error)),
                )
                .child(
                    h_flex()
                        .w_full()
                        .justify_end()
                        .gap(rems(0.5))
                        .child(button(
                            p,
                            "settings-lsp-cancel",
                            "Cancel",
                            ButtonKind::Normal,
                            false,
                            Self::click(cx, |this, window, cx| {
                                this.close_server_form(window, cx);
                            }),
                            window,
                            cx,
                        ))
                        .child(button(
                            p,
                            "settings-lsp-save",
                            "Add server",
                            ButtonKind::Primary,
                            false,
                            Self::click(cx, |this, window, cx| {
                                this.save_language_server(window, cx);
                            }),
                            window,
                            cx,
                        )),
                )
        });
        drawn.push(Drawn::Row(
            v_flex()
                .w_full()
                .gap(rems(0.75))
                .child(row(text, controls().children(open)))
                .children(form)
                .into_any_element(),
        ));
    }
}
