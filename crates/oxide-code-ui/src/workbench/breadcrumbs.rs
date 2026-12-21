//! Interactive Breadcrumb popovers: browse sibling files in a directory segment or jump to
//! sibling symbols in the current file.

use super::*;
use oxide_core::FileEntry;

type BreadcrumbFilePickCallback = Rc<dyn Fn(String, &mut Window, &mut App)>;
type BreadcrumbSymbolPickCallback = Rc<dyn Fn(DocumentSymbolItem, &mut Window, &mut App)>;

fn join_rel_dir(dir: &str, name: &str) -> String {
    if dir.is_empty() {
        name.to_string()
    } else {
        format!("{dir}/{name}")
    }
}

fn parent_rel_dir(dir: &str) -> Option<String> {
    if dir.is_empty() {
        return None;
    }
    match dir.rsplit_once('/') {
        Some((parent, _)) => Some(parent.to_string()),
        None => Some(String::new()),
    }
}

struct BreadcrumbFilesModal {
    source: WorkbenchSource,
    dir: String,
    active_name: Option<String>,
    entries: Vec<FileEntry>,
    selected: usize,
    loading: bool,
    error: Option<String>,
    on_pick: BreadcrumbFilePickCallback,
    dialog_id: Rc<Cell<Option<DialogId>>>,
    _load_task: Option<Task<()>>,
    focus_handle: FocusHandle,
}

impl BreadcrumbFilesModal {
    fn new(
        source: WorkbenchSource,
        dir: String,
        active_name: Option<String>,
        on_pick: BreadcrumbFilePickCallback,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus_handle = cx.focus_handle();
        focus_handle.focus(window, cx);
        let mut modal = Self {
            source,
            dir,
            active_name,
            entries: Vec::new(),
            selected: 0,
            loading: true,
            error: None,
            on_pick,
            dialog_id: Rc::new(Cell::new(None)),
            _load_task: None,
            focus_handle,
        };
        modal.load_dir(cx);
        modal
    }

    fn load_dir(&mut self, cx: &mut Context<Self>) {
        self.loading = true;
        self.error = None;
        let source = self.source.clone();
        let dir = self.dir.clone();
        let core = std::sync::Arc::clone(&CoreGlobal::read(cx).core);
        self._load_task = Some(cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { source.list_dir(&core, &dir) })
                .await;
            let _updated = this.update(cx, |this, cx| {
                this.loading = false;
                match res {
                    Ok(entries) => {
                        this.selected = this
                            .active_name
                            .as_deref()
                            .and_then(|name| entries.iter().position(|e| e.name == name))
                            .unwrap_or(0);
                        this.entries = entries;
                    }
                    Err(err) => {
                        this.entries.clear();
                        this.error = Some(err.to_string());
                    }
                }
                cx.notify();
            });
        }));
    }

    fn activate_entry(&mut self, entry: FileEntry, window: &mut Window, cx: &mut Context<Self>) {
        let rel = join_rel_dir(&self.dir, &entry.name);
        if entry.is_dir {
            self.dir = rel;
            self.active_name = None;
            self.load_dir(cx);
            cx.notify();
        } else {
            let on_pick = Rc::clone(&self.on_pick);
            close_dialog_slot(&self.dialog_id, window, cx);
            on_pick(rel, window, cx);
        }
    }
}

impl Render for BreadcrumbFilesModal {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let palette = OxideTheme::read(cx).palette;
        let entries = self.entries.clone();
        let selected = self.selected;
        let dir_label = if self.dir.is_empty() {
            "/".to_string()
        } else {
            self.dir.clone()
        };
        let parent = parent_rel_dir(&self.dir);

        v_flex()
            .id("breadcrumb-files-popover")
            .test_support()
            .track_focus(&self.focus_handle)
            .w_full()
            .gap_2()
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                match ev.keystroke.key.as_str() {
                    "down" if !this.entries.is_empty() => {
                        this.selected = (this.selected + 1).min(this.entries.len() - 1);
                        cx.notify();
                        cx.stop_propagation();
                    }
                    "up" if !this.entries.is_empty() => {
                        this.selected = this.selected.saturating_sub(1);
                        cx.notify();
                        cx.stop_propagation();
                    }
                    "enter" => {
                        if let Some(entry) = this.entries.get(this.selected).cloned() {
                            this.activate_entry(entry, window, cx);
                        }
                        cx.stop_propagation();
                    }
                    "backspace" | "left" => {
                        if let Some(parent) = parent_rel_dir(&this.dir) {
                            this.dir = parent;
                            this.active_name = None;
                            this.load_dir(cx);
                            cx.notify();
                            cx.stop_propagation();
                        }
                    }
                    _ => {}
                }
            }))
            .child(
                h_flex()
                    .w_full()
                    .justify_between()
                    .items_center()
                    .px_1()
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .truncate()
                            .child(dir_label),
                    )
                    .when_some(parent, |el, parent_dir| {
                        el.child(
                            Button::new("breadcrumb-files-up")
                                .ghost()
                                .xsmall()
                                .label("Up")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.dir = parent_dir.clone();
                                    this.active_name = None;
                                    this.load_dir(cx);
                                    cx.notify();
                                })),
                        )
                    }),
            )
            .child(if self.loading {
                div()
                    .px_2p5()
                    .py_2()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child("Loading files…")
                    .into_any_element()
            } else if let Some(err) = &self.error {
                div()
                    .px_2p5()
                    .py_2()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(err.clone())
                    .into_any_element()
            } else if entries.is_empty() {
                div()
                    .px_2p5()
                    .py_2()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child("Folder is empty")
                    .into_any_element()
            } else {
                v_flex()
                    .id("breadcrumb-files-list")
                    .test_support()
                    .max_h(px(320.))
                    .overflow_y_scrollbar()
                    .gap_0p5()
                    .children(entries.into_iter().enumerate().map(|(idx, entry)| {
                        let entry_click = entry.clone();
                        let icon = if entry.is_dir {
                            LucideIcon::Folder
                        } else {
                            LucideIcon::FileText
                        };
                        h_flex()
                            .id(("breadcrumb-file-row", idx))
                            .test_support()
                            .px_2p5()
                            .py_1p5()
                            .rounded(theme.radius)
                            .gap_2()
                            .items_center()
                            .cursor_pointer()
                            .when(idx == selected, |el| el.bg(theme.list_active))
                            .hover(|el| el.bg(theme.list_hover))
                            .active(|el| el.bg(palette.element_active))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.activate_entry(entry_click.clone(), window, cx);
                            }))
                            .child(Icon::new(icon).size(px(13.0)).text_color(if entry.is_dir {
                                palette.text_accent
                            } else {
                                theme.muted_foreground
                            }))
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.foreground)
                                    .truncate()
                                    .child(entry.name),
                            )
                    }))
                    .into_any_element()
            })
    }
}

struct BreadcrumbSymbolsModal {
    symbols: Vec<DocumentSymbolItem>,
    selected: usize,
    on_pick: BreadcrumbSymbolPickCallback,
    dialog_id: Rc<Cell<Option<DialogId>>>,
    focus_handle: FocusHandle,
}

impl BreadcrumbSymbolsModal {
    fn new(
        symbols: Vec<DocumentSymbolItem>,
        active_name: &str,
        on_pick: BreadcrumbSymbolPickCallback,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus_handle = cx.focus_handle();
        focus_handle.focus(window, cx);
        let selected = symbols
            .iter()
            .position(|s| s.name == active_name)
            .unwrap_or(0);
        Self {
            symbols,
            selected,
            on_pick,
            dialog_id: Rc::new(Cell::new(None)),
            focus_handle,
        }
    }
}

impl Render for BreadcrumbSymbolsModal {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let palette = OxideTheme::read(cx).palette;
        let symbols = self.symbols.clone();
        let selected = self.selected;
        let dialog_id = Rc::clone(&self.dialog_id);

        v_flex()
            .id("breadcrumb-symbols-popover")
            .test_support()
            .track_focus(&self.focus_handle)
            .w_full()
            .max_h(px(320.))
            .overflow_y_scrollbar()
            .gap_0p5()
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                match ev.keystroke.key.as_str() {
                    "down" if !this.symbols.is_empty() => {
                        this.selected = (this.selected + 1).min(this.symbols.len() - 1);
                        cx.notify();
                        cx.stop_propagation();
                    }
                    "up" if !this.symbols.is_empty() => {
                        this.selected = this.selected.saturating_sub(1);
                        cx.notify();
                        cx.stop_propagation();
                    }
                    "enter" => {
                        if let Some(sym) = this.symbols.get(this.selected).cloned() {
                            let on_pick = Rc::clone(&this.on_pick);
                            close_dialog_slot(&this.dialog_id, window, cx);
                            on_pick(sym, window, cx);
                        }
                        cx.stop_propagation();
                    }
                    _ => {}
                }
            }))
            .children(symbols.into_iter().enumerate().map(|(idx, sym)| {
                let s_click = sym.clone();
                let on_pick = Rc::clone(&self.on_pick);
                let dialog_id_row = Rc::clone(&dialog_id);
                let kind = symbol_kind_label(sym.kind);
                let line_1based = sym.selection_range.start.line + 1;
                h_flex()
                    .id(("breadcrumb-sym-row", idx))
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
                            .gap_2()
                            .items_center()
                            .min_w_0()
                            .child(div().text_xs().text_color(palette.text_accent).child(kind))
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.foreground)
                                    .truncate()
                                    .child(sym.name),
                            ),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(format!(":{line_1based}")),
                    )
            }))
    }
}

impl CodeWorkbenchView {
    pub fn open_breadcrumb_dir_popover(
        &mut self,
        segment_index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.take_or_toggle_modal(EditorModalKind::BreadcrumbFiles, window, cx) {
            return;
        }
        let Some(tab) = self.active_tab() else {
            return;
        };
        let segs = path_segments(&tab.path);
        if segment_index >= segs.len() {
            return;
        }
        let dir = segs[..segment_index].join("/");
        let active_name = segs.get(segment_index).map(|s| (*s).to_string());
        let source = self.source();
        let weak_pick = cx.entity().downgrade();
        let weak_close = cx.entity().downgrade();
        let modal = cx.new(|cx| {
            BreadcrumbFilesModal::new(
                source,
                dir,
                active_name,
                Rc::new(move |path, window, cx| {
                    let _updated = weak_pick.update(cx, |this, cx| {
                        this.open_file(path, true, window, cx);
                        (this.on_reveal_code_half)(cx);
                        this.focus(window, cx);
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
                .title("Browse Folder")
                .w(px(460.))
                .on_close(move |_, _, cx| {
                    let _updated = weak_close.update(cx, |this, _| {
                        if this
                            .active_modal_dialog
                            .is_some_and(|(k, _)| k == EditorModalKind::BreadcrumbFiles)
                        {
                            this.active_modal_dialog = None;
                        }
                    });
                })
                .child(modal_for_dialog.clone())
        });
        modal.read(cx).dialog_id.set(Some(dialog_id));
        self.active_modal_dialog = Some((EditorModalKind::BreadcrumbFiles, dialog_id));
    }

    pub fn open_breadcrumb_symbols_popover(
        &mut self,
        symbol_chain_index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.take_or_toggle_modal(EditorModalKind::BreadcrumbSymbols, window, cx) {
            return;
        }
        let Some(tab) = self.active_tab() else {
            return;
        };
        let pos = tab.buffer.editor_state.read(cx).cursor_position();
        let chain = enclosing_symbol_chain(&tab.symbols, pos.line, pos.character);
        let Some(target) = chain.get(symbol_chain_index).copied() else {
            return;
        };
        let siblings: Vec<DocumentSymbolItem> = sibling_symbols(&tab.symbols, target)
            .into_iter()
            .cloned()
            .collect();
        if siblings.is_empty() {
            return;
        }
        let active_name = target.name.clone();
        let path_for_pick = tab.path.clone();
        let weak_pick = cx.entity().downgrade();
        let weak_close = cx.entity().downgrade();
        let modal = cx.new(|cx| {
            BreadcrumbSymbolsModal::new(
                siblings,
                &active_name,
                Rc::new(move |sym, window, cx| {
                    let _updated = weak_pick.update(cx, |this, cx| {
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
                .title("Symbols")
                .w(px(460.))
                .on_close(move |_, _, cx| {
                    let _updated = weak_close.update(cx, |this, _| {
                        if this
                            .active_modal_dialog
                            .is_some_and(|(k, _)| k == EditorModalKind::BreadcrumbSymbols)
                        {
                            this.active_modal_dialog = None;
                        }
                    });
                })
                .child(modal_for_dialog.clone())
        });
        modal.read(cx).dialog_id.set(Some(dialog_id));
        self.active_modal_dialog = Some((EditorModalKind::BreadcrumbSymbols, dialog_id));
    }
}
