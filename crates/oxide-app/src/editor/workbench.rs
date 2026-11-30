//! Multi-tab Code workbench with `gpui-kit` `Editor`, optimistic saves, Quick Open,
//! Problems drawer, Language popover, and native LSP integration.

use std::collections::BTreeSet;
use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{
    Editor, EditorState, Input, InputEvent, InputState, Position as EditorPosition, TabSize,
};
use gpui_kit::component::{
    ActiveTheme as _, IconName, Sizable as _, StyledExt as _, WindowExt as _, h_flex,
    scroll::ScrollableElement as _, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, AppContext as _, ClipboardItem, Context, Entity, FocusHandle, InteractiveElement as _,
    IntoElement, KeyDownEvent, ParentElement as _, Render, SharedString,
    StatefulInteractiveElement as _, Styled as _, Subscription, TestSupportExt as _, Window, div,
    px,
};
use lsp_types::DiagnosticSeverity as LspSeverity;

use super::languages::{
    ALL_EDITOR_LANGUAGES, editor_language, language_display_label, server_language,
};
use super::lsp::{LanguageServerStatus, LspManager};
use super::settings::{CodeEditorSettings, LineNumbersOption, WordWrapOption};
use crate::bridge::{CoreGlobal, run_core};

struct EditorTab {
    path: String,
    preview: bool,
    loading: bool,
    saved_content: String,
    dirty: bool,
    binary: bool,
    truncated: bool,
    size: u64,
    language_override: Option<String>,
    pending_load: Option<String>,
    pending_jump: Option<(u32, u32)>,
    editor_state: Entity<EditorState>,
    _sub: Subscription,
}

impl EditorTab {
    fn effective_language(&self) -> String {
        self.language_override
            .clone()
            .unwrap_or_else(|| editor_language(&self.path).to_string())
    }
}

struct QuickOpenState {
    input: Entity<InputState>,
    results: Vec<String>,
    selected: usize,
    _sub: Subscription,
}

type MaximizeCallback = Rc<dyn Fn(&mut Window, &mut App)>;

/// Retained per-Project multi-tab Code workbench.
pub struct CodeWorkbenchView {
    project_id: u32,
    root_path: String,
    lsp: LspManager,
    tabs: Vec<EditorTab>,
    active_path: Option<String>,
    problems_open: bool,
    quick_open: Option<QuickOpenState>,
    language_popover_open: bool,
    dismissed_notices: BTreeSet<String>,
    installing_language: Option<String>,
    install_progress: Option<String>,
    save_error: Option<String>,
    settings: CodeEditorSettings,
    maximized_code: bool,
    focus_handle: FocusHandle,
    on_toggle_maximize: MaximizeCallback,
}

impl CodeWorkbenchView {
    pub fn new(
        project_id: u32,
        root_path: String,
        on_toggle_maximize: MaximizeCallback,
        cx: &mut Context<Self>,
    ) -> Self {
        let storage = CoreGlobal::read(cx).storage.clone();
        let settings = CodeEditorSettings::load(&storage);
        let weak = cx.entity().downgrade();
        let lsp = LspManager::new(
            project_id,
            root_path.clone(),
            std::sync::Arc::new(move |cx| {
                let _updated = weak.update(cx, |this, cx| {
                    this.sync_lsp_to_tabs(cx);
                    cx.notify();
                });
            }),
        );

        Self {
            project_id,
            root_path,
            lsp,
            tabs: Vec::new(),
            active_path: None,
            problems_open: false,
            quick_open: None,
            language_popover_open: false,
            dismissed_notices: BTreeSet::new(),
            installing_language: None,
            install_progress: None,
            save_error: None,
            settings,
            maximized_code: false,
            focus_handle: cx.focus_handle(),
            on_toggle_maximize,
        }
    }

    pub fn project_id(&self) -> u32 {
        self.project_id
    }

    pub fn active_path(&self) -> Option<&str> {
        self.active_path.as_deref()
    }

    pub fn active_editor_state(&self) -> Option<&Entity<EditorState>> {
        self.active_tab().map(|t| &t.editor_state)
    }

    pub fn is_active_dirty(&self) -> bool {
        self.active_tab().is_some_and(|t| t.dirty)
    }

    pub fn dirty_count(&self) -> usize {
        self.tabs.iter().filter(|t| t.dirty).count()
    }

    pub fn set_maximized_code(&mut self, maximized: bool, cx: &mut Context<Self>) {
        if self.maximized_code != maximized {
            self.maximized_code = maximized;
            cx.notify();
        }
    }

    pub fn reload_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let storage = CoreGlobal::read(cx).storage.clone();
        self.settings = CodeEditorSettings::load(&storage);
        let soft_wrap = self.settings.word_wrap != WordWrapOption::Off;
        let line_numbers = self.settings.line_numbers != LineNumbersOption::Off;
        let tab_size = TabSize {
            tab_size: usize::from(self.settings.tab_size),
            hard_tabs: false,
        };
        for tab in &self.tabs {
            tab.editor_state.update(cx, |s, cx| {
                s.set_soft_wrap(soft_wrap, window, cx);
                s.set_line_number(line_numbers, window, cx);
                s.set_tab_size(tab_size, cx);
            });
        }
        cx.notify();
    }

    fn active_tab(&self) -> Option<&EditorTab> {
        let active = self.active_path.as_deref()?;
        self.tabs.iter().find(|t| t.path == active)
    }

    fn dirty_key(&self, rel_path: &str) -> String {
        format!("{}:{rel_path}", self.project_id)
    }

    fn create_editor_state(
        &self,
        lang: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<EditorState> {
        let soft_wrap = self.settings.word_wrap != WordWrapOption::Off;
        let line_numbers = self.settings.line_numbers != LineNumbersOption::Off;
        let tab_size = TabSize {
            tab_size: usize::from(self.settings.tab_size),
            hard_tabs: false,
        };
        cx.new(|cx| {
            EditorState::new(window, cx)
                .language(lang.to_string())
                .line_number(line_numbers)
                .soft_wrap(soft_wrap)
                .tab_size(tab_size)
        })
    }

    pub fn open_file(
        &mut self,
        rel_path: String,
        pin: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(existing) = self.tabs.iter_mut().find(|t| t.path == rel_path) {
            if pin {
                existing.preview = false;
            }
            self.active_path = Some(rel_path);
            self.quick_open = None;
            cx.notify();
            return;
        }

        let lang = editor_language(&rel_path).to_string();
        let editor_state = self.create_editor_state(&lang, window, cx);
        let path_for_sub = rel_path.clone();
        let sub = cx.subscribe(&editor_state, move |this, state, ev: &InputEvent, cx| {
            if matches!(ev, InputEvent::Change) {
                this.on_editor_changed(&path_for_sub, &state, cx);
            }
        });

        let new_tab = EditorTab {
            path: rel_path.clone(),
            preview: !pin,
            loading: true,
            saved_content: String::new(),
            dirty: false,
            binary: false,
            truncated: false,
            size: 0,
            language_override: None,
            pending_load: None,
            pending_jump: None,
            editor_state,
            _sub: sub,
        };

        if !pin && let Some(preview_idx) = self.tabs.iter().position(|t| t.preview && !t.dirty) {
            let removed = self.tabs.remove(preview_idx);
            let srv = server_language(&removed.effective_language());
            self.lsp.did_close(&removed.path, srv, cx);
            self.tabs.insert(preview_idx, new_tab);
        } else {
            self.tabs.push(new_tab);
        }

        self.active_path = Some(rel_path.clone());
        self.quick_open = None;
        self.save_error = None;
        cx.notify();

        let project_id = self.project_id;
        let path_for_work = rel_path.clone();
        run_core(
            cx,
            move |core| core.read_file(project_id, &path_for_work),
            move |this, result, cx| {
                let Some(tab) = this.tabs.iter_mut().find(|t| t.path == rel_path) else {
                    return;
                };
                tab.loading = false;
                match result {
                    Ok(fc) => {
                        tab.binary = fc.binary;
                        tab.truncated = fc.truncated;
                        tab.size = fc.size;
                        tab.saved_content = fc.content.clone();
                        tab.pending_load = Some(fc.content.clone());
                        tab.dirty = false;
                        let effective_lang = tab.effective_language();
                        let srv = server_language(&effective_lang);
                        if !fc.binary {
                            this.lsp.did_open(
                                &rel_path,
                                &effective_lang,
                                srv,
                                fc.content,
                                cx,
                                |v| &mut v.lsp,
                            );
                            this.sync_lsp_to_tabs(cx);
                        }
                    }
                    Err(err) => {
                        this.save_error = Some(err.to_string());
                    }
                }
                cx.notify();
            },
        )
        .detach();
    }

    pub fn jump_to(
        &mut self,
        rel_path: &str,
        line: u32,
        col: u32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_file(rel_path.to_string(), true, window, cx);
        if let Some(tab) = self.tabs.iter_mut().find(|t| t.path == rel_path) {
            tab.pending_jump = Some((line, col));
            cx.notify();
        }
    }

    fn on_editor_changed(
        &mut self,
        rel_path: &str,
        state: &Entity<EditorState>,
        cx: &mut Context<Self>,
    ) {
        let current = state.read(cx).value().to_string();
        let key = self.dirty_key(rel_path);
        let Some(tab) = self.tabs.iter_mut().find(|t| t.path == rel_path) else {
            return;
        };
        if tab.loading || tab.pending_load.is_some() {
            return;
        }
        let dirty = current != tab.saved_content;
        if dirty && tab.preview {
            tab.preview = false;
        }
        let dirty_changed = tab.dirty != dirty;
        tab.dirty = dirty;
        let srv = server_language(&tab.effective_language());
        if dirty_changed {
            CoreGlobal::read(cx).core.set_editor_dirty(key, dirty);
        }
        self.lsp
            .did_change(rel_path, srv, current, cx, |v| &mut v.lsp);
        cx.notify();
    }

    fn sync_lsp_to_tabs(&mut self, cx: &mut Context<Self>) {
        for tab in &self.tabs {
            let effective_lang = tab.effective_language();
            let srv = server_language(&effective_lang);
            let uri = self.lsp.file_uri(&tab.path);
            let diags = self.lsp.diagnostics_for_uri(&uri).to_vec();
            let provider = srv
                .and_then(|s| self.lsp.provider_for(s, &tab.path))
                .map(Rc::new);

            tab.editor_state.update(cx, |s, _| {
                let rope = s.text().clone();
                if let Some(diag_set) = s.diagnostics_mut() {
                    diag_set.reset(&rope);
                    for diag in diags {
                        diag_set.push(diag);
                    }
                }
                let lsp_cfg = s.lsp_mut();
                if let Some(p) = provider {
                    lsp_cfg.completion_provider = Some(p.clone());
                    lsp_cfg.hover_provider = Some(p.clone());
                    lsp_cfg.definition_provider = Some(p);
                } else {
                    lsp_cfg.completion_provider = None;
                    lsp_cfg.hover_provider = None;
                    lsp_cfg.definition_provider = None;
                }
            });
        }
    }

    pub fn save_active(&mut self, cx: &mut Context<Self>) {
        let Some(active) = self.active_path.clone() else {
            return;
        };
        self.save_file(&active, cx);
    }

    pub fn save_all(&mut self, cx: &mut Context<Self>) {
        let dirty_paths: Vec<String> = self
            .tabs
            .iter()
            .filter(|t| t.dirty && !t.binary && !t.truncated)
            .map(|t| t.path.clone())
            .collect();
        for path in dirty_paths {
            self.save_file(&path, cx);
        }
    }

    fn save_file(&mut self, rel_path: &str, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.iter().find(|t| t.path == rel_path) else {
            return;
        };
        if tab.binary || tab.truncated || !tab.dirty {
            return;
        }
        let expected = tab.saved_content.clone();
        let current = tab.editor_state.read(cx).value().to_string();
        let project_id = self.project_id;
        let path_owned = rel_path.to_string();
        let path_for_work = path_owned.clone();
        let current_for_work = current.clone();

        run_core(
            cx,
            move |core| core.write_file(project_id, &path_for_work, &expected, &current_for_work),
            move |this, result, cx| match result {
                Ok(()) => {
                    let key = this.dirty_key(&path_owned);
                    CoreGlobal::read(cx).core.set_editor_dirty(key, false);
                    if let Some(tab) = this.tabs.iter_mut().find(|t| t.path == path_owned) {
                        tab.saved_content = current.clone();
                        let now_value = tab.editor_state.read(cx).value().to_string();
                        tab.dirty = now_value != tab.saved_content;
                        let srv = server_language(&tab.effective_language());
                        this.lsp.did_save(&path_owned, srv, &current, cx);
                    }
                    this.save_error = None;
                    cx.notify();
                }
                Err(err) => {
                    this.save_error = Some(err.to_string());
                    cx.notify();
                }
            },
        )
        .detach();
    }

    pub fn request_close_tab(
        &mut self,
        rel_path: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let is_dirty = self
            .tabs
            .iter()
            .find(|t| t.path == rel_path)
            .is_some_and(|t| t.dirty);
        if !is_dirty {
            self.force_close_tab(rel_path, cx);
            return;
        }

        let entity = cx.entity();
        let path_for_save = rel_path.to_string();
        let path_for_discard = rel_path.to_string();
        let file_name = rel_path.rsplit('/').next().unwrap_or(rel_path).to_string();

        window.open_alert_dialog(cx, move |dialog, _, _| {
            let es = entity.clone();
            let ed = entity.clone();
            let ps = path_for_save.clone();
            let pd = path_for_discard.clone();
            dialog
                .title("Unsaved changes")
                .description(format!(
                    "\"{file_name}\" has unsaved changes. Save before closing?"
                ))
                .footer(
                    h_flex()
                        .gap(px(8.0))
                        .justify_end()
                        .child(
                            Button::new("tab-close-cancel")
                                .ghost()
                                .label("Cancel")
                                .on_click(|_, window, cx| window.close_dialog(cx)),
                        )
                        .child(
                            Button::new("tab-close-discard")
                                .danger()
                                .label("Discard")
                                .on_click(move |_, window, cx| {
                                    ed.update(cx, |this, cx| this.force_close_tab(&pd, cx));
                                    window.close_dialog(cx);
                                }),
                        )
                        .child(
                            Button::new("tab-close-save")
                                .primary()
                                .label("Save & Close")
                                .on_click(move |_, window, cx| {
                                    es.update(cx, |this, cx| {
                                        this.save_file(&ps, cx);
                                        this.force_close_tab(&ps, cx);
                                    });
                                    window.close_dialog(cx);
                                }),
                        ),
                )
        });
    }

    fn force_close_tab(&mut self, rel_path: &str, cx: &mut Context<Self>) {
        let Some(idx) = self.tabs.iter().position(|t| t.path == rel_path) else {
            return;
        };
        let removed = self.tabs.remove(idx);
        let key = self.dirty_key(rel_path);
        CoreGlobal::read(cx).core.set_editor_dirty(key, false);
        let srv = server_language(&removed.effective_language());
        self.lsp.did_close(rel_path, srv, cx);

        if self.active_path.as_deref() == Some(rel_path) {
            self.active_path = if self.tabs.is_empty() {
                None
            } else {
                let next_idx = idx.min(self.tabs.len() - 1);
                Some(self.tabs[next_idx].path.clone())
            };
        }
        cx.notify();
    }

    pub fn toggle_quick_open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.quick_open.is_some() {
            self.quick_open = None;
            cx.notify();
            return;
        }
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Find file by name…"));
        let sub = cx.subscribe(&input, |this, state, ev: &InputEvent, cx| {
            if matches!(ev, InputEvent::Change) {
                let q = state.read(cx).value().to_string();
                this.refresh_quick_open(q, cx);
            }
        });
        input.update(cx, |s, cx| s.focus(window, cx));
        self.quick_open = Some(QuickOpenState {
            input,
            results: Vec::new(),
            selected: 0,
            _sub: sub,
        });
        self.refresh_quick_open(String::new(), cx);
        cx.notify();
    }

    fn refresh_quick_open(&mut self, query: String, cx: &mut Context<Self>) {
        let project_id = self.project_id;
        run_core(
            cx,
            move |core| core.find_files(project_id, &query),
            |this, result, cx| {
                if let Some(qo) = &mut this.quick_open {
                    qo.results = result.unwrap_or_default().into_iter().take(40).collect();
                    qo.selected = 0;
                    cx.notify();
                }
            },
        )
        .detach();
    }

    fn install_language_support(&mut self, server_lang: String, cx: &mut Context<Self>) {
        if self.installing_language.is_some() {
            return;
        }
        self.installing_language = Some(server_lang.clone());
        self.install_progress = Some("Installing…".to_string());
        cx.notify();

        let lang_for_work = server_lang.clone();
        run_core(
            cx,
            move |core| core.install_language_support(&lang_for_work, |_| {}),
            move |this, result, cx| {
                this.installing_language = None;
                match result {
                    Ok(_) => {
                        this.install_progress = None;
                        this.lsp.restart_server(&server_lang, cx, |v| &mut v.lsp);
                    }
                    Err(err) => {
                        this.install_progress = Some(err.to_string());
                    }
                }
                cx.notify();
            },
        )
        .detach();
    }

    fn apply_pending_editor_updates(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for tab in &mut self.tabs {
            if let Some(content) = tab.pending_load.take() {
                tab.editor_state.update(cx, |s, cx| {
                    s.set_value(content, window, cx);
                });
            }
            if let Some((line, col)) = tab.pending_jump.take() {
                tab.editor_state.update(cx, |s, cx| {
                    s.set_cursor_position(EditorPosition::new(line, col), window, cx);
                });
            }
        }
    }
}

impl Drop for CodeWorkbenchView {
    fn drop(&mut self) {
        let _ = &self.root_path;
    }
}

impl Render for CodeWorkbenchView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.apply_pending_editor_updates(window, cx);
        let theme = cx.theme();
        let active_tab = self.active_tab();
        let active_lang = active_tab.map(EditorTab::effective_language);
        let active_server_lang = active_lang.as_deref().and_then(server_language);
        let server_state = active_server_lang.map(|s| self.lsp.state_for(s));
        let all_diags = self.lsp.all_diagnostics();
        let diag_count = all_diags.len();

        let show_install_notice = active_server_lang.is_some_and(|srv| {
            !self.dismissed_notices.contains(srv)
                && server_state
                    .as_ref()
                    .is_some_and(|st| st.status == LanguageServerStatus::NotInstalled)
        });

        let on_toggle_maximize = Rc::clone(&self.on_toggle_maximize);
        let maximize_label = if self.maximized_code {
            "Restore"
        } else {
            "Maximize"
        };

        v_flex()
            .id(("code-workbench", self.project_id))
            .test_support()
            .track_focus(&self.focus_handle)
            .size_full()
            .min_w_0()
            .min_h_0()
            .bg(theme.background)
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                if this.quick_open.is_some() {
                    match ev.keystroke.key.as_str() {
                        "escape" => {
                            this.quick_open = None;
                            cx.notify();
                            cx.stop_propagation();
                        }
                        "down" => {
                            if let Some(qo) = &mut this.quick_open
                                && !qo.results.is_empty()
                            {
                                qo.selected = (qo.selected + 1).min(qo.results.len() - 1);
                                cx.notify();
                            }
                            cx.stop_propagation();
                        }
                        "up" => {
                            if let Some(qo) = &mut this.quick_open {
                                qo.selected = qo.selected.saturating_sub(1);
                                cx.notify();
                            }
                            cx.stop_propagation();
                        }
                        "enter" => {
                            let picked = this
                                .quick_open
                                .as_ref()
                                .and_then(|qo| qo.results.get(qo.selected).cloned());
                            if let Some(path) = picked {
                                this.open_file(path, true, window, cx);
                            }
                            cx.stop_propagation();
                        }
                        _ => {}
                    }
                }
            }))
            // Tab bar
            .child(
                h_flex()
                    .w_full()
                    .h(px(34.0))
                    .px(px(6.0))
                    .gap(px(4.0))
                    .items_center()
                    .justify_between()
                    .border_b_1()
                    .border_color(theme.border)
                    .bg(theme.tab_bar)
                    .child(
                        h_flex()
                            .id("code-tab-strip")
                            .flex_1()
                            .min_w_0()
                            .gap(px(2.0))
                            .overflow_x_scrollbar()
                            .children(self.tabs.iter().enumerate().map(|(idx, tab)| {
                                let path = tab.path.clone();
                                let name =
                                    tab.path.rsplit('/').next().unwrap_or(&tab.path).to_string();
                                let is_active = self.active_path.as_deref() == Some(path.as_str());
                                let is_dirty = tab.dirty;
                                let is_preview = tab.preview;
                                let p_select = path.clone();
                                let p_close = path;

                                h_flex()
                                    .id(("code-tab", idx))
                                    .px(px(8.0))
                                    .py(px(4.0))
                                    .gap(px(6.0))
                                    .items_center()
                                    .rounded(px(4.0))
                                    .cursor_pointer()
                                    .when(is_active, |el| el.bg(theme.tab_active))
                                    .when(!is_active, |el| el.hover(|h| h.bg(theme.list_hover)))
                                    .on_click(cx.listener(
                                        move |this, ev: &gpui_kit::ClickEvent, window, cx| {
                                            this.open_file(
                                                p_select.clone(),
                                                ev.click_count() >= 2,
                                                window,
                                                cx,
                                            );
                                        },
                                    ))
                                    .child(
                                        div()
                                            .text_xs()
                                            .when(is_preview, |el| el.italic())
                                            .text_color(if is_active {
                                                theme.tab_active_foreground
                                            } else {
                                                theme.tab_foreground
                                            })
                                            .child(if is_dirty {
                                                format!("● {name}")
                                            } else {
                                                name
                                            }),
                                    )
                                    .child(
                                        Button::new(("code-tab-close", idx))
                                            .ghost()
                                            .xsmall()
                                            .icon(IconName::Close)
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                this.request_close_tab(&p_close, window, cx);
                                            })),
                                    )
                            })),
                    )
                    .child(
                        h_flex()
                            .gap(px(4.0))
                            .items_center()
                            .when(self.is_active_dirty(), |el| {
                                el.child(
                                    div().id("code-save-btn").test_support().child(
                                        Button::new("code-save-btn-inner")
                                            .primary()
                                            .xsmall()
                                            .label("Save")
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.save_active(cx);
                                            })),
                                    ),
                                )
                            })
                            .child(
                                div().id("code-find-file").test_support().child(
                                    Button::new("code-find-file-inner")
                                        .ghost()
                                        .xsmall()
                                        .icon(IconName::Search)
                                        .label("Find file")
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.toggle_quick_open(window, cx);
                                        })),
                                ),
                            )
                            .child(
                                Button::new("code-maximize-toggle")
                                    .ghost()
                                    .xsmall()
                                    .label(maximize_label)
                                    .on_click(move |_, window, cx| {
                                        on_toggle_maximize(window, cx);
                                    }),
                            ),
                    ),
            )
            // Quick open bar
            .when_some(self.quick_open.as_ref(), |this, qo| {
                let results = qo.results.clone();
                let selected = qo.selected;
                let input = qo.input.clone();
                this.child(
                    v_flex()
                        .w_full()
                        .p(px(8.0))
                        .gap(px(6.0))
                        .border_b_1()
                        .border_color(theme.border)
                        .bg(theme.popover)
                        .child(Input::new(&input).small())
                        .child(
                            v_flex()
                                .max_h(px(200.0))
                                .overflow_y_scrollbar()
                                .gap(px(2.0))
                                .children(results.into_iter().enumerate().map(|(idx, path)| {
                                    let p_click = path.clone();
                                    h_flex()
                                        .id(("qo-row", idx))
                                        .px(px(8.0))
                                        .py(px(4.0))
                                        .rounded(px(4.0))
                                        .cursor_pointer()
                                        .when(idx == selected, |el| el.bg(theme.list_active))
                                        .hover(|el| el.bg(theme.list_hover))
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.open_file(p_click.clone(), true, window, cx);
                                        }))
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(theme.foreground)
                                                .child(path),
                                        )
                                })),
                        ),
                )
            })
            // Language support install notice
            .when(show_install_notice, |this| {
                let srv = active_server_lang.unwrap_or_default().to_string();
                let srv_install = srv.clone();
                let srv_dismiss = srv.clone();
                this.child(
                    h_flex()
                        .w_full()
                        .px(px(10.0))
                        .py(px(6.0))
                        .gap(px(8.0))
                        .items_center()
                        .justify_between()
                        .border_b_1()
                        .border_color(theme.border)
                        .bg(theme.secondary)
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.foreground)
                                .child(format!("Language support for {srv} is not installed.")),
                        )
                        .child(
                            h_flex()
                                .gap(px(4.0))
                                .child(
                                    Button::new("lsp-install-notice-btn")
                                        .primary()
                                        .xsmall()
                                        .label("Install")
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.install_language_support(srv_install.clone(), cx);
                                        })),
                                )
                                .child(
                                    Button::new("lsp-dismiss-notice-btn")
                                        .ghost()
                                        .xsmall()
                                        .label("Dismiss")
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.dismissed_notices.insert(srv_dismiss.clone());
                                            cx.notify();
                                        })),
                                ),
                        ),
                )
            })
            // Save error banner
            .when_some(self.save_error.clone(), |this, err| {
                this.child(
                    h_flex()
                        .w_full()
                        .px(px(10.0))
                        .py(px(6.0))
                        .justify_between()
                        .bg(theme.danger)
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.danger_foreground)
                                .child(err),
                        )
                        .child(
                            Button::new("code-error-dismiss")
                                .ghost()
                                .xsmall()
                                .icon(IconName::Close)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.save_error = None;
                                    cx.notify();
                                })),
                        ),
                )
            })
            // Editor body
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(if let Some(tab) = self.active_tab() {
                        if tab.binary {
                            v_flex()
                                .size_full()
                                .items_center()
                                .justify_center()
                                .gap(px(6.0))
                                .child(
                                    div()
                                        .text_sm()
                                        .text_color(theme.muted_foreground)
                                        .child(format!("Binary file ({} bytes)", tab.size)),
                                )
                                .into_any_element()
                        } else if tab.loading {
                            v_flex()
                                .size_full()
                                .items_center()
                                .justify_center()
                                .child(
                                    div()
                                        .text_sm()
                                        .text_color(theme.muted_foreground)
                                        .child("Loading file…"),
                                )
                                .into_any_element()
                        } else {
                            v_flex()
                                .size_full()
                                .when(tab.truncated, |el| {
                                    el.child(
                                        div()
                                            .w_full()
                                            .px(px(10.0))
                                            .py(px(4.0))
                                            .text_xs()
                                            .bg(theme.warning)
                                            .text_color(theme.warning_foreground)
                                            .child("File truncated at 1 MiB (read-only)."),
                                    )
                                })
                                .child(
                                    div().flex_1().min_h_0().w_full().child(
                                        Editor::new(&tab.editor_state)
                                            .bordered(false)
                                            .appearance(false)
                                            .readonly(tab.truncated)
                                            .h_full()
                                            .w_full(),
                                    ),
                                )
                                .into_any_element()
                        }
                    } else {
                        v_flex()
                            .size_full()
                            .items_center()
                            .justify_center()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(theme.muted_foreground)
                                    .child("Open a file from the Files sidebar or quick-open."),
                            )
                            .child(
                                Button::new("code-empty-find-file")
                                    .outline()
                                    .small()
                                    .label("Find file")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.toggle_quick_open(window, cx);
                                    })),
                            )
                            .into_any_element()
                    }),
            )
            // Language popover (inline above status bar when open)
            .when(self.language_popover_open, |this| {
                let current_lang = active_lang
                    .clone()
                    .unwrap_or_else(|| "plaintext".to_string());
                let srv_opt = active_server_lang.map(str::to_string);
                this.child(
                    v_flex()
                        .w_full()
                        .p(px(8.0))
                        .gap(px(6.0))
                        .border_t_1()
                        .border_color(theme.border)
                        .bg(theme.popover)
                        .when_some(srv_opt, |el, srv| {
                            let st = self.lsp.state_for(&srv);
                            let srv_restart = srv.clone();
                            let srv_install = srv.clone();
                            el.child(
                                h_flex()
                                    .justify_between()
                                    .items_center()
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(theme.foreground)
                                            .child(format!("LSP ({srv}): {}", st.status.label())),
                                    )
                                    .child(
                                        h_flex()
                                            .gap(px(4.0))
                                            .when(
                                                st.status == LanguageServerStatus::NotInstalled,
                                                |b| {
                                                    b.child(
                                                        Button::new("lsp-pop-install")
                                                            .primary()
                                                            .xsmall()
                                                            .label("Install support")
                                                            .on_click(cx.listener(
                                                                move |this, _, _, cx| {
                                                                    this.install_language_support(
                                                                        srv_install.clone(),
                                                                        cx,
                                                                    );
                                                                },
                                                            )),
                                                    )
                                                },
                                            )
                                            .child(
                                                Button::new("lsp-pop-restart")
                                                    .outline()
                                                    .xsmall()
                                                    .label("Restart server")
                                                    .on_click(cx.listener(
                                                        move |this, _, _, cx| {
                                                            this.lsp.restart_server(
                                                                &srv_restart,
                                                                cx,
                                                                |v| &mut v.lsp,
                                                            );
                                                        },
                                                    )),
                                            ),
                                    ),
                            )
                        })
                        .child(h_flex().flex_wrap().gap(px(4.0)).children(
                            ALL_EDITOR_LANGUAGES.iter().enumerate().map(|(idx, &lang)| {
                                let is_cur = lang == current_lang;
                                let btn = Button::new(("lang-mode", idx)).xsmall();
                                let btn = if is_cur { btn.primary() } else { btn.ghost() };
                                btn.label(language_display_label(lang))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if let Some(active) = this.active_path.clone()
                                            && let Some(tab) =
                                                this.tabs.iter_mut().find(|t| t.path == active)
                                        {
                                            tab.language_override = Some(lang.to_string());
                                        }
                                        this.language_popover_open = false;
                                        this.sync_lsp_to_tabs(cx);
                                        cx.notify();
                                    }))
                            }),
                        )),
                )
            })
            // Problems drawer
            .when(self.problems_open, |this| {
                this.child(
                    v_flex()
                        .w_full()
                        .h(px(160.0))
                        .border_t_1()
                        .border_color(theme.border)
                        .bg(theme.background)
                        .child(
                            h_flex()
                                .px(px(10.0))
                                .py(px(4.0))
                                .justify_between()
                                .border_b_1()
                                .border_color(theme.border)
                                .child(
                                    div()
                                        .text_xs()
                                        .font_medium()
                                        .text_color(theme.foreground)
                                        .child(format!("Problems ({diag_count})")),
                                )
                                .child(
                                    Button::new("problems-close")
                                        .ghost()
                                        .xsmall()
                                        .icon(IconName::Close)
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.problems_open = false;
                                            cx.notify();
                                        })),
                                ),
                        )
                        .child(
                            v_flex()
                                .id("problems-list")
                                .flex_1()
                                .min_h_0()
                                .overflow_y_scrollbar()
                                .p(px(6.0))
                                .gap(px(2.0))
                                .children(all_diags.into_iter().enumerate().map(|(idx, item)| {
                                    let sev = match item.diagnostic.severity {
                                        Some(LspSeverity::ERROR) => "ERR",
                                        Some(LspSeverity::WARNING) => "WARN",
                                        _ => "INFO",
                                    };
                                    let line = item.diagnostic.range.start.line;
                                    let col = item.diagnostic.range.start.character;
                                    let p = item.path.clone();
                                    h_flex()
                                        .id(("problem-row", idx))
                                        .px(px(6.0))
                                        .py(px(3.0))
                                        .gap(px(8.0))
                                        .rounded(px(4.0))
                                        .cursor_pointer()
                                        .hover(|el| el.bg(theme.list_hover))
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.jump_to(&p, line, col, window, cx);
                                        }))
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(theme.muted_foreground)
                                                .child(sev),
                                        )
                                        .child(div().text_xs().text_color(theme.foreground).child(
                                            format!(
                                                "{}:{}:{} — {}",
                                                item.path,
                                                line + 1,
                                                col + 1,
                                                item.diagnostic.message
                                            ),
                                        ))
                                })),
                        ),
                )
            })
            // Status bar
            .child(
                h_flex()
                    .w_full()
                    .h(px(24.0))
                    .px(px(10.0))
                    .items_center()
                    .justify_between()
                    .border_t_1()
                    .border_color(theme.border)
                    .bg(theme.tab_bar)
                    .child(
                        h_flex()
                            .gap(px(8.0))
                            .items_center()
                            .child(
                                div().id("code-problems-toggle").test_support().child(
                                    Button::new("code-problems-toggle-inner")
                                        .ghost()
                                        .xsmall()
                                        .label(format!("Problems: {diag_count}"))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.problems_open = !this.problems_open;
                                            cx.notify();
                                        })),
                                ),
                            )
                            .when_some(self.active_path.clone(), |el, path| {
                                let p_copy = path.clone();
                                el.child(
                                    Button::new("code-copy-rel-path")
                                        .ghost()
                                        .xsmall()
                                        .label(SharedString::from(path))
                                        .on_click(cx.listener(move |_, _, _, cx| {
                                            cx.write_to_clipboard(ClipboardItem::new_string(
                                                p_copy.clone(),
                                            ));
                                        })),
                                )
                            }),
                    )
                    .child(
                        h_flex()
                            .gap(px(6.0))
                            .items_center()
                            .when_some(self.install_progress.clone(), |el, msg| {
                                el.child(
                                    div()
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .child(msg),
                                )
                            })
                            .child(
                                Button::new("code-language-btn")
                                    .ghost()
                                    .xsmall()
                                    .label({
                                        let lang_label = active_lang
                                            .as_deref()
                                            .map(language_display_label)
                                            .unwrap_or("Plain Text");
                                        if let Some(st) = server_state {
                                            format!("{lang_label} · {}", st.status.label())
                                        } else {
                                            lang_label.to_string()
                                        }
                                    })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.language_popover_open = !this.language_popover_open;
                                        cx.notify();
                                    })),
                            ),
                    ),
            )
    }
}
