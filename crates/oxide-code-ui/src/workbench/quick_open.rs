//! Quick open: the file picker modal over the folder index.

use super::*;

type QuickOpenPickCallback = Rc<dyn Fn(String, &mut Window, &mut App)>;

const QUICK_OPEN_INDEX_LIMIT: usize = 50_000;

const QUICK_OPEN_MAX_RESULTS: usize = 40;

const QUICK_OPEN_DEBOUNCE_MS: u64 = 50;

fn filter_cached_files(files: &[(String, String)], query: &str, limit: usize) -> Vec<String> {
    let needle = query.to_lowercase();
    if needle.is_empty() {
        return files
            .iter()
            .take(limit)
            .map(|(path, _)| path.clone())
            .collect();
    }
    files
        .iter()
        .filter(|(_, lower)| lower.contains(&needle))
        .take(limit)
        .map(|(path, _)| path.clone())
        .collect()
}

struct QuickOpenModal {
    project_id: Option<u32>,
    root_path: String,
    active_path: Option<String>,
    input: Entity<InputState>,
    results: Vec<String>,
    selected: usize,
    search_generation: u64,
    cached_files: Option<Vec<(String, String)>>,
    on_pick: QuickOpenPickCallback,
    on_goto_line: Option<GoToLineCallback>,
    dialog_id: Rc<Cell<Option<DialogId>>>,
    _index_task: Option<Task<()>>,
    _search_task: Option<Task<()>>,
    _sub: Subscription,
}

impl QuickOpenModal {
    fn new(
        project_id: Option<u32>,
        root_path: String,
        active_path: Option<String>,
        on_pick: QuickOpenPickCallback,
        on_goto_line: Option<GoToLineCallback>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("Find file by name, or :line[:col]…")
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
                    if query.trim().starts_with(':') {
                        if let Some((line, col)) = parse_line_col_input(&query)
                            && this.active_path.is_some()
                            && let Some(cb) = &this.on_goto_line
                        {
                            let cb = Rc::clone(cb);
                            close_dialog_slot(&this.dialog_id, window, cx);
                            cb(line, col, window, cx);
                        }
                    } else if let Some(path) = this.results.get(this.selected).cloned() {
                        let on_pick = Rc::clone(&this.on_pick);
                        close_dialog_slot(&this.dialog_id, window, cx);
                        on_pick(path, window, cx);
                    }
                }
                _ => {}
            },
        );
        let mut modal = Self {
            project_id,
            root_path,
            active_path,
            input,
            results: Vec::new(),
            selected: 0,
            search_generation: 0,
            cached_files: None,
            on_pick,
            on_goto_line,
            dialog_id: Rc::new(Cell::new(None)),
            _index_task: None,
            _search_task: None,
            _sub: sub,
        };
        modal.start_initial_index(cx);
        modal
    }

    fn start_initial_index(&mut self, cx: &mut Context<Self>) {
        let project_id = self.project_id;
        let root_path = self.root_path.clone();
        let core = std::sync::Arc::clone(&CoreGlobal::read(cx).core);
        self._index_task = Some(cx.spawn(async move |this, cx| {
            let indexed = cx
                .background_executor()
                .spawn(async move {
                    let (paths, complete) = match project_id {
                        Some(pid) => core.list_project_files(pid, QUICK_OPEN_INDEX_LIMIT),
                        None => core.list_folder_files(&root_path, QUICK_OPEN_INDEX_LIMIT),
                    }
                    .ok()?;
                    if complete {
                        let pairs: Vec<(String, String)> = paths
                            .into_iter()
                            .map(|path| {
                                let lower = path.to_lowercase();
                                (path, lower)
                            })
                            .collect();
                        Some((pairs, Vec::new(), true))
                    } else {
                        Some((Vec::new(), paths, false))
                    }
                })
                .await;
            let _updated = this.update(cx, |this, cx| {
                let Some((pairs, partial, complete)) = indexed else {
                    return;
                };
                if complete {
                    this.cached_files = Some(pairs);
                    this.search_generation = this.search_generation.wrapping_add(1);
                    this._search_task = None;
                    let query = this.input.read(cx).value().to_string();
                    if let Some(files) = &this.cached_files {
                        this.results = filter_cached_files(files, &query, QUICK_OPEN_MAX_RESULTS);
                        this.selected = 0;
                    }
                    cx.notify();
                } else if this.search_generation == 0 {
                    this.results = partial.into_iter().take(QUICK_OPEN_MAX_RESULTS).collect();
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
        self.results = results.into_iter().take(QUICK_OPEN_MAX_RESULTS).collect();
        self.selected = 0;
        true
    }

    fn refresh(&mut self, query: String, cx: &mut Context<Self>) {
        self.search_generation = self.search_generation.wrapping_add(1);
        let generation = self.search_generation;
        self._search_task = None;

        if query.trim().starts_with(':') {
            cx.notify();
            return;
        }

        if let Some(files) = &self.cached_files {
            self.results = filter_cached_files(files, &query, QUICK_OPEN_MAX_RESULTS);
            self.selected = 0;
            cx.notify();
            return;
        }

        let project_id = self.project_id;
        let root_path = self.root_path.clone();
        let core = std::sync::Arc::clone(&CoreGlobal::read(cx).core);
        self._search_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(QUICK_OPEN_DEBOUNCE_MS))
                .await;
            let found = cx
                .background_executor()
                .spawn(async move {
                    match project_id {
                        Some(pid) => core.find_files(pid, &query),
                        None => core.find_folder_files(&root_path, &query),
                    }
                    .unwrap_or_default()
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

impl Render for QuickOpenModal {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let query = self.input.read(cx).value().to_string();
        let is_goto_line = query.trim().starts_with(':');
        let parsed_line_col = if is_goto_line {
            parse_line_col_input(&query)
        } else {
            None
        };
        let active_path = self.active_path.clone();
        let results = self.results.clone();
        let selected = self.selected;
        let dialog_id = Rc::clone(&self.dialog_id);
        v_flex()
            .w_full()
            .gap_2()
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                let query = this.input.read(cx).value().to_string();
                let is_goto_line = query.trim().starts_with(':');
                match ev.keystroke.key.as_str() {
                    "down" if !is_goto_line => {
                        if !this.results.is_empty() {
                            this.selected = (this.selected + 1).min(this.results.len() - 1);
                            cx.notify();
                        }
                        cx.stop_propagation();
                    }
                    "up" if !is_goto_line => {
                        this.selected = this.selected.saturating_sub(1);
                        cx.notify();
                        cx.stop_propagation();
                    }
                    "enter" => {
                        if is_goto_line {
                            if let Some((line, col)) = parse_line_col_input(&query)
                                && this.active_path.is_some()
                                && let Some(cb) = &this.on_goto_line
                            {
                                let cb = Rc::clone(cb);
                                close_dialog_slot(&this.dialog_id, window, cx);
                                cb(line, col, window, cx);
                            }
                            cx.stop_propagation();
                            return;
                        }
                        if let Some(path) = this.results.get(this.selected).cloned() {
                            let on_pick = Rc::clone(&this.on_pick);
                            close_dialog_slot(&this.dialog_id, window, cx);
                            on_pick(path, window, cx);
                        }
                        cx.stop_propagation();
                    }
                    _ => {}
                }
            }))
            .child(Input::new(&self.input).small())
            .child(if is_goto_line {
                let palette = OxideTheme::read(cx).palette;
                let (label, clickable) = match (&active_path, parsed_line_col) {
                    (Some(p), Some((line, Some(col)))) => {
                        (format!("Go to line {line}, column {col} in {p}"), true)
                    }
                    (Some(p), Some((line, None))) => (format!("Go to line {line} in {p}"), true),
                    (None, _) => ("Open a file first to jump to a line".to_string(), false),
                    (Some(_), None) => (
                        "Type :line or :line:col (e.g. :42 or :42:10)".to_string(),
                        false,
                    ),
                };
                let on_goto_line = self.on_goto_line_cb();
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
            } else {
                v_flex()
                    .id("symbol-list")
                    .test_support()
                    .max_h(px(320.))
                    .overflow_y_scrollbar()
                    .gap_0p5()
                    .children(results.into_iter().enumerate().map(|(idx, path)| {
                        let p_click = path.clone();
                        let on_pick = Rc::clone(&self.on_pick);
                        let palette = OxideTheme::read(cx).palette;
                        let dialog_id_row = Rc::clone(&dialog_id);
                        h_flex()
                            .id(("qo-row", idx))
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
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.foreground)
                                    .truncate()
                                    .child(path),
                            )
                    }))
                    .into_any_element()
            })
    }
}

impl QuickOpenModal {
    fn on_goto_line_cb(&self) -> Option<GoToLineCallback> {
        self.on_goto_line.clone()
    }
}

impl CodeWorkbenchView {
    pub fn toggle_quick_open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.take_or_toggle_modal(EditorModalKind::QuickOpen, window, cx) {
            return;
        }
        let weak_pick = cx.entity().downgrade();
        let weak_goto = cx.entity().downgrade();
        let weak_close = cx.entity().downgrade();
        let active_path = self.model.active_path().map(str::to_string);
        let modal = cx.new(|cx| {
            QuickOpenModal::new(
                self.project_id,
                self.root_path.clone(),
                active_path,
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
        modal.update(cx, |m, cx| m.input.update(cx, |s, cx| s.focus(window, cx)));
        self.active_modal_dialog = Some((EditorModalKind::QuickOpen, dialog_id));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn quick_open_in_memory_filter_scales_sub_millisecond_on_8000_paths() {
        let pairs: Vec<(String, String)> = (0..8000)
            .map(|i| {
                let p = format!("crates/pkg_{:03}/src/module_{:02}.rs", i / 10, i % 10);
                let l = p.to_lowercase();
                (p, l)
            })
            .collect();

        let start = std::time::Instant::now();
        let hits = filter_cached_files(&pairs, "pkg_079", QUICK_OPEN_MAX_RESULTS);
        let misses = filter_cached_files(&pairs, "zzz_no_match_anywhere", QUICK_OPEN_MAX_RESULTS);
        let elapsed = start.elapsed();
        eprintln!(
            "PERF-07 filter_cached_files (2 queries over 8000 paths): {:.3} ms",
            elapsed.as_secs_f64() * 1000.0
        );
        assert_eq!(hits.len(), 10);
        assert!(misses.is_empty());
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

        let (modal, window) = cx.add_window_view(|window, cx| {
            QuickOpenModal::new(
                Some(project.id),
                project.path.clone(),
                None,
                Rc::new(|_, _, _| {}),
                None,
                window,
                cx,
            )
        });
        window.run_until_parked();

        // Initial background index should have populated cached_files and all 3 results.
        modal.read_with(window, |m, _| {
            assert_eq!(m.cached_files.as_ref().map(Vec::len), Some(3));
            assert_eq!(m.results.len(), 3);
        });

        // Rapid sequential typing filters synchronously from cached_files with no extra scans.
        modal.update(window, |m, cx| {
            m.refresh("a".to_string(), cx);
            m.refresh("be".to_string(), cx);
            m.refresh("bet".to_string(), cx);
            m.refresh("beta".to_string(), cx);
            assert_eq!(m.results, vec!["src/beta.rs".to_string()]);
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
            assert_eq!(m.results, vec!["src/gamma.rs".to_string()]);
        });
    }
}
