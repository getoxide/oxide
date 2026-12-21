//! Cross-file LSP navigation (Find All References, Go to Implementation, Go to Type Definition)
//! and the keyboard-navigable Locations drawer grouped by file.

use super::*;
use lsp_types::{LocationLink, Position as LspPosition};
use oxide_code::navigation::{
    LocationGroup, LocationItem, group_locations_by_file, line_text_preview, resolve_location_links,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum LocationsRequestKind {
    References,
    Implementation,
    TypeDefinition,
}

impl LocationsRequestKind {
    fn title(self) -> &'static str {
        match self {
            Self::References => "References",
            Self::Implementation => "Implementations",
            Self::TypeDefinition => "Type Definitions",
        }
    }

    fn empty_message(self) -> &'static str {
        match self {
            Self::References => "No references found.",
            Self::Implementation => "No implementations found.",
            Self::TypeDefinition => "No type definitions found.",
        }
    }
}

pub(super) struct LocationsDrawerState {
    pub(super) open: bool,
    pub(super) title: String,
    pub(super) groups: Vec<LocationGroup>,
    pub(super) selected: usize,
    pub(super) notice: Option<String>,
    pub(super) loading: bool,
    pub(super) generation: u64,
    pub(super) focus_handle: FocusHandle,
}

impl LocationsDrawerState {
    pub(super) fn new(cx: &mut App) -> Self {
        Self {
            open: false,
            title: "Locations".to_string(),
            groups: Vec::new(),
            selected: 0,
            notice: None,
            loading: false,
            generation: 0,
            focus_handle: cx.focus_handle(),
        }
    }

    pub(super) fn total_items(&self) -> usize {
        self.groups.iter().map(|g| g.items.len()).sum()
    }

    pub(super) fn selected_location(&self) -> Option<&LocationItem> {
        let mut remaining = self.selected;
        for group in &self.groups {
            if remaining < group.items.len() {
                return Some(&group.items[remaining]);
            }
            remaining -= group.items.len();
        }
        None
    }

    pub(super) fn select_next(&mut self) {
        let count = self.total_items();
        if count > 0 {
            self.selected = (self.selected + 1).min(count - 1);
        }
    }

    pub(super) fn select_previous(&mut self) {
        self.selected = self.selected.saturating_sub(1);
    }

    pub(super) fn show_results(
        &mut self,
        title: &str,
        items: Vec<LocationItem>,
        notice: Option<String>,
    ) {
        self.open = true;
        self.loading = false;
        self.title = title.to_string();
        self.groups = group_locations_by_file(&items);
        self.selected = 0;
        self.notice = notice;
    }

    pub(super) fn show_notice(&mut self, title: &str, message: String) {
        self.open = true;
        self.loading = false;
        self.title = title.to_string();
        self.groups.clear();
        self.selected = 0;
        self.notice = Some(message);
    }

    pub(super) fn close(&mut self) {
        self.open = false;
        self.loading = false;
    }
}

impl CodeWorkbenchView {
    pub(super) fn on_find_references_action(
        &mut self,
        _: &FindReferences,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.request_locations(LocationsRequestKind::References, window, cx);
    }

    pub(super) fn on_go_to_implementation_action(
        &mut self,
        _: &GoToImplementation,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.request_locations(LocationsRequestKind::Implementation, window, cx);
    }

    pub(super) fn on_go_to_type_definition_action(
        &mut self,
        _: &GoToTypeDefinition,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.request_locations(LocationsRequestKind::TypeDefinition, window, cx);
    }

    fn request_locations(
        &mut self,
        kind: LocationsRequestKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.reveal_active_editor(window, cx) {
            return;
        }
        let Some(tab) = self.active_tab() else {
            return;
        };
        if !tab.has_text_buffer() {
            return;
        }
        if self.trust_state != ProjectTrustState::Trusted {
            self.locations_state.show_notice(
                kind.title(),
                "Trust this Project to use language server navigation.".to_string(),
            );
            cx.notify();
            return;
        }
        let rel_path = tab.path.clone();
        let lang = tab.effective_language();
        let Some(server_lang) = self.server_language_for(&lang) else {
            self.locations_state.show_notice(
                kind.title(),
                format!("No language server is configured for {lang} files."),
            );
            cx.notify();
            return;
        };
        let editor_state = tab.buffer.editor_state.read(cx);
        let text = editor_state.value().to_string();
        let pos = editor_state.cursor_position();
        let lsp_pos = LspPosition::new(pos.line, pos.character);

        let generation = self.locations_state.generation.wrapping_add(1);
        self.locations_state.generation = generation;

        let task: Task<Result<Vec<LocationLink>, String>> = match kind {
            LocationsRequestKind::References => {
                self.lsp
                    .request_references(&server_lang, &rel_path, &text, lsp_pos, true, cx)
            }
            LocationsRequestKind::Implementation => {
                self.lsp
                    .request_implementation(&server_lang, &rel_path, &text, lsp_pos, cx)
            }
            LocationsRequestKind::TypeDefinition => {
                self.lsp
                    .request_type_definition(&server_lang, &rel_path, &text, lsp_pos, cx)
            }
        };

        let root_path = self.root_path.clone();
        let project_id = self.project_id;
        let open_texts: HashMap<String, String> = self
            .model
            .tabs()
            .iter()
            .filter(|t| t.has_text_buffer())
            .map(|t| (t.path.clone(), t.editor_text(cx)))
            .collect();

        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let resolved = match result {
                Ok(links) => {
                    let (mut items, rejected) = resolve_location_links(&root_path, links);
                    // Fill previews from open buffers first, then bounded disk reads.
                    let mut file_cache = open_texts;
                    if let Some(pid) = project_id
                        && items.len() > 1
                    {
                        let missing: BTreeSet<String> = items
                            .iter()
                            .filter(|it| !file_cache.contains_key(&it.path))
                            .map(|it| it.path.clone())
                            .collect();
                        if !missing.is_empty() {
                            let core_opt = cx
                                .update(|_, cx| std::sync::Arc::clone(&CoreGlobal::read(cx).core))
                                .ok();
                            if let Some(core) = core_opt {
                                let fetched = cx
                                    .background_executor()
                                    .spawn(async move {
                                        let mut loaded = Vec::new();
                                        for path in missing {
                                            if let Ok(fc) = core.read_file(pid, &path)
                                                && !fc.binary
                                            {
                                                loaded.push((path, fc.content));
                                            }
                                        }
                                        loaded
                                    })
                                    .await;
                                for (path, content) in fetched {
                                    file_cache.insert(path, content);
                                }
                            }
                        }
                    }
                    for item in &mut items {
                        if let Some(content) = file_cache.get(&item.path) {
                            item.preview = line_text_preview(content, item.line);
                        }
                    }
                    Ok((items, rejected))
                }
                Err(err) => Err(err),
            };

            let _updated = this.update_in(cx, |this, window, cx| {
                if this.locations_state.generation != generation {
                    return;
                }
                match resolved {
                    Ok((items, rejected)) => {
                        if items.is_empty() {
                            let msg = if rejected > 0 {
                                format!(
                                    "{} ({rejected} outside Project root ignored.)",
                                    kind.empty_message()
                                )
                            } else {
                                kind.empty_message().to_string()
                            };
                            this.locations_state.show_notice(kind.title(), msg);
                        } else if items.len() == 1 {
                            let only = &items[0];
                            this.locations_state.close();
                            this.jump_to(&only.path, only.line, only.col, window, cx);
                        } else {
                            let notice = (rejected > 0).then(|| {
                                format!("{rejected} location(s) outside Project root ignored.")
                            });
                            this.locations_state
                                .show_results(kind.title(), items, notice);
                            this.locations_state.focus_handle.focus(window, cx);
                        }
                    }
                    Err(err) => {
                        this.locations_state.show_notice(kind.title(), err);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn render_locations_drawer(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let palette = OxideTheme::read(cx).palette;
        let total = self.locations_state.total_items();
        let selected = self.locations_state.selected;
        let title = if total > 0 {
            format!("{} ({total})", self.locations_state.title)
        } else {
            self.locations_state.title.clone()
        };
        let notice = self.locations_state.notice.clone();
        let loading = self.locations_state.loading;
        let groups = self.locations_state.groups.clone();

        let mut flat_idx = 0usize;
        let mut group_elements: Vec<AnyElement> = Vec::new();
        for (group_idx, group) in groups.into_iter().enumerate() {
            let file_path = group.path.clone();
            let count = group.items.len();
            let mut rows = Vec::new();
            for item in group.items {
                let row_idx = flat_idx;
                flat_idx += 1;
                let is_selected = row_idx == selected;
                let jump_path = item.path.clone();
                let jump_line = item.line;
                let jump_col = item.col;
                let loc_label = format!(":{}:{}", item.line + 1, item.col + 1);
                let preview = if item.preview.is_empty() {
                    item.path.clone()
                } else {
                    item.preview.clone()
                };
                rows.push(
                    h_flex()
                        .id(("loc-item", row_idx))
                        .test_support()
                        .w_full()
                        .pl_6()
                        .pr_3()
                        .py_1()
                        .gap_2()
                        .items_center()
                        .cursor_pointer()
                        .when(is_selected, |el| el.bg(theme.list_active))
                        .hover(|el| el.bg(theme.list_hover))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.locations_state.selected = row_idx;
                            this.jump_to(&jump_path, jump_line, jump_col, window, cx);
                            cx.notify();
                        }))
                        .child(
                            div()
                                .flex_none()
                                .text_xs()
                                .text_color(palette.text_accent)
                                .child(loc_label),
                        )
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_xs()
                                .text_color(theme.foreground)
                                .child(preview),
                        )
                        .into_any_element(),
                );
            }
            group_elements.push(
                v_flex()
                    .id(("loc-group", group_idx))
                    .w_full()
                    .child(
                        h_flex()
                            .px_3()
                            .py_1()
                            .gap_2()
                            .items_center()
                            .child(
                                div()
                                    .text_xs()
                                    .font_semibold()
                                    .text_color(theme.foreground)
                                    .truncate()
                                    .child(file_path),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(format!("{count}")),
                            ),
                    )
                    .children(rows)
                    .into_any_element(),
            );
        }

        v_flex()
            .id("locations-drawer")
            .test_support()
            .track_focus(&self.locations_state.focus_handle)
            .w_full()
            .h(px(200.0))
            .border_t_1()
            .border_color(theme.border)
            .bg(theme.background)
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                match ev.keystroke.key.as_str() {
                    "down" => {
                        this.locations_state.select_next();
                        cx.notify();
                        cx.stop_propagation();
                    }
                    "up" => {
                        this.locations_state.select_previous();
                        cx.notify();
                        cx.stop_propagation();
                    }
                    "enter" => {
                        if let Some(loc) = this.locations_state.selected_location().cloned() {
                            this.jump_to(&loc.path, loc.line, loc.col, window, cx);
                            cx.notify();
                        }
                        cx.stop_propagation();
                    }
                    "escape" => {
                        this.locations_state.close();
                        this.focus(window, cx);
                        cx.notify();
                        cx.stop_propagation();
                    }
                    _ => {}
                }
            }))
            .child(
                h_flex()
                    .px_3()
                    .py_1()
                    .justify_between()
                    .items_center()
                    .border_b_1()
                    .border_color(theme.border)
                    .child(
                        h_flex()
                            .gap_2()
                            .items_center()
                            .min_w_0()
                            .child(
                                div()
                                    .text_xs()
                                    .font_semibold()
                                    .text_color(theme.foreground)
                                    .child(title),
                            )
                            .when_some(notice.clone().filter(|_| total > 0), |el, msg| {
                                el.child(
                                    div()
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .truncate()
                                        .child(msg),
                                )
                            }),
                    )
                    .child(
                        Button::new("locations-drawer-close")
                            .ghost()
                            .xsmall()
                            .icon(Icon::new(LucideIcon::X))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.locations_state.close();
                                this.focus(window, cx);
                                cx.notify();
                            })),
                    ),
            )
            .child(if loading {
                div()
                    .px_3()
                    .py_2()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child("Searching…")
                    .into_any_element()
            } else if total == 0 {
                div()
                    .id("locations-drawer-notice")
                    .test_support()
                    .px_3()
                    .py_2()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(notice.unwrap_or_else(|| "No locations found.".to_string()))
                    .into_any_element()
            } else {
                v_flex()
                    .id("locations-drawer-list")
                    .test_support()
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scrollbar()
                    .children(group_elements)
                    .into_any_element()
            })
            .into_any_element()
    }
}
