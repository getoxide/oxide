//! Go to symbol: the modal over the active file's document symbols.

use super::*;

type GoToSymbolPickCallback = Rc<dyn Fn(DocumentSymbolItem, &mut Window, &mut App)>;

struct GoToSymbolModal {
    input: Entity<InputState>,
    symbols: Vec<DocumentSymbolItem>,
    filtered: Vec<DocumentSymbolItem>,
    selected: usize,
    loading: bool,
    unavailable_message: Option<String>,
    on_pick: GoToSymbolPickCallback,
    dialog_id: Rc<Cell<Option<DialogId>>>,
    _sub: Subscription,
    _fetch_task: Option<Task<()>>,
}

impl GoToSymbolModal {
    fn new(
        fetch: Task<Result<Vec<DocumentSymbolItem>, String>>,
        on_pick: GoToSymbolPickCallback,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Go to symbol in file…"));
        let sub = cx.subscribe_in(
            &input,
            window,
            |this, state, ev: &InputEvent, window, cx| match ev {
                InputEvent::Change => {
                    let q = state.read(cx).value().to_string();
                    this.filtered = filter_document_symbols(&this.symbols, &q);
                    this.selected = 0;
                    cx.notify();
                }
                InputEvent::PressEnter { .. } => {
                    if let Some(sym) = this.filtered.get(this.selected).cloned() {
                        let on_pick = Rc::clone(&this.on_pick);
                        close_dialog_slot(&this.dialog_id, window, cx);
                        on_pick(sym, window, cx);
                    }
                }
                _ => {}
            },
        );
        input.update(cx, |s, cx| s.focus(window, cx));
        let fetch_task = cx.spawn(async move |this, cx| {
            let result = fetch.await;
            let _updated = this.update(cx, |this, cx| {
                this.loading = false;
                match result {
                    Ok(symbols) => {
                        let q = this.input.read(cx).value().to_string();
                        this.symbols = symbols;
                        this.filtered = filter_document_symbols(&this.symbols, &q);
                        this.selected = 0;
                        this.unavailable_message = None;
                    }
                    Err(msg) => {
                        this.symbols.clear();
                        this.filtered.clear();
                        this.unavailable_message = Some(msg);
                    }
                }
                cx.notify();
            });
        });

        Self {
            input,
            symbols: Vec::new(),
            filtered: Vec::new(),
            selected: 0,
            loading: true,
            unavailable_message: None,
            on_pick,
            dialog_id: Rc::new(Cell::new(None)),
            _sub: sub,
            _fetch_task: Some(fetch_task),
        }
    }
}

impl Render for GoToSymbolModal {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let palette = OxideTheme::read(cx).palette;
        let filtered = self.filtered.clone();
        let selected = self.selected;

        v_flex()
            .w_full()
            .gap_2()
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                match ev.keystroke.key.as_str() {
                    "down" => {
                        if !this.filtered.is_empty() {
                            this.selected = (this.selected + 1).min(this.filtered.len() - 1);
                            cx.notify();
                        }
                        cx.stop_propagation();
                    }
                    "up" => {
                        this.selected = this.selected.saturating_sub(1);
                        cx.notify();
                        cx.stop_propagation();
                    }
                    "enter" => {
                        if let Some(sym) = this.filtered.get(this.selected).cloned() {
                            let on_pick = Rc::clone(&this.on_pick);
                            close_dialog_slot(&this.dialog_id, window, cx);
                            on_pick(sym, window, cx);
                        }
                        cx.stop_propagation();
                    }
                    _ => {}
                }
            }))
            .child(Input::new(&self.input).small())
            .child(if self.loading {
                div()
                    .id("symbol-loading")
                    .px_2p5()
                    .py_2()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child("Loading symbols…")
                    .into_any_element()
            } else if let Some(msg) = &self.unavailable_message {
                div()
                    .id("symbol-unavailable")
                    .test_support()
                    .px_2p5()
                    .py_2()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(msg.clone())
                    .into_any_element()
            } else if filtered.is_empty() {
                div()
                    .id("symbol-empty")
                    .px_2p5()
                    .py_2()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(if self.symbols.is_empty() {
                        "No symbols in this file"
                    } else {
                        "No matching symbols"
                    })
                    .into_any_element()
            } else {
                v_flex()
                    .id("symbol-list")
                    .test_support()
                    .max_h(px(320.))
                    .overflow_y_scrollbar()
                    .gap_0p5()
                    .children(filtered.into_iter().enumerate().map(|(idx, sym)| {
                        let s_click = sym.clone();
                        let on_pick = Rc::clone(&self.on_pick);
                        let dialog_id_row = Rc::clone(&self.dialog_id);
                        let kind = symbol_kind_label(sym.kind);
                        let line_1based = sym.selection_range.start.line + 1;
                        let indent = (sym.depth.min(4) as f32) * 12.0;
                        h_flex()
                            .id(("symbol-row", idx))
                            .test_support()
                            .px_2p5()
                            .py_1p5()
                            .rounded(theme.radius)
                            .cursor_pointer()
                            .justify_between()
                            .gap_2()
                            .when(idx == selected, |el| el.bg(theme.list_active))
                            .hover(|el| el.bg(theme.list_hover))
                            .active(|el| el.bg(palette.element_active))
                            .on_click(move |_, window, cx| {
                                close_dialog_slot(&dialog_id_row, window, cx);
                                on_pick(s_click.clone(), window, cx);
                            })
                            .child(
                                h_flex()
                                    .pl(px(indent))
                                    .gap_2()
                                    .items_center()
                                    .min_w_0()
                                    .child(
                                        div().text_xs().text_color(palette.text_accent).child(kind),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(theme.foreground)
                                            .truncate()
                                            .child(sym.name),
                                    )
                                    .when_some(sym.container_name, |el, container| {
                                        el.child(
                                            div()
                                                .text_xs()
                                                .text_color(theme.muted_foreground)
                                                .truncate()
                                                .child(container),
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(format!(":{line_1based}")),
                            )
                    }))
                    .into_any_element()
            })
    }
}

impl CodeWorkbenchView {
    pub fn toggle_go_to_symbol(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.take_or_toggle_modal(EditorModalKind::GoToSymbol, window, cx) {
            return;
        }
        if !self.reveal_active_editor(window, cx) {
            return;
        }
        let Some(tab) = self.active_tab() else {
            return;
        };
        if tab.loading || tab.binary {
            return;
        }
        let path = tab.path.clone();
        let effective_lang = tab.effective_language();
        let current_text = tab.editor_text(cx);
        let fetch = match self.server_language_for(&effective_lang) {
            Some(srv) => self
                .lsp
                .request_document_symbols(&srv, &path, Some(&current_text), cx),
            None => Task::ready(Err(
                "No language server available for this file type.".to_string()
            )),
        };
        let weak = cx.entity().downgrade();
        let weak_close = cx.entity().downgrade();
        let path_for_pick = path;
        let modal = cx.new(|cx| {
            GoToSymbolModal::new(
                fetch,
                Rc::new(move |sym, window, cx| {
                    let _updated = weak.update(cx, |this, cx| {
                        let start = sym.selection_range.start;
                        this.jump_to(&path_for_pick, start.line, start.character, window, cx);
                    });
                }),
                window,
                cx,
            )
        });
        let modal_for_dialog = modal.clone();
        let dialog_id = window.open_dialog(cx, move |dialog, _, _| {
            let weak_close = weak_close.clone();
            dialog
                .title("Go to Symbol in File")
                .w(px(560.))
                .on_close(move |_, _, cx| {
                    let _updated = weak_close.update(cx, |this, _| {
                        if this
                            .active_modal_dialog
                            .is_some_and(|(k, _)| k == EditorModalKind::GoToSymbol)
                        {
                            this.active_modal_dialog = None;
                        }
                    });
                })
                .child(modal_for_dialog.clone())
        });
        modal.read(cx).dialog_id.set(Some(dialog_id));
        self.active_modal_dialog = Some((EditorModalKind::GoToSymbol, dialog_id));
    }

    pub(super) fn on_go_to_symbol_action(
        &mut self,
        _: &GoToSymbol,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.active_focused_editor(window, cx).is_none() && !self.focus_handle.is_focused(window)
        {
            cx.propagate();
            return;
        }
        self.toggle_go_to_symbol(window, cx);
    }
}
