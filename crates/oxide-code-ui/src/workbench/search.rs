//! Project-wide Search and Replace in Files drawer for the Code workspace (#944).

use oxide_core::{
    SearchCancel, SearchMatch, SearchOptions, SearchResults, parse_glob_list, replace_in_text,
};

use super::*;

/// Confirm Replace All when affecting at least this many matches or files.
pub(super) const REPLACE_ALL_CONFIRM_MATCHES: usize = 10;
pub(super) const REPLACE_ALL_CONFIRM_FILES: usize = 5;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum SearchRow {
    File {
        path: String,
        match_count: usize,
        collapsed: bool,
        truncated: bool,
    },
    Match {
        path: String,
        m: SearchMatch,
    },
}

struct SearchInputs {
    query: Entity<InputState>,
    replace: Entity<InputState>,
    include: Entity<InputState>,
    exclude: Entity<InputState>,
    _subs: Vec<Subscription>,
}

pub(super) struct ProjectSearchState {
    pub(super) open: bool,
    pub(super) replace_open: bool,
    pub(super) show_filters: bool,
    pub(super) query: String,
    pub(super) replacement: String,
    pub(super) include_glob: String,
    pub(super) exclude_glob: String,
    pub(super) case_sensitive: bool,
    pub(super) whole_word: bool,
    pub(super) is_regex: bool,
    pub(super) include_ignored: bool,
    pub(super) searching: bool,
    pub(super) error: Option<String>,
    pub(super) status_message: Option<String>,
    pub(super) results: Option<SearchResults>,
    pub(super) collapsed_files: BTreeSet<String>,
    pub(super) selected_index: usize,
    pub(super) confirm_replace_all: Option<(usize, usize)>,
    cancel: Option<SearchCancel>,
    search_gen: u64,
    inputs: Option<SearchInputs>,
    focus_handle: Option<FocusHandle>,
}

impl Default for ProjectSearchState {
    fn default() -> Self {
        Self {
            open: false,
            replace_open: false,
            show_filters: false,
            query: String::new(),
            replacement: String::new(),
            include_glob: String::new(),
            exclude_glob: String::new(),
            case_sensitive: false,
            whole_word: false,
            is_regex: false,
            include_ignored: false,
            searching: false,
            error: None,
            status_message: None,
            results: None,
            collapsed_files: BTreeSet::new(),
            selected_index: 0,
            confirm_replace_all: None,
            cancel: None,
            search_gen: 0,
            inputs: None,
            focus_handle: None,
        }
    }
}

impl ProjectSearchState {
    pub(super) fn options(&self) -> SearchOptions {
        let mut opts = SearchOptions::new(self.query.clone());
        opts.case_sensitive = self.case_sensitive;
        opts.whole_word = self.whole_word;
        opts.is_regex = self.is_regex;
        opts.include_ignored = self.include_ignored;
        opts.include_globs = parse_glob_list(&self.include_glob);
        opts.exclude_globs = parse_glob_list(&self.exclude_glob);
        opts
    }

    pub(super) fn visible_rows(&self) -> Vec<SearchRow> {
        let Some(results) = &self.results else {
            return Vec::new();
        };
        let mut rows = Vec::new();
        for file in &results.files {
            let collapsed = self.collapsed_files.contains(&file.path);
            rows.push(SearchRow::File {
                path: file.path.clone(),
                match_count: file.matches.len(),
                collapsed,
                truncated: file.truncated,
            });
            if !collapsed {
                for m in &file.matches {
                    rows.push(SearchRow::Match {
                        path: file.path.clone(),
                        m: m.clone(),
                    });
                }
            }
        }
        rows
    }

    pub(super) fn toggle_file_collapsed(&mut self, path: &str) {
        if !self.collapsed_files.remove(path) {
            self.collapsed_files.insert(path.to_string());
        }
        let max_idx = self.visible_rows().len().saturating_sub(1);
        self.selected_index = self.selected_index.min(max_idx);
    }

    pub(super) fn move_selection(&mut self, delta: isize) {
        let len = self.visible_rows().len();
        if len == 0 {
            self.selected_index = 0;
            return;
        }
        let next = self.selected_index as isize + delta;
        self.selected_index = next.clamp(0, (len - 1) as isize) as usize;
    }

    pub(super) fn needs_replace_all_confirm(&self) -> Option<(usize, usize)> {
        let results = self.results.as_ref()?;
        let matches = results.total_matches;
        let files = results.files.len();
        if matches >= REPLACE_ALL_CONFIRM_MATCHES || files >= REPLACE_ALL_CONFIRM_FILES {
            Some((matches, files))
        } else {
            None
        }
    }

    pub(super) fn cancel_in_flight(&mut self) {
        if let Some(cancel) = self.cancel.take() {
            cancel.cancel();
        }
        self.searching = false;
    }
}

fn byte_offset_for_line_col(text: &str, line_1based: u32, col_bytes: u32) -> usize {
    let target_line = line_1based.saturating_sub(1) as usize;
    let mut offset = 0usize;
    for (idx, segment) in text.split_inclusive('\n').enumerate() {
        if idx == target_line {
            let line = segment
                .strip_suffix('\n')
                .unwrap_or(segment)
                .strip_suffix('\r')
                .unwrap_or(segment.strip_suffix('\n').unwrap_or(segment));
            let col = (col_bytes as usize).min(line.len());
            return offset + col;
        }
        offset += segment.len();
    }
    text.len()
}

impl CodeWorkbenchView {
    fn ensure_search_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.search_state.focus_handle.is_none() {
            self.search_state.focus_handle = Some(cx.focus_handle());
        }
        if self.search_state.inputs.is_some() {
            return;
        }
        let query = cx.new(|cx| InputState::new(window, cx).placeholder("Search in files…"));
        let replace = cx.new(|cx| InputState::new(window, cx).placeholder("Replace with…"));
        let include =
            cx.new(|cx| InputState::new(window, cx).placeholder("Files to include (e.g. *.rs)"));
        let exclude = cx
            .new(|cx| InputState::new(window, cx).placeholder("Files to exclude (e.g. target/**)"));

        let q_sub = cx.subscribe_in(
            &query,
            window,
            |this, state, event: &InputEvent, window, cx| match event {
                InputEvent::Change => {
                    let next = state.read(cx).value().to_string();
                    if next != this.search_state.query {
                        this.search_state.query = next;
                        this.search_state.confirm_replace_all = None;
                        this.search_state.status_message = None;
                        this.trigger_project_search(window, cx);
                    }
                }
                InputEvent::PressEnter { .. } => {
                    this.trigger_project_search(window, cx);
                }
                _ => {}
            },
        );
        let r_sub = cx.subscribe_in(
            &replace,
            window,
            |this, state, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::Change) {
                    this.search_state.replacement = state.read(cx).value().to_string();
                    this.search_state.confirm_replace_all = None;
                    cx.notify();
                } else if matches!(event, InputEvent::PressEnter { .. }) {
                    this.request_replace_all(window, cx);
                }
            },
        );
        let i_sub = cx.subscribe_in(
            &include,
            window,
            |this, state, event: &InputEvent, window, cx| match event {
                InputEvent::Change => {
                    this.search_state.include_glob = state.read(cx).value().to_string();
                    this.trigger_project_search(window, cx);
                }
                InputEvent::PressEnter { .. } => {
                    this.trigger_project_search(window, cx);
                }
                _ => {}
            },
        );
        let e_sub = cx.subscribe_in(
            &exclude,
            window,
            |this, state, event: &InputEvent, window, cx| match event {
                InputEvent::Change => {
                    this.search_state.exclude_glob = state.read(cx).value().to_string();
                    this.trigger_project_search(window, cx);
                }
                InputEvent::PressEnter { .. } => {
                    this.trigger_project_search(window, cx);
                }
                _ => {}
            },
        );

        self.search_state.inputs = Some(SearchInputs {
            query,
            replace,
            include,
            exclude,
            _subs: vec![q_sub, r_sub, i_sub, e_sub],
        });
    }

    pub(super) fn on_search_in_files_action(
        &mut self,
        _: &SearchInFiles,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_project_search(false, window, cx);
    }

    pub(super) fn on_replace_in_files_action(
        &mut self,
        _: &ReplaceInFiles,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_project_search(true, window, cx);
    }

    pub fn open_project_search(
        &mut self,
        with_replace: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        (self.on_reveal_code_half)(cx);
        self.ensure_search_inputs(window, cx);
        self.search_state.open = true;
        if with_replace {
            self.search_state.replace_open = true;
        }
        self.search_state.confirm_replace_all = None;
        self.search_state.status_message = None;

        // Prefill query with the active editor selection when non-empty.
        let selected = self
            .active_focused_editor(window, cx)
            .map(|(editor, _)| editor)
            .or_else(|| {
                self.active_tab()
                    .filter(|t| t.has_text_buffer())
                    .map(|t| t.buffer.editor_state.clone())
            })
            .and_then(|editor| {
                let state = editor.read(cx);
                let range = state.selected_range();
                if range.is_empty() {
                    return None;
                }
                let text = state.value().to_string();
                let start = range.start.min(text.len());
                let end = range.end.min(text.len()).max(start);
                let slice = text.get(start..end)?.lines().next()?.to_string();
                if slice.is_empty() { None } else { Some(slice) }
            });

        if let Some(prefill) = selected {
            self.search_state.query = prefill.clone();
            if let Some(inputs) = &self.search_state.inputs {
                inputs
                    .query
                    .update(cx, |s, cx| s.set_value(prefill, window, cx));
            }
        }

        if let Some(inputs) = &self.search_state.inputs {
            let focus_target = if with_replace && !self.search_state.query.is_empty() {
                inputs.replace.clone()
            } else {
                inputs.query.clone()
            };
            focus_target.update(cx, |s, cx| s.focus(window, cx));
        }

        if !self.search_state.query.is_empty() {
            self.trigger_project_search(window, cx);
        }
        cx.notify();
    }

    pub fn close_project_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search_state.cancel_in_flight();
        self.search_state.open = false;
        self.search_state.confirm_replace_all = None;
        if let Some(tab) = self.active_tab()
            && tab.has_text_buffer()
        {
            tab.buffer
                .editor_state
                .update(cx, |s, cx| s.focus(window, cx));
        }
        cx.notify();
    }

    pub fn trigger_project_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search_state.cancel_in_flight();
        self.search_state.error = None;
        self.search_state.confirm_replace_all = None;

        if self.search_state.query.is_empty() {
            self.search_state.results = None;
            self.search_state.selected_index = 0;
            cx.notify();
            return;
        }

        let options = self.search_state.options();
        let cancel = SearchCancel::new();
        self.search_state.cancel = Some(cancel.clone());
        self.search_state.searching = true;
        self.search_state.search_gen = self.search_state.search_gen.wrapping_add(1);
        let search_gen = self.search_state.search_gen;

        let project_id = self.project_id;
        let ssh_host = self.ssh_host.clone();
        let root_path = self.root_path.clone();

        run_core_in(
            window,
            cx,
            move |core| {
                if let Some(host) = ssh_host {
                    core.search_ssh_files(&host.connection_key, &root_path, options, cancel)
                } else if let Some(pid) = project_id {
                    core.search_project_files(pid, &options, Some(&cancel))
                } else {
                    core.search_folder_files(&root_path, &options, Some(&cancel))
                }
            },
            move |this, result, _window, cx| {
                if this.search_state.search_gen != search_gen {
                    return;
                }
                this.search_state.searching = false;
                this.search_state.cancel = None;
                match result {
                    Ok(results) => {
                        if results.cancelled {
                            return;
                        }
                        this.search_state.error = None;
                        this.search_state.results = Some(results);
                        this.search_state.selected_index = 0;
                    }
                    Err(err) => {
                        this.search_state.results = None;
                        this.search_state.error = Some(err.to_string());
                    }
                }
                cx.notify();
            },
        )
        .detach();
        cx.notify();
    }

    pub(super) fn open_search_match(
        &mut self,
        path: &str,
        m: &SearchMatch,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let line_0 = m.line.saturating_sub(1);
        self.jump_to(path, line_0, m.col, window, cx);
        if let Some(tab) = self.model.tab(path)
            && !tab.loading
            && tab.has_text_buffer()
        {
            let match_len = m.match_len as usize;
            let line_1 = m.line;
            let col = m.col;
            tab.buffer.editor_state.update(cx, |s, cx| {
                let text = s.value().to_string();
                let start = byte_offset_for_line_col(&text, line_1, col);
                let end = start.saturating_add(match_len).min(text.len());
                s.set_selected_range(start..end, cx);
            });
        }
    }

    pub(super) fn activate_selected_search_row(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let rows = self.search_state.visible_rows();
        let Some(row) = rows.get(self.search_state.selected_index).cloned() else {
            return;
        };
        match row {
            SearchRow::File { path, .. } => {
                self.search_state.toggle_file_collapsed(&path);
                cx.notify();
            }
            SearchRow::Match { path, m } => {
                self.open_search_match(&path, &m, window, cx);
            }
        }
    }

    pub(super) fn replace_single_search_match(
        &mut self,
        path: String,
        m: SearchMatch,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.replace_paths(vec![path], Some((m.line, m.col)), window, cx);
    }

    pub(super) fn replace_file_search_matches(
        &mut self,
        path: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.replace_paths(vec![path], None, window, cx);
    }

    pub(super) fn request_replace_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(counts) = self.search_state.needs_replace_all_confirm() {
            self.search_state.confirm_replace_all = Some(counts);
            cx.notify();
            return;
        }
        self.execute_replace_all(window, cx);
    }

    pub(super) fn execute_replace_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search_state.confirm_replace_all = None;
        let Some(results) = &self.search_state.results else {
            return;
        };
        let paths: Vec<String> = results.files.iter().map(|f| f.path.clone()).collect();
        self.replace_paths(paths, None, window, cx);
    }

    fn replace_paths(
        &mut self,
        paths: Vec<String>,
        single_match: Option<(u32, u32)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if paths.is_empty() || self.search_state.query.is_empty() {
            return;
        }
        let options = self.search_state.options();
        let replacement = self.search_state.replacement.clone();

        let mut open_paths = Vec::new();
        let mut unopened_paths = Vec::new();
        for path in paths {
            if self
                .model
                .tab(&path)
                .is_some_and(|tab| !tab.loading && tab.has_text_buffer())
            {
                open_paths.push(path);
            } else {
                unopened_paths.push(path);
            }
        }

        let mut open_replaced = 0usize;
        let mut open_files_changed = 0usize;
        let mut first_error: Option<String> = None;

        // Open tabs update live in memory (undoable per tab via EditorState).
        for path in open_paths {
            let Some(tab) = self.model.tab(&path) else {
                continue;
            };
            let current = tab.buffer.editor_state.read(cx).value().to_string();
            match replace_in_text(&current, &options, &replacement, single_match) {
                Ok((updated, count)) if count > 0 => {
                    tab.buffer.editor_state.update(cx, |s, cx| {
                        s.set_value(updated, window, cx);
                    });
                    open_replaced += count;
                    open_files_changed += 1;
                }
                Ok(_) => {}
                Err(err) => {
                    first_error = Some(err.to_string());
                    break;
                }
            }
        }

        if let Some(err) = first_error {
            self.search_state.error = Some(err);
            cx.notify();
            return;
        }

        if unopened_paths.is_empty() {
            if open_replaced > 0 {
                self.search_state.status_message = Some(format!(
                    "Replaced {open_replaced} match{} in {open_files_changed} open file{}.",
                    if open_replaced == 1 { "" } else { "es" },
                    if open_files_changed == 1 { "" } else { "s" },
                ));
            }
            self.trigger_project_search(window, cx);
            return;
        }

        let project_id = self.project_id;
        let ssh_host = self.ssh_host.clone();
        let root_path = self.root_path.clone();

        run_core_in(
            window,
            cx,
            move |core| {
                if let Some(host) = ssh_host {
                    core.replace_ssh_files(
                        &host.connection_key,
                        &root_path,
                        unopened_paths,
                        options,
                        replacement,
                        single_match,
                    )
                } else if let Some(pid) = project_id {
                    core.replace_project_files(
                        pid,
                        &unopened_paths,
                        &options,
                        &replacement,
                        single_match,
                    )
                } else {
                    core.replace_folder_files(
                        &root_path,
                        &unopened_paths,
                        &options,
                        &replacement,
                        single_match,
                    )
                }
            },
            move |this, result, window, cx| match result {
                Ok(res) => {
                    let total = open_replaced + res.total_replaced;
                    let file_count = open_files_changed + res.files.len();
                    this.search_state.error = None;
                    this.search_state.status_message = Some(format!(
                        "Replaced {total} match{} in {file_count} file{}.",
                        if total == 1 { "" } else { "es" },
                        if file_count == 1 { "" } else { "s" },
                    ));
                    this.trigger_project_search(window, cx);
                }
                Err(err) => {
                    this.search_state.error = Some(format!("Replace failed (rolled back): {err}"));
                    cx.notify();
                }
            },
        )
        .detach();
    }

    pub(super) fn on_search_drawer_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.search_state.open {
            return;
        }
        match event.keystroke.key.as_str() {
            "escape" => {
                if self.search_state.confirm_replace_all.is_some() {
                    self.search_state.confirm_replace_all = None;
                    cx.notify();
                } else {
                    self.close_project_search(window, cx);
                }
                cx.stop_propagation();
            }
            "down" => {
                self.search_state.move_selection(1);
                cx.notify();
                cx.stop_propagation();
            }
            "up" => {
                self.search_state.move_selection(-1);
                cx.notify();
                cx.stop_propagation();
            }
            "enter" => {
                if self.search_state.confirm_replace_all.is_some() {
                    self.execute_replace_all(window, cx);
                    cx.stop_propagation();
                } else if !self.search_state.visible_rows().is_empty()
                    && self
                        .search_state
                        .focus_handle
                        .as_ref()
                        .is_some_and(|fh| fh.is_focused(window))
                {
                    self.activate_selected_search_row(window, cx);
                    cx.stop_propagation();
                }
            }
            _ => {}
        }
    }

    pub(super) fn render_search_drawer(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let palette = OxideTheme::read(cx).palette;
        let rows = self.search_state.visible_rows();
        let selected_idx = self.search_state.selected_index;
        let focus = self.search_state.focus_handle.clone();

        let summary = if self.search_state.searching {
            "Searching…".to_string()
        } else if let Some(results) = &self.search_state.results {
            let mut text = format!(
                "{} match{} in {} file{}",
                results.total_matches,
                if results.total_matches == 1 { "" } else { "es" },
                results.files.len(),
                if results.files.len() == 1 { "" } else { "s" },
            );
            if results.truncated {
                text.push_str(" (truncated)");
            }
            if results.skipped_binary > 0 || results.skipped_large > 0 {
                text.push_str(&format!(
                    " · skipped {} binary, {} large",
                    results.skipped_binary, results.skipped_large
                ));
            }
            text
        } else {
            "Type to search across the workspace".to_string()
        };

        let mut drawer = v_flex()
            .id("project-search-drawer")
            .test_support()
            .w_full()
            .max_h(px(300.0))
            .flex_shrink_0()
            .border_t_1()
            .border_color(theme.border)
            .bg(theme.sidebar)
            .on_key_down(cx.listener(Self::on_search_drawer_key_down));
        if let Some(fh) = focus {
            drawer = drawer.track_focus(&fh);
        }

        // Header bar
        let header = h_flex()
            .w_full()
            .h(px(32.0))
            .px_2p5()
            .items_center()
            .justify_between()
            .border_b_1()
            .border_color(theme.border)
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.foreground)
                            .child("Search in Files"),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(summary),
                    ),
            )
            .child(
                h_flex()
                    .gap_1()
                    .items_center()
                    .child(
                        Button::new("search-toggle-replace")
                            .ghost()
                            .xsmall()
                            .label(if self.search_state.replace_open {
                                "Hide Replace"
                            } else {
                                "Replace"
                            })
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.search_state.replace_open = !this.search_state.replace_open;
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("search-toggle-filters")
                            .ghost()
                            .xsmall()
                            .label("Filters")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.search_state.show_filters = !this.search_state.show_filters;
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("search-drawer-close")
                            .ghost()
                            .xsmall()
                            .icon(IconName::Close)
                            .tooltip("Close Search in Files")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.close_project_search(window, cx);
                            })),
                    ),
            );

        // Query + toggle buttons row
        let controls = if let Some(inputs) = &self.search_state.inputs {
            v_flex()
                .w_full()
                .px_2p5()
                .py_1p5()
                .gap_1p5()
                .border_b_1()
                .border_color(theme.border)
                .child(
                    h_flex()
                        .w_full()
                        .gap_1p5()
                        .items_center()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(Input::new(&inputs.query).xsmall()),
                        )
                        .child(
                            Button::new("search-case-toggle")
                                .ghost()
                                .xsmall()
                                .selected(self.search_state.case_sensitive)
                                .label("Aa")
                                .tooltip("Match Case")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.search_state.case_sensitive =
                                        !this.search_state.case_sensitive;
                                    this.trigger_project_search(window, cx);
                                })),
                        )
                        .child(
                            Button::new("search-word-toggle")
                                .ghost()
                                .xsmall()
                                .selected(self.search_state.whole_word)
                                .label("ab")
                                .tooltip("Match Whole Word")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.search_state.whole_word = !this.search_state.whole_word;
                                    this.trigger_project_search(window, cx);
                                })),
                        )
                        .child(
                            Button::new("search-regex-toggle")
                                .ghost()
                                .xsmall()
                                .selected(self.search_state.is_regex)
                                .label(".*")
                                .tooltip("Use Regular Expression")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.search_state.is_regex = !this.search_state.is_regex;
                                    this.trigger_project_search(window, cx);
                                })),
                        )
                        .child(
                            Button::new("search-ignored-toggle")
                                .ghost()
                                .xsmall()
                                .selected(self.search_state.include_ignored)
                                .label(".*ign")
                                .tooltip("Include Ignored & Hidden Files")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.search_state.include_ignored =
                                        !this.search_state.include_ignored;
                                    this.trigger_project_search(window, cx);
                                })),
                        ),
                )
                .when(self.search_state.replace_open, |el| {
                    el.child(
                        h_flex()
                            .w_full()
                            .gap_1p5()
                            .items_center()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .child(Input::new(&inputs.replace).xsmall()),
                            )
                            .child(
                                Button::new("search-replace-all-btn")
                                    .ghost()
                                    .xsmall()
                                    .label("Replace All")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.request_replace_all(window, cx);
                                    })),
                            ),
                    )
                })
                .when(self.search_state.show_filters, |el| {
                    el.child(
                        h_flex()
                            .w_full()
                            .gap_1p5()
                            .items_center()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .child(Input::new(&inputs.include).xsmall()),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .child(Input::new(&inputs.exclude).xsmall()),
                            ),
                    )
                })
                .into_any_element()
        } else {
            Empty.into_any_element()
        };

        let confirm_bar = self
            .search_state
            .confirm_replace_all
            .map(|(matches, files)| {
                h_flex()
                    .w_full()
                    .px_2p5()
                    .py_1()
                    .gap_2()
                    .items_center()
                    .justify_between()
                    .bg(palette.tint(theme.warning, 0.14))
                    .border_b_1()
                    .border_color(theme.border)
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.foreground)
                            .child(format!("Replace {matches} matches in {files} files?")),
                    )
                    .child(
                        h_flex()
                            .gap_1()
                            .child(
                                Button::new("search-confirm-replace-all")
                                    .primary()
                                    .xsmall()
                                    .label("Confirm Replace All")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.execute_replace_all(window, cx);
                                    })),
                            )
                            .child(
                                Button::new("search-cancel-replace-all")
                                    .ghost()
                                    .xsmall()
                                    .label("Cancel")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.search_state.confirm_replace_all = None;
                                        cx.notify();
                                    })),
                            ),
                    )
                    .into_any_element()
            });

        let error_bar = self.search_state.error.as_ref().map(|err| {
            div()
                .id("project-search-error")
                .test_support()
                .w_full()
                .px_2p5()
                .py_1()
                .text_xs()
                .text_color(theme.danger)
                .bg(palette.tint(theme.danger, 0.1))
                .border_b_1()
                .border_color(theme.border)
                .child(err.clone())
                .into_any_element()
        });

        let status_bar = self.search_state.status_message.as_ref().map(|msg| {
            div()
                .id("project-search-status")
                .test_support()
                .w_full()
                .px_2p5()
                .py_1()
                .text_xs()
                .text_color(theme.muted_foreground)
                .border_b_1()
                .border_color(theme.border)
                .child(msg.clone())
                .into_any_element()
        });

        let list = v_flex()
            .w_full()
            .flex_1()
            .min_h_0()
            .overflow_y_scrollbar()
            .children(rows.into_iter().enumerate().map(|(idx, row)| {
                let is_selected = idx == selected_idx;
                match row {
                    SearchRow::File {
                        path,
                        match_count,
                        collapsed,
                        truncated,
                    } => {
                        let path_click = path.clone();
                        let path_replace = path.clone();
                        h_flex()
                            .id(("search-file-row", idx))
                            .w_full()
                            .h(px(24.0))
                            .px_2p5()
                            .items_center()
                            .justify_between()
                            .cursor_pointer()
                            .when(is_selected, |el| el.bg(theme.list_active))
                            .hover(|el| el.bg(theme.list_hover))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.search_state.selected_index = idx;
                                this.search_state.toggle_file_collapsed(&path_click);
                                cx.notify();
                            }))
                            .child(
                                h_flex()
                                    .gap_1p5()
                                    .min_w_0()
                                    .items_center()
                                    .child(
                                        Icon::new(if collapsed {
                                            IconName::ChevronRight
                                        } else {
                                            IconName::ChevronDown
                                        })
                                        .size(px(12.0)),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(theme.foreground)
                                            .truncate()
                                            .child(path),
                                    )
                                    .child(
                                        div().text_xs().text_color(theme.muted_foreground).child(
                                            if truncated {
                                                format!("({match_count}+)")
                                            } else {
                                                format!("({match_count})")
                                            },
                                        ),
                                    ),
                            )
                            .when(self.search_state.replace_open, |el| {
                                el.child(
                                    Button::new(("search-replace-file", idx))
                                        .ghost()
                                        .xsmall()
                                        .label("Replace File")
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            cx.stop_propagation();
                                            this.replace_file_search_matches(
                                                path_replace.clone(),
                                                window,
                                                cx,
                                            );
                                        })),
                                )
                            })
                            .into_any_element()
                    }
                    SearchRow::Match { path, m } => {
                        let path_click = path.clone();
                        let m_click = m.clone();
                        let path_rep = path;
                        let m_rep = m.clone();
                        let (s, e) = m.snippet_match_range;
                        let s = s.min(m.line_text.len());
                        let e = e.min(m.line_text.len()).max(s);
                        let before = m.line_text[..s].to_string();
                        let hit = m.line_text[s..e].to_string();
                        let after = m.line_text[e..].to_string();

                        h_flex()
                            .id(("search-match-row", idx))
                            .w_full()
                            .h(px(22.0))
                            .pl_7()
                            .pr_2p5()
                            .items_center()
                            .justify_between()
                            .cursor_pointer()
                            .when(is_selected, |el| el.bg(theme.list_active))
                            .hover(|el| el.bg(theme.list_hover))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.search_state.selected_index = idx;
                                this.open_search_match(&path_click, &m_click, window, cx);
                            }))
                            .child(
                                h_flex()
                                    .gap_2()
                                    .min_w_0()
                                    .flex_1()
                                    .items_center()
                                    .child(
                                        div()
                                            .w(px(36.0))
                                            .flex_shrink_0()
                                            .text_xs()
                                            .text_color(theme.muted_foreground)
                                            .child(format!(":{}", m.line)),
                                    )
                                    .child(
                                        h_flex()
                                            .min_w_0()
                                            .flex_1()
                                            .text_xs()
                                            .font_family(theme.mono_font_family.clone())
                                            .overflow_hidden()
                                            .child(
                                                div()
                                                    .text_color(theme.muted_foreground)
                                                    .child(before),
                                            )
                                            .child(
                                                div()
                                                    .bg(palette.tint(palette.text_accent, 0.25))
                                                    .text_color(theme.foreground)
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .child(hit),
                                            )
                                            .child(
                                                div()
                                                    .text_color(theme.muted_foreground)
                                                    .truncate()
                                                    .child(after),
                                            ),
                                    ),
                            )
                            .when(self.search_state.replace_open, |el| {
                                el.child(
                                    Button::new(("search-replace-match", idx))
                                        .ghost()
                                        .xsmall()
                                        .label("Replace")
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            cx.stop_propagation();
                                            this.replace_single_search_match(
                                                path_rep.clone(),
                                                m_rep.clone(),
                                                window,
                                                cx,
                                            );
                                        })),
                                )
                            })
                            .into_any_element()
                    }
                }
            }));

        drawer
            .child(header)
            .child(controls)
            .when_some(confirm_bar, |el, bar| el.child(bar))
            .when_some(error_bar, |el, bar| el.child(bar))
            .when_some(status_bar, |el, bar| el.child(bar))
            .child(list)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn visible_rows_respect_collapse_and_keyboard_bounds() {
        let mut state = ProjectSearchState::default();
        state.results = Some(SearchResults {
            files: vec![oxide_core::FileSearchResults {
                path: "src/lib.rs".into(),
                matches: vec![
                    SearchMatch {
                        line: 1,
                        col: 0,
                        match_len: 3,
                        line_text: "foo bar".into(),
                        snippet_match_range: (0, 3),
                    },
                    SearchMatch {
                        line: 2,
                        col: 4,
                        match_len: 3,
                        line_text: "baz foo".into(),
                        snippet_match_range: (4, 7),
                    },
                ],
                truncated: false,
            }],
            total_matches: 2,
            searched_files: 1,
            skipped_binary: 0,
            skipped_large: 0,
            truncated: false,
            cancelled: false,
        });

        assert_eq!(state.visible_rows().len(), 3);
        state.move_selection(10);
        assert_eq!(state.selected_index, 2);

        state.toggle_file_collapsed("src/lib.rs");
        assert_eq!(state.visible_rows().len(), 1);
        assert_eq!(state.selected_index, 0);

        state.move_selection(-5);
        assert_eq!(state.selected_index, 0);
    }

    #[test]
    fn replace_all_confirmation_triggers_on_large_counts() {
        let mut state = ProjectSearchState::default();
        state.results = Some(SearchResults {
            files: vec![oxide_core::FileSearchResults {
                path: "a.rs".into(),
                matches: Vec::new(),
                truncated: false,
            }],
            total_matches: 3,
            ..SearchResults::default()
        });
        assert_eq!(state.needs_replace_all_confirm(), None);

        if let Some(res) = state.results.as_mut() {
            res.total_matches = REPLACE_ALL_CONFIRM_MATCHES;
        }
        assert_eq!(
            state.needs_replace_all_confirm(),
            Some((REPLACE_ALL_CONFIRM_MATCHES, 1))
        );
    }
}
