//! Quick open: ranked fuzzy file picker modal with MRU recency, `:line[:col]`, `@symbol`, and
//! `#workspace` hook over the folder index.

use super::*;

type QuickOpenPickCallback = Rc<dyn Fn(String, &mut Window, &mut App)>;
type QuickOpenSymbolCallback = Rc<dyn Fn(DocumentSymbolItem, &mut Window, &mut App)>;
type QuickOpenSymbolsFetch = Rc<dyn Fn(&mut App) -> Task<Result<Vec<DocumentSymbolItem>, String>>>;
type QuickOpenWorkspaceSymbolCallback = Rc<dyn Fn(WorkspaceSymbolItem, &mut Window, &mut App)>;
type QuickOpenWorkspaceSymbolsFetch =
    Rc<dyn Fn(String, &mut App) -> Task<Result<Vec<WorkspaceSymbolItem>, String>>>;

const QUICK_OPEN_INDEX_LIMIT: usize = 50_000;

const QUICK_OPEN_MAX_RESULTS: usize = 40;

const QUICK_OPEN_DEBOUNCE_MS: u64 = 50;

fn filter_cached_files(
    files: &[String],
    query: &str,
    mru: &[String],
    limit: usize,
) -> Vec<QuickOpenMatch> {
    rank_quick_open_files(files, query, mru, limit)
}

/// Renders `path` with characters at `matched_indices` highlighted in `accent` and bold weight.
fn render_highlighted_path(
    path: &str,
    matched_indices: &[usize],
    normal_color: Hsla,
    accent_color: Hsla,
) -> AnyElement {
    if matched_indices.is_empty() {
        return div()
            .text_xs()
            .text_color(normal_color)
            .truncate()
            .child(path.to_string())
            .into_any_element();
    }

    let mut spans: Vec<(bool, String)> = Vec::new();
    let mut match_pos = 0usize;
    for (char_idx, ch) in path.chars().enumerate() {
        let is_match = matched_indices.get(match_pos).copied() == Some(char_idx);
        if is_match {
            match_pos += 1;
        }
        if let Some((last_match, buf)) = spans.last_mut()
            && *last_match == is_match
        {
            buf.push(ch);
        } else {
            spans.push((is_match, ch.to_string()));
        }
    }

    h_flex()
        .min_w_0()
        .overflow_hidden()
        .text_xs()
        .children(spans.into_iter().map(|(is_match, text)| {
            if is_match {
                div()
                    .text_color(accent_color)
                    .font_semibold()
                    .flex_none()
                    .child(text)
            } else {
                div().text_color(normal_color).flex_none().child(text)
            }
        }))
        .into_any_element()
}

struct QuickOpenModal {
    source: WorkbenchSource,
    active_path: Option<String>,
    mru: Vec<String>,
    input: Entity<InputState>,
    results: Vec<QuickOpenMatch>,
    symbols: Vec<DocumentSymbolItem>,
    filtered_symbols: Vec<DocumentSymbolItem>,
    symbols_loading: bool,
    symbols_loaded: bool,
    symbols_error: Option<String>,
    ws_symbols: Vec<WorkspaceSymbolItem>,
    ws_loading: bool,
    ws_error: Option<String>,
    ws_generation: u64,
    selected: usize,
    search_generation: u64,
    cached_files: Option<Vec<String>>,
    on_pick: QuickOpenPickCallback,
    on_goto_line: Option<GoToLineCallback>,
    on_pick_symbol: Option<QuickOpenSymbolCallback>,
    fetch_symbols: Option<QuickOpenSymbolsFetch>,
    on_pick_workspace_symbol: Option<QuickOpenWorkspaceSymbolCallback>,
    fetch_workspace_symbols: Option<QuickOpenWorkspaceSymbolsFetch>,
    dialog_id: Rc<Cell<Option<DialogId>>>,
    _index_task: Option<Task<()>>,
    _search_task: Option<Task<()>>,
    _symbols_task: Option<Task<()>>,
    _ws_task: Option<Task<()>>,
    _sub: Subscription,
}

impl QuickOpenModal {
    #[allow(clippy::too_many_arguments)]
    fn new(
        source: WorkbenchSource,
        active_path: Option<String>,
        mru: Vec<String>,
        on_pick: QuickOpenPickCallback,
        on_goto_line: Option<GoToLineCallback>,
        on_pick_symbol: Option<QuickOpenSymbolCallback>,
        fetch_symbols: Option<QuickOpenSymbolsFetch>,
        on_pick_workspace_symbol: Option<QuickOpenWorkspaceSymbolCallback>,
        fetch_workspace_symbols: Option<QuickOpenWorkspaceSymbolsFetch>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Find file by name, :line[:col], @symbol, or #workspace…")
        });
        let sub = cx.subscribe_in(
            &input,
            window,
            |this, state, ev: &InputEvent, window, cx| match ev {
                InputEvent::Change => {
                    let q = state.read(cx).value().to_string();
                    this.refresh(q, cx);
                }
                InputEvent::PressEnter { .. } => {
                    let query = state.read(cx).value().to_string();
                    this.submit_query(&query, window, cx);
                }
                _ => {}
            },
        );
        let mut modal = Self {
            source,
            active_path,
            mru,
            input,
            results: Vec::new(),
            symbols: Vec::new(),
            filtered_symbols: Vec::new(),
            symbols_loading: false,
            symbols_loaded: false,
            symbols_error: None,
            ws_symbols: Vec::new(),
            ws_loading: false,
            ws_error: None,
            ws_generation: 0,
            selected: 0,
            search_generation: 0,
            cached_files: None,
            on_pick,
            on_goto_line,
            on_pick_symbol,
            fetch_symbols,
            on_pick_workspace_symbol,
            fetch_workspace_symbols,
            dialog_id: Rc::new(Cell::new(None)),
            _index_task: None,
            _search_task: None,
            _symbols_task: None,
            _ws_task: None,
            _sub: sub,
        };
        modal.start_initial_index(cx);
        modal
    }

    fn submit_query(&self, query: &str, window: &mut Window, cx: &mut App) {
        match parse_quick_open_query(query) {
            QuickOpenMode::GoToLine(raw) => {
                if let Some((line, col)) = parse_line_col_input(&raw)
                    && self.active_path.is_some()
                    && let Some(cb) = &self.on_goto_line
                {
                    let cb = Rc::clone(cb);
                    close_dialog_slot(&self.dialog_id, window, cx);
                    cb(line, col, window, cx);
                }
            }
            QuickOpenMode::Symbols(_) => {
                if let Some(sym) = self.filtered_symbols.get(self.selected).cloned()
                    && let Some(cb) = &self.on_pick_symbol
                {
                    let cb = Rc::clone(cb);
                    close_dialog_slot(&self.dialog_id, window, cx);
                    cb(sym, window, cx);
                }
            }
            QuickOpenMode::WorkspaceSymbols(_) => {
                if let Some(sym) = self.ws_symbols.get(self.selected).cloned()
                    && let Some(cb) = &self.on_pick_workspace_symbol
                {
                    let cb = Rc::clone(cb);
                    close_dialog_slot(&self.dialog_id, window, cx);
                    cb(sym, window, cx);
                }
            }
            QuickOpenMode::Files(_) => {
                if let Some(entry) = self.results.get(self.selected).cloned() {
                    let on_pick = Rc::clone(&self.on_pick);
                    close_dialog_slot(&self.dialog_id, window, cx);
                    on_pick(entry.path, window, cx);
                }
            }
        }
    }

    fn ensure_symbols_loaded(&mut self, query: String, cx: &mut Context<Self>) {
        if self.symbols_loaded {
            self.filtered_symbols = filter_document_symbols(&self.symbols, &query);
            self.selected = 0;
            cx.notify();
            return;
        }
        if self.symbols_loading {
            return;
        }
        let Some(fetch) = self.fetch_symbols.clone() else {
            self.symbols_loaded = true;
            self.symbols_error = Some("Open a file first to browse symbols".to_string());
            cx.notify();
            return;
        };
        self.symbols_loading = true;
        let task = fetch(cx);
        self._symbols_task = Some(cx.spawn(async move |this, cx| {
            let res = task.await;
            let _updated = this.update(cx, |this, cx| {
                this.symbols_loading = false;
                this.symbols_loaded = true;
                match res {
                    Ok(symbols) => {
                        this.symbols = symbols;
                        let current_query = this.input.read(cx).value().to_string();
                        if let QuickOpenMode::Symbols(q) = parse_quick_open_query(&current_query) {
                            this.filtered_symbols = filter_document_symbols(&this.symbols, &q);
                        } else {
                            this.filtered_symbols = this.symbols.clone();
                        }
                        this.selected = 0;
                        this.symbols_error = None;
                    }
                    Err(msg) => {
                        this.symbols.clear();
                        this.filtered_symbols.clear();
                        this.symbols_error = Some(msg);
                    }
                }
                cx.notify();
            });
        }));
    }

    fn refresh_workspace_symbols(&mut self, query: String, cx: &mut Context<Self>) {
        self.ws_generation = self.ws_generation.wrapping_add(1);
        let generation = self.ws_generation;
        self._ws_task = None;

        let Some(fetch) = self.fetch_workspace_symbols.clone() else {
            self.ws_loading = false;
            self.ws_symbols.clear();
            self.ws_error = Some("No language server available for workspace symbols.".to_string());
            return;
        };

        self.ws_loading = true;
        self.ws_error = None;
        self._ws_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(QUICK_OPEN_DEBOUNCE_MS))
                .await;
            let task = this.update(cx, |_, cx| fetch(query, cx)).ok();
            let Some(task) = task else {
                return;
            };
            let res = task.await;
            let _updated = this.update(cx, |this, cx| {
                if this.ws_generation != generation {
                    return;
                }
                this.ws_loading = false;
                match res {
                    Ok(symbols) => {
                        this.ws_symbols = symbols;
                        this.ws_error = None;
                        this.selected = 0;
                    }
                    Err(msg) => {
                        this.ws_symbols.clear();
                        this.ws_error = Some(msg);
                        this.selected = 0;
                    }
                }
                cx.notify();
            });
        }));
    }

    fn start_initial_index(&mut self, cx: &mut Context<Self>) {
        let source = self.source.clone();
        let core = std::sync::Arc::clone(&CoreGlobal::read(cx).core);
        self._index_task = Some(cx.spawn(async move |this, cx| {
            let indexed = cx
                .background_executor()
                .spawn(async move {
                    let (paths, complete) =
                        source.list_files(&core, QUICK_OPEN_INDEX_LIMIT).ok()?;
                    Some((paths, complete))
                })
                .await;
            let _updated = this.update(cx, |this, cx| {
                let Some((paths, complete)) = indexed else {
                    return;
                };
                if complete {
                    this.cached_files = Some(paths);
                    this.search_generation = this.search_generation.wrapping_add(1);
                    this._search_task = None;
                    let query = this.input.read(cx).value().to_string();
                    if let (Some(files), QuickOpenMode::Files(q)) =
                        (&this.cached_files, parse_quick_open_query(&query))
                    {
                        this.results =
                            filter_cached_files(files, &q, &this.mru, QUICK_OPEN_MAX_RESULTS);
                        this.selected = 0;
                    }
                    cx.notify();
                } else if this.search_generation == 0 {
                    this.results =
                        filter_cached_files(&paths, "", &this.mru, QUICK_OPEN_MAX_RESULTS);
                    this.selected = 0;
                    cx.notify();
                }
            });
        }));
    }

    fn apply_search_results(&mut self, generation: u64, results: Vec<String>) -> bool {
        if self.search_generation != generation || self.cached_files.is_some() {
            return false;
        }
        self.results = filter_cached_files(&results, "", &self.mru, QUICK_OPEN_MAX_RESULTS);
        self.selected = 0;
        true
    }

    fn refresh(&mut self, query: String, cx: &mut Context<Self>) {
        self.search_generation = self.search_generation.wrapping_add(1);
        let generation = self.search_generation;
        self._search_task = None;

        match parse_quick_open_query(&query) {
            QuickOpenMode::GoToLine(_) => {
                cx.notify();
                return;
            }
            QuickOpenMode::WorkspaceSymbols(ws_query) => {
                self.refresh_workspace_symbols(ws_query, cx);
                cx.notify();
                return;
            }
            QuickOpenMode::Symbols(sym_query) => {
                self.ensure_symbols_loaded(sym_query, cx);
                cx.notify();
                return;
            }
            QuickOpenMode::Files(file_query) => {
                if let Some(files) = &self.cached_files {
                    self.results = filter_cached_files(
                        files,
                        &file_query,
                        &this_mru(&self.mru),
                        QUICK_OPEN_MAX_RESULTS,
                    );
                    self.selected = 0;
                    cx.notify();
                    return;
                }

                let source = self.source.clone();
                let core = std::sync::Arc::clone(&CoreGlobal::read(cx).core);
                self._search_task = Some(cx.spawn(async move |this, cx| {
                    cx.background_executor()
                        .timer(Duration::from_millis(QUICK_OPEN_DEBOUNCE_MS))
                        .await;
                    let found =
                        cx.background_executor()
                            .spawn(async move {
                                source.find_files(&core, &file_query).unwrap_or_default()
                            })
                            .await;
                    let _updated = this.update(cx, |this, cx| {
                        if this.apply_search_results(generation, found) {
                            cx.notify();
                        }
                    });
                }));
            }
        }
    }
}

fn this_mru(mru: &[String]) -> &[String] {
    mru
}

impl Render for QuickOpenModal {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let palette = OxideTheme::read(cx).palette;
        let query = self.input.read(cx).value().to_string();
        let mode = parse_quick_open_query(&query);
        let active_path = self.active_path.clone();
        let results = self.results.clone();
        let filtered_symbols = self.filtered_symbols.clone();
        let selected = self.selected;
        let dialog_id = Rc::clone(&self.dialog_id);

        v_flex()
            .w_full()
            .gap_2()
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                let query = this.input.read(cx).value().to_string();
                let mode = parse_quick_open_query(&query);
                let list_len = match mode {
                    QuickOpenMode::Files(_) => this.results.len(),
                    QuickOpenMode::Symbols(_) => this.filtered_symbols.len(),
                    QuickOpenMode::WorkspaceSymbols(_) => this.ws_symbols.len(),
                    QuickOpenMode::GoToLine(_) => 0,
                };
                match ev.keystroke.key.as_str() {
                    "down" if list_len > 0 => {
                        this.selected = (this.selected + 1).min(list_len - 1);
                        cx.notify();
                        cx.stop_propagation();
                    }
                    "up" if list_len > 0 => {
                        this.selected = this.selected.saturating_sub(1);
                        cx.notify();
                        cx.stop_propagation();
                    }
                    "enter" => {
                        this.submit_query(&query, window, cx);
                        cx.stop_propagation();
                    }
                    _ => {}
                }
            }))
            .child(Input::new(&self.input).small())
            .child(match mode {
                QuickOpenMode::GoToLine(raw) => {
                    let parsed_line_col = parse_line_col_input(&raw);
                    let (label, clickable) = match (&active_path, parsed_line_col) {
                        (Some(p), Some((line, Some(col)))) => {
                            (format!("Go to line {line}, column {col} in {p}"), true)
                        }
                        (Some(p), Some((line, None))) => {
                            (format!("Go to line {line} in {p}"), true)
                        }
                        (None, _) => ("Open a file first to jump to a line".to_string(), false),
                        (Some(_), None) => (
                            "Type :line or :line:col (e.g. :42 or :42:10)".to_string(),
                            false,
                        ),
                    };
                    let on_goto_line = self.on_goto_line.clone();
                    let dialog_id_row = Rc::clone(&dialog_id);
                    v_flex()
                        .child(
                            h_flex()
                                .id("qo-goto-line-row")
                                .px_2p5()
                                .py_1p5()
                                .rounded(theme.radius)
                                .when(clickable, |el| {
                                    el.cursor_pointer()
                                        .bg(theme.list_active)
                                        .hover(|h| h.bg(theme.list_hover))
                                        .active(|h| h.bg(palette.element_active))
                                        .on_click(move |_, window, cx| {
                                            if let (Some((line, col)), Some(cb)) =
                                                (parsed_line_col, on_goto_line.as_ref())
                                            {
                                                close_dialog_slot(&dialog_id_row, window, cx);
                                                cb(line, col, window, cx);
                                            }
                                        })
                                })
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(if clickable {
                                            theme.foreground
                                        } else {
                                            theme.muted_foreground
                                        })
                                        .truncate()
                                        .child(label),
                                ),
                        )
                        .into_any_element()
                }
                QuickOpenMode::WorkspaceSymbols(ws_query) => {
                    if self.ws_loading {
                        div()
                            .id("qo-ws-symbols-loading")
                            .px_2p5()
                            .py_2()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child("Searching workspace symbols…")
                            .into_any_element()
                    } else if let Some(err) = &self.ws_error {
                        div()
                            .id("qo-workspace-symbols-error")
                            .test_support()
                            .px_2p5()
                            .py_2()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(err.clone())
                            .into_any_element()
                    } else if self.ws_symbols.is_empty() {
                        div()
                            .id("qo-workspace-symbols-empty")
                            .test_support()
                            .px_2p5()
                            .py_2()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(if ws_query.is_empty() {
                                "Type a symbol name after # to search the Project."
                            } else {
                                "No matching workspace symbols."
                            })
                            .into_any_element()
                    } else {
                        let on_pick_ws = self.on_pick_workspace_symbol.clone();
                        v_flex()
                            .id("workspace-symbol-list")
                            .test_support()
                            .max_h(px(320.))
                            .overflow_y_scrollbar()
                            .gap_0p5()
                            .children(self.ws_symbols.clone().into_iter().enumerate().map(
                                |(idx, sym)| {
                                    let s_click = sym.clone();
                                    let on_pick_ws = on_pick_ws.clone();
                                    let dialog_id_row = Rc::clone(&dialog_id);
                                    let kind = symbol_kind_label(sym.kind);
                                    let line_1based = sym.range.start.line + 1;
                                    h_flex()
                                        .id(("qo-ws-sym-row", idx))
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
                                            if let Some(cb) = on_pick_ws.as_ref() {
                                                close_dialog_slot(&dialog_id_row, window, cx);
                                                cb(s_click.clone(), window, cx);
                                            }
                                        })
                                        .child(
                                            h_flex()
                                                .gap_2()
                                                .items_center()
                                                .min_w_0()
                                                .child(
                                                    div()
                                                        .flex_none()
                                                        .text_xs()
                                                        .text_color(palette.text_accent)
                                                        .child(kind),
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
                                                .flex_none()
                                                .text_xs()
                                                .text_color(theme.muted_foreground)
                                                .child(format!("{}:{line_1based}", sym.path)),
                                        )
                                },
                            ))
                            .into_any_element()
                    }
                }
                QuickOpenMode::Symbols(_) => {
                    if self.symbols_loading {
                        div()
                            .id("qo-symbols-loading")
                            .px_2p5()
                            .py_2()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child("Loading symbols…")
                            .into_any_element()
                    } else if let Some(err) = &self.symbols_error {
                        div()
                            .id("qo-symbols-error")
                            .px_2p5()
                            .py_2()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(err.clone())
                            .into_any_element()
                    } else if filtered_symbols.is_empty() {
                        div()
                            .id("qo-symbols-empty")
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
                        let on_pick_symbol = self.on_pick_symbol.clone();
                        v_flex()
                            .id("symbol-list")
                            .test_support()
                            .max_h(px(320.))
                            .overflow_y_scrollbar()
                            .gap_0p5()
                            .children(filtered_symbols.into_iter().enumerate().map(|(idx, sym)| {
                                let s_click = sym.clone();
                                let on_pick_symbol = on_pick_symbol.clone();
                                let dialog_id_row = Rc::clone(&dialog_id);
                                let kind = symbol_kind_label(sym.kind);
                                let line_1based = sym.selection_range.start.line + 1;
                                let indent = (sym.depth.min(4) as f32) * 12.0;
                                h_flex()
                                    .id(("qo-sym-row", idx))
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
                                        if let Some(cb) = on_pick_symbol.as_ref() {
                                            close_dialog_slot(&dialog_id_row, window, cx);
                                            cb(s_click.clone(), window, cx);
                                        }
                                    })
                                    .child(
                                        h_flex()
                                            .pl(px(indent))
                                            .gap_2()
                                            .items_center()
                                            .min_w_0()
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .text_color(palette.text_accent)
                                                    .child(kind),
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
                    }
                }
                QuickOpenMode::Files(_) => v_flex()
                    .id("symbol-list")
                    .test_support()
                    .max_h(px(320.))
                    .overflow_y_scrollbar()
                    .gap_0p5()
                    .children(results.into_iter().enumerate().map(|(idx, entry)| {
                        let p_click = entry.path.clone();
                        let on_pick = Rc::clone(&self.on_pick);
                        let dialog_id_row = Rc::clone(&dialog_id);
                        h_flex()
                            .id(("qo-row", idx))
                            .test_support()
                            .px_2p5()
                            .py_1p5()
                            .rounded(theme.radius)
                            .cursor_pointer()
                            .when(idx == selected, |el| el.bg(theme.list_active))
                            .hover(|el| el.bg(theme.list_hover))
                            .active(|el| el.bg(palette.element_active))
                            .on_click(move |_, window, cx| {
                                close_dialog_slot(&dialog_id_row, window, cx);
                                on_pick(p_click.clone(), window, cx);
                            })
                            .child(render_highlighted_path(
                                &entry.path,
                                &entry.matched_indices,
                                theme.foreground,
                                palette.text_accent,
                            ))
                    }))
                    .into_any_element(),
            })
    }
}

impl CodeWorkbenchView {
    pub fn on_workspace_symbols_action(
        &mut self,
        _: &WorkspaceSymbols,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_workspace_symbols(window, cx);
    }

    pub fn open_workspace_symbols(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_quick_open_with_prefix("#", window, cx);
    }

    pub fn toggle_quick_open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.take_or_toggle_modal(EditorModalKind::QuickOpen, window, cx) {
            return;
        }
        self.open_quick_open_with_prefix("", window, cx);
    }

    fn open_quick_open_with_prefix(
        &mut self,
        initial_prefix: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some((EditorModalKind::QuickOpen, id)) = self.active_modal_dialog.take() {
            window.close_dialog_by_id(id, cx);
        }
        let weak_pick = cx.entity().downgrade();
        let weak_goto = cx.entity().downgrade();
        let weak_sym = cx.entity().downgrade();
        let weak_fetch = cx.entity().downgrade();
        let weak_ws_sym = cx.entity().downgrade();
        let weak_ws_fetch = cx.entity().downgrade();
        let weak_close = cx.entity().downgrade();
        let active_path = self.model.active_path().map(str::to_string);
        let mru = self.quick_open_mru_paths();
        let source = self.source();
        let sym_path = active_path.clone();
        let fetch_symbols: Option<QuickOpenSymbolsFetch> = active_path.as_ref().map(|_| {
            Rc::new(move |cx: &mut App| {
                let Some(entity) = weak_fetch.upgrade() else {
                    return Task::ready(Err("Editor unavailable".to_string()));
                };
                entity.update(cx, |this, cx| {
                    let Some(tab) = this.active_tab() else {
                        return Task::ready(Err("Open a file first to browse symbols".to_string()));
                    };
                    if tab.loading || tab.binary {
                        return Task::ready(Err("Symbols unavailable for this file".to_string()));
                    }
                    let path = tab.path.clone();
                    let lang = tab.effective_language();
                    let text = tab.editor_text(cx);
                    this.fetch_document_symbols_with_fallback(&path, &lang, text, cx)
                })
            }) as QuickOpenSymbolsFetch
        });
        let fetch_workspace_symbols: Option<QuickOpenWorkspaceSymbolsFetch> =
            Some(Rc::new(move |query: String, cx: &mut App| {
                let Some(entity) = weak_ws_fetch.upgrade() else {
                    return Task::ready(Err("Editor unavailable".to_string()));
                };
                entity.update(cx, |this, cx| {
                    let preferred_lang = this
                        .active_tab()
                        .map(EditorTab::effective_language)
                        .and_then(|l| this.server_language_for(&l));
                    this.lsp
                        .request_workspace_symbols(preferred_lang.as_deref(), &query, cx)
                })
            }));
        let modal = cx.new(|cx| {
            QuickOpenModal::new(
                source,
                active_path,
                mru,
                Rc::new(move |path, window, cx| {
                    let _updated = weak_pick.update(cx, |this, cx| {
                        this.open_file(path, true, window, cx);
                        (this.on_reveal_code_half)(cx);
                        this.focus(window, cx);
                    });
                }),
                Some(Rc::new(move |line, col, window, cx| {
                    let _updated = weak_goto.update(cx, |this, cx| {
                        this.go_to_line_1based(line, col, window, cx);
                    });
                })),
                Some(Rc::new(move |sym, window, cx| {
                    if let Some(target_path) = sym_path.clone() {
                        let _updated = weak_sym.update(cx, |this, cx| {
                            let start = sym.selection_range.start;
                            this.jump_to(&target_path, start.line, start.character, window, cx);
                        });
                    }
                })),
                fetch_symbols,
                Some(Rc::new(move |sym, window, cx| {
                    let _updated = weak_ws_sym.update(cx, |this, cx| {
                        let start = sym.range.start;
                        this.jump_to(&sym.path, start.line, start.character, window, cx);
                        (this.on_reveal_code_half)(cx);
                    });
                })),
                fetch_workspace_symbols,
                window,
                cx,
            )
        });
        let modal_for_dialog = modal.clone();
        let dialog_id = window.open_dialog(cx, move |dialog, _, _| {
            let weak_close = weak_close.clone();
            dialog
                .title("Quick Open")
                .w(px(560.))
                .on_close(move |_, _, cx| {
                    let _updated = weak_close.update(cx, |this, _| {
                        if this
                            .active_modal_dialog
                            .is_some_and(|(k, _)| k == EditorModalKind::QuickOpen)
                        {
                            this.active_modal_dialog = None;
                        }
                    });
                })
                .child(modal_for_dialog.clone())
        });
        modal.read(cx).dialog_id.set(Some(dialog_id));
        let prefix = initial_prefix.to_string();
        modal.update(cx, |m, cx| {
            m.input.update(cx, |s, cx| {
                if !prefix.is_empty() {
                    s.set_value(prefix.clone(), window, cx);
                }
                s.focus(window, cx);
            });
            if !prefix.is_empty() {
                m.refresh(prefix, cx);
            }
        });
        self.active_modal_dialog = Some((EditorModalKind::QuickOpen, dialog_id));
    }

    pub(super) fn quick_open_mru_paths(&self) -> Vec<String> {
        let mut out = Vec::new();
        if let Some(active) = self.model.active_path() {
            out.push(active.to_string());
        }
        for tab in self.model.tabs().iter().rev() {
            if !out.contains(&tab.path) {
                out.push(tab.path.clone());
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn quick_open_in_memory_filter_scales_sub_millisecond_on_8000_paths() {
        let paths: Vec<String> = (0..8000)
            .map(|i| format!("crates/pkg_{:03}/src/module_{:02}.rs", i / 10, i % 10))
            .collect();

        let start = std::time::Instant::now();
        let hits = filter_cached_files(&paths, "pkg_079", &[], QUICK_OPEN_MAX_RESULTS);
        let misses =
            filter_cached_files(&paths, "zzz_no_match_anywhere", &[], QUICK_OPEN_MAX_RESULTS);
        let elapsed = start.elapsed();
        eprintln!(
            "PERF-07 filter_cached_files (2 queries over 8000 paths): {:.3} ms",
            elapsed.as_secs_f64() * 1000.0
        );
        assert_eq!(hits.len(), 10);
        assert!(misses.is_empty());
        assert!(!hits[0].matched_indices.is_empty());
        #[cfg(not(debug_assertions))]
        assert!(
            elapsed < Duration::from_millis(2),
            "in-memory filter took {elapsed:?}, expected < 2ms"
        );
    }

    #[gpui_kit::test]
    async fn quick_open_drops_stale_generations_and_uses_cached_index(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let temp = tempfile::tempdir().expect("tempdir");
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(repo.join("src")).expect("mkdir");
        std::fs::write(repo.join("src/alpha.rs"), "fn a() {}\n").expect("write alpha");
        std::fs::write(repo.join("src/beta.rs"), "fn b() {}\n").expect("write beta");
        std::fs::write(repo.join("src/gamma.rs"), "fn g() {}\n").expect("write gamma");

        let core = Arc::new(oxide_core::Core::open(temp.path()).expect("open core"));
        let project = core
            .add_project(repo.to_str().unwrap())
            .expect("add project");
        let storage = oxide_ui::storage::UiStorage::in_memory();
        cx.update(|cx| {
            crate::test_support::init_app(&core, storage, cx);
        });

        let mru = vec!["src/gamma.rs".to_string()];
        let (modal, window) = cx.add_window_view(|window, cx| {
            QuickOpenModal::new(
                WorkbenchSource::Project(project.id),
                None,
                mru,
                Rc::new(|_, _, _| {}),
                None,
                None,
                None,
                None,
                None,
                window,
                cx,
            )
        });
        window.run_until_parked();

        // Initial background index should have populated cached_files and put MRU gamma first.
        modal.read_with(window, |m, _| {
            assert_eq!(m.cached_files.as_ref().map(Vec::len), Some(3));
            assert_eq!(m.results.len(), 3);
            assert_eq!(m.results[0].path, "src/gamma.rs");
        });

        // Rapid sequential typing filters synchronously from cached_files with no extra scans.
        modal.update(window, |m, cx| {
            m.refresh("a".to_string(), cx);
            m.refresh("be".to_string(), cx);
            m.refresh("bet".to_string(), cx);
            m.refresh("beta".to_string(), cx);
            assert_eq!(m.results[0].path, "src/beta.rs");
        });

        // Verify generation guard rejects out-of-order responses when uncached.
        modal.update(window, |m, cx| {
            m.cached_files = None;
            m.refresh("alpha".to_string(), cx);
            let gen1 = m.search_generation;
            m.refresh("gamma".to_string(), cx);
            let gen2 = m.search_generation;
            assert!(gen2 > gen1);

            // Stale response for gen1 is dropped.
            assert!(!m.apply_search_results(gen1, vec!["src/alpha.rs".to_string()]));
            // Current response for gen2 is accepted.
            assert!(m.apply_search_results(gen2, vec!["src/gamma.rs".to_string()]));
            assert_eq!(m.results[0].path, "src/gamma.rs");
        });
    }
}
