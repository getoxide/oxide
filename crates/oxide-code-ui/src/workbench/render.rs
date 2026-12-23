//! Drawing the Code workspace.

use super::*;

/// The space under the status bar's content: the component's own, plus the line macOS draws
/// inside a window along its edge, over the bottom of the bar. A full-screen window has no edge.
fn status_bar_bottom_padding(rem_size: Pixels, macos: bool, fullscreen: bool) -> Pixels {
    let window_edge = if macos && !fullscreen {
        px(1.0)
    } else {
        px(0.0)
    };
    rem_size * 0.25 + window_edge
}

fn documentation_text(doc: &Documentation) -> &str {
    match doc {
        Documentation::String(s) => s.as_str(),
        Documentation::MarkupContent(m) => m.value.as_str(),
    }
}

fn image_preview_status(tab: &EditorTab, cx: &App) -> Option<(&'static str, String)> {
    let (status_id, label, byte_size) = match tab.preview_capability {
        PreviewCapability::PreviewOnly(format) => (
            "raster-image-status",
            PreviewState::image_format_label(format),
            tab.size,
        ),
        PreviewCapability::DualMode(crate::preview::PreviewKind::Svg)
            if tab.view_mode != FileViewMode::Code =>
        {
            (
                "svg-image-status",
                "SVG",
                tab.preview_state.content.len() as u64,
            )
        }
        PreviewCapability::DualMode(crate::preview::PreviewKind::Mermaid)
            if tab.view_mode != FileViewMode::Code =>
        {
            (
                "mermaid-image-status",
                "Mermaid",
                tab.preview_state.content.len() as u64,
            )
        }
        _ => return None,
    };
    let mut status = format!("{label} · ");
    if let Some((width, height)) = tab
        .preview_state
        .image_inspection
        .as_ref()
        .and_then(|inspection| inspection.read(cx).natural_size())
    {
        status.push_str(&format!("{width} × {height} px · "));
    }
    status.push_str(&human_readable_size(byte_size));
    if let Some(inspection) = &tab.preview_state.image_inspection {
        status.push_str(&format!(" · {}%", inspection.read(cx).zoom_percentage()));
    }
    Some((status_id, status))
}

fn build_tab_context_menu(
    menu: gpui_kit::component::menu::PopupMenu,
    group_idx: usize,
    id_offset: usize,
    rel_path: String,
    full_path: String,
    can_move_other: bool,
    entity: Entity<CodeWorkbenchView>,
) -> gpui_kit::component::menu::PopupMenu {
    let other_group = 1 - group_idx;
    let pc_split = rel_path.clone();
    let pc_move = rel_path.clone();
    let pc_close = rel_path.clone();
    let pc_others = rel_path.clone();
    let pc_right = rel_path.clone();
    let pc_reveal = rel_path.clone();
    let e_split = entity.clone();
    let e_move = entity.clone();
    let e_close = entity.clone();
    let e_others = entity.clone();
    let e_right = entity.clone();
    let e_saved = entity.clone();
    let e_all = entity.clone();
    let e_reveal = entity;
    menu.item(context_menu_item(
        ("ctx-tab-close", id_offset),
        "Close",
        None,
        true,
        move |_, window, cx| {
            e_close.update(cx, |this, cx| {
                this.request_close_tab_in_group(group_idx, &pc_close, window, cx);
            });
        },
    ))
    .item(context_menu_item(
        ("ctx-tab-close-others", id_offset),
        "Close Others",
        None,
        true,
        move |_, window, cx| {
            e_others.update(cx, |this, cx| {
                this.request_close_other_tabs(group_idx, &pc_others, window, cx);
            });
        },
    ))
    .item(context_menu_item(
        ("ctx-tab-close-right", id_offset),
        "Close to the Right",
        None,
        true,
        move |_, window, cx| {
            e_right.update(cx, |this, cx| {
                this.request_close_tabs_to_right(group_idx, &pc_right, window, cx);
            });
        },
    ))
    .item(context_menu_item(
        ("ctx-tab-close-saved", id_offset),
        "Close Saved",
        None,
        true,
        move |_, _, cx| {
            e_saved.update(cx, |this, cx| {
                this.close_saved_tabs(group_idx, cx);
            });
        },
    ))
    .item(context_menu_item(
        ("ctx-tab-close-all", id_offset),
        "Close All",
        None,
        true,
        move |_, window, cx| {
            e_all.update(cx, |this, cx| {
                this.request_close_all_tabs(group_idx, window, cx);
            });
        },
    ))
    .separator()
    .item(context_menu_item(
        ("ctx-tab-split-right", id_offset),
        "Split Right",
        None,
        true,
        move |_, window, cx| {
            e_split.update(cx, |this, cx| {
                this.split_tab_to_side(&pc_split, true, window, cx);
            });
        },
    ))
    .item(context_menu_item(
        ("ctx-tab-move-other-group", id_offset),
        "Move to Other Group",
        None,
        can_move_other,
        move |_, window, cx| {
            e_move.update(cx, |this, cx| {
                this.move_tab_to_group(group_idx, &pc_move, other_group, window, cx);
            });
        },
    ))
    .separator()
    .item(context_menu_item(
        ("ctx-tab-copy", id_offset),
        "Copy Path",
        Some(IconName::Copy),
        true,
        move |_, _, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string(full_path.clone()));
        },
    ))
    .item(context_menu_item(
        ("ctx-tab-copy-relative", id_offset),
        "Copy Relative Path",
        None,
        true,
        move |_, _, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string(rel_path.clone()));
        },
    ))
    .item(context_menu_item(
        ("ctx-tab-reveal", id_offset),
        "Reveal in Files view",
        None,
        true,
        move |_, window, cx| {
            e_reveal.update(cx, |this, cx| {
                this.reveal_file_in_files(&pc_reveal, window, cx);
            });
        },
    ))
}

impl CodeWorkbenchView {
    fn render_edge_drop_zones(&self, view: &WeakEntity<Self>, cx: &App) -> [AnyElement; 2] {
        let palette = OxideTheme::read(cx).palette;
        let left_view = view.clone();
        let right_view = view.clone();
        let left = div()
            .id("code-drop-zone-left")
            .test_support()
            .absolute()
            .top_0()
            .bottom_0()
            .left_0()
            .w(px(32.0))
            .drag_over::<DragEditorTab>(move |el, _, _, _| {
                el.bg(palette.tint(palette.text_accent, 0.18))
                    .border_r_2()
                    .border_color(palette.text_accent)
            })
            .on_drop::<DragEditorTab>(move |drag, window, cx| {
                let _updated = left_view.update(cx, |this, cx| {
                    this.move_tab_to_group(drag.from_group, &drag.path, 0, window, cx);
                });
            })
            .into_any_element();
        let right = div()
            .id("code-drop-zone-right")
            .test_support()
            .absolute()
            .top_0()
            .bottom_0()
            .right_0()
            .w(px(32.0))
            .drag_over::<DragEditorTab>(move |el, _, _, _| {
                el.bg(palette.tint(palette.text_accent, 0.18))
                    .border_l_2()
                    .border_color(palette.text_accent)
            })
            .on_drop::<DragEditorTab>(move |drag, window, cx| {
                let _updated = right_view.update(cx, |this, cx| {
                    this.move_tab_to_group(drag.from_group, &drag.path, 1, window, cx);
                });
            })
            .into_any_element();
        [left, right]
    }

    fn render_secondary_tab_bar(
        &self,
        group_idx: usize,
        is_group_focused: bool,
        entity: &Entity<Self>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme().clone();
        let palette = OxideTheme::read(cx).palette;
        let group_tabs = self.model.group_tabs(group_idx).to_vec();
        let group_tab_count = group_tabs.len();
        let all_open_paths: Vec<String> =
            self.model.tabs().iter().map(|t| t.path.clone()).collect();
        let disambiguated = model::disambiguate_tab_parents(&all_open_paths);
        let group_active = self.model.group_active_path(group_idx).map(str::to_string);
        let active_for_split = group_active.clone();
        let strip_drop_view = entity.downgrade();

        h_flex()
            .id(("code-group-tab-bar", group_idx))
            .test_support()
            .w_full()
            .h(px(36.0))
            .items_stretch()
            .justify_between()
            .border_b_1()
            .border_color(theme.border)
            .when(is_group_focused, |el| {
                el.border_t_2().border_color(palette.text_accent)
            })
            .when(!is_group_focused, |el| {
                el.border_t_2().border_color(gpui_kit::transparent_black())
            })
            .bg(theme.tab_bar)
            .child(
                h_flex()
                    .id(("code-tab-strip", group_idx))
                    .flex_1()
                    .min_w_0()
                    .items_stretch()
                    .overflow_x_scrollbar()
                    .children(
                        group_tabs
                            .into_iter()
                            .enumerate()
                            .filter_map(|(idx, path)| {
                                let tab = self.model.tab(&path)?;
                                let name =
                                    path.rsplit(['/', '\\']).next().unwrap_or(&path).to_string();
                                let parent_hint = disambiguated.get(&path).cloned();
                                let full_path = self.full_path_for(&path);
                                let is_active = group_active.as_deref() == Some(path.as_str());
                                let is_dirty = tab.dirty;
                                let is_unpinned = tab.unpinned;
                                let git_status = tab.git_status;
                                let p_select = path.clone();
                                let p_middle_close = path.clone();
                                let p_close = path.clone();
                                let is_menu_tab =
                                    self.menu_tab.is_open_for(&(group_idx, path.clone()));
                                let p_ctx = path.clone();
                                let p_drag = path;
                                let id_offset = group_idx * 1000 + idx;
                                let tab_group: SharedString =
                                    format!("code-tab-grp-{group_idx}-{idx}").into();
                                let ent_ctx = entity.clone();
                                let ent_drop = entity.downgrade();
                                let can_move_other =
                                    self.model.has_split_groups() || group_tab_count >= 2;

                                Some(
                                    h_flex()
                                        .id(("code-tab", id_offset))
                                        .test_support()
                                        .group(tab_group.clone())
                                        .relative()
                                        .px_3()
                                        .gap_2()
                                        .items_center()
                                        .border_r_1()
                                        .border_color(theme.border)
                                        .cursor_pointer()
                                        .when(is_active, |el| el.bg(theme.tab_active))
                                        .when(!is_active, |el| {
                                            el.when(is_menu_tab, |el| el.bg(theme.list_hover))
                                                .hover(|h| h.bg(theme.list_hover))
                                        })
                                        .active(|h| h.bg(palette.element_active))
                                        .on_drag(
                                            DragEditorTab {
                                                from_group: group_idx,
                                                path: p_drag,
                                            },
                                            |drag, _, _, cx| cx.new(|_| drag.clone()),
                                        )
                                        .drag_over::<DragEditorTab>(move |el, _, _, _| {
                                            el.border_l_2()
                                                .border_color(palette.text_accent)
                                                .bg(palette.tint(palette.text_accent, 0.12))
                                        })
                                        .on_drop::<DragEditorTab>(move |drag, window, cx| {
                                            let _updated = ent_drop.update(cx, |this, cx| {
                                                this.move_tab_to_index(
                                                    drag.from_group,
                                                    &drag.path,
                                                    group_idx,
                                                    idx,
                                                    window,
                                                    cx,
                                                );
                                            });
                                        })
                                        .on_click(cx.listener(
                                            move |this, ev: &gpui_kit::ClickEvent, window, cx| {
                                                this.model.activate_in_group(group_idx, &p_select);
                                                if ev.click_count() >= 2
                                                    && let Some(t) = this.model.tab_mut(&p_select)
                                                {
                                                    t.unpinned = false;
                                                }
                                                this.persist_open_tabs(cx);
                                                this.focus(window, cx);
                                                cx.notify();
                                            },
                                        ))
                                        .on_mouse_down(MouseButton::Middle, |_, _, cx| {
                                            cx.stop_propagation();
                                        })
                                        .on_mouse_up(
                                            MouseButton::Middle,
                                            cx.listener(move |this, _, window, cx| {
                                                cx.stop_propagation();
                                                this.request_close_tab_in_group(
                                                    group_idx,
                                                    &p_middle_close,
                                                    window,
                                                    cx,
                                                );
                                            }),
                                        )
                                        .context_menu(move |menu, window, cx| {
                                            OpenMenuRow::mark(
                                                &ent_ctx.downgrade(),
                                                (group_idx, p_ctx.clone()),
                                                |view| &mut view.menu_tab,
                                                &menu,
                                                window,
                                                cx,
                                            );
                                            build_tab_context_menu(
                                                menu,
                                                group_idx,
                                                id_offset,
                                                p_ctx.clone(),
                                                full_path.clone(),
                                                can_move_other,
                                                ent_ctx.clone(),
                                            )
                                        })
                                        .occlude(true)
                                        .when(is_dirty, |row| {
                                            row.child(
                                                div()
                                                    .w_1p5()
                                                    .h_1p5()
                                                    .rounded_full()
                                                    .bg(palette.text_accent),
                                            )
                                        })
                                        .child(
                                            div()
                                                .text_xs()
                                                .max_w(px(180.))
                                                .truncate()
                                                .when(is_unpinned, |el| el.italic())
                                                .text_color(
                                                    if let Some(status) = git_status.filter(|s| {
                                                        *s != oxide_core::GitFileStatus::Ignored
                                                    }) {
                                                        git::git_status_color(status, palette)
                                                    } else if is_active {
                                                        theme.tab_active_foreground
                                                    } else {
                                                        theme.tab_foreground
                                                    },
                                                )
                                                .child(name),
                                        )
                                        .when_some(parent_hint, |row, hint| {
                                            row.child(
                                                div()
                                                    .id(("code-tab-parent-hint", id_offset))
                                                    .test_support()
                                                    .text_xs()
                                                    .text_color(theme.muted_foreground)
                                                    .max_w(px(120.))
                                                    .truncate()
                                                    .child(hint),
                                            )
                                        })
                                        .when_some(
                                            git_status.filter(|s| !s.short_label().is_empty()),
                                            |row, status| {
                                                row.child(
                                                    div()
                                                        .text_xs()
                                                        .text_color(git::git_status_color(
                                                            status, palette,
                                                        ))
                                                        .child(status.short_label()),
                                                )
                                            },
                                        )
                                        .child(
                                            div()
                                                .when(!is_active, |d| {
                                                    d.opacity(0.0)
                                                        .group_hover(tab_group, |s| s.opacity(1.0))
                                                })
                                                .child(
                                                    Button::new(("code-tab-close", id_offset))
                                                        .ghost()
                                                        .xsmall()
                                                        .icon(IconName::Close)
                                                        .on_click(cx.listener(
                                                            move |this, _, window, cx| {
                                                                cx.stop_propagation();
                                                                this.request_close_tab_in_group(
                                                                    group_idx, &p_close, window, cx,
                                                                );
                                                            },
                                                        )),
                                                ),
                                        ),
                                )
                            }),
                    )
                    .child(
                        div()
                            .id(("code-tab-strip-end-drop", group_idx))
                            .test_support()
                            .flex_1()
                            .min_w(px(16.0))
                            .h_full()
                            .drag_over::<DragEditorTab>(move |el, _, _, _| {
                                el.border_l_2()
                                    .border_color(palette.text_accent)
                                    .bg(palette.tint(palette.text_accent, 0.10))
                            })
                            .on_drop::<DragEditorTab>(move |drag, window, cx| {
                                let _updated = strip_drop_view.update(cx, |this, cx| {
                                    this.move_tab_to_index(
                                        drag.from_group,
                                        &drag.path,
                                        group_idx,
                                        group_tab_count,
                                        window,
                                        cx,
                                    );
                                });
                            }),
                    ),
            )
            .child(h_flex().px_1p5().gap_1().items_center().when_some(
                active_for_split,
                |el, split_path| {
                    el.child(
                        Button::new(("code-split-right-btn", group_idx))
                            .ghost()
                            .xsmall()
                            .icon(LucideIcon::Columns2)
                            .tooltip("Split editor right")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.split_tab_to_side(&split_path, true, window, cx);
                            })),
                    )
                },
            ))
            .into_any_element()
    }

    fn render_group_pane_body(
        &self,
        group_idx: usize,
        tab: Option<&EditorTab>,
        dual_mode_preview: Option<AnyElement>,
        dual_mode_split: Option<AnyElement>,
        view: &WeakEntity<Self>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme().clone();
        if let Some(tab) = tab {
            if tab.preview_capability.is_preview_only() {
                crate::preview_render::render_raster_preview(&tab.preview_state, tab.loading, cx)
            } else if tab.binary {
                v_flex()
                    .id(("binary-file-card", group_idx))
                    .test_support()
                    .aria_label(format!("Binary file ({} bytes)", tab.size))
                    .size_full()
                    .items_center()
                    .justify_center()
                    .gap_1p5()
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
            } else if tab.view_mode == FileViewMode::Preview {
                dual_mode_preview.unwrap_or_else(|| self.render_editor(tab, view, cx))
            } else if tab.view_mode == FileViewMode::Split {
                dual_mode_split.unwrap_or_else(|| self.render_editor(tab, view, cx))
            } else {
                let palette = OxideTheme::read(cx).palette;
                let peek_bar = self.render_diff_peek_bar(palette, cx);
                v_flex()
                    .size_full()
                    .when(tab.truncated, |el| {
                        el.child(
                            div()
                                .w_full()
                                .px_3()
                                .py_1()
                                .text_xs()
                                .bg(theme.warning)
                                .text_color(theme.warning_foreground)
                                .child("File truncated at 1 MiB (read-only)."),
                        )
                    })
                    .when_some(peek_bar, |el, bar| el.child(bar))
                    .child(self.render_editor(tab, view, cx))
                    .into_any_element()
            }
        } else {
            v_flex()
                .size_full()
                .items_center()
                .justify_center()
                .gap_2()
                .child(
                    div()
                        .text_sm()
                        .text_color(theme.muted_foreground)
                        .child("Open a file from the Files sidebar or quick-open."),
                )
                .child(
                    Button::new(("code-empty-find-file", group_idx))
                        .outline()
                        .small()
                        .label("Find file")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.toggle_quick_open(window, cx);
                        })),
                )
                .into_any_element()
        }
    }
}

impl Render for CodeWorkbenchView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.window_handle.set(Some(window.window_handle()));
        let view = cx.entity().downgrade();
        let (dual_mode_preview, dual_mode_split) = match self.active_view_mode() {
            Some(FileViewMode::Split) => {
                (None, self.render_active_dual_mode_split(&view, window, cx))
            }
            Some(FileViewMode::Preview) => (
                self.render_active_dual_mode_preview(&view, window, cx),
                None,
            ),
            _ => (None, None),
        };
        let indent_popover_focus = window
            .use_keyed_state("code-indentation-popover-focus", cx, |_, cx| {
                cx.focus_handle()
            })
            .read(cx)
            .clone();
        let line_ending_popover_focus = window
            .use_keyed_state("code-line-ending-popover-focus", cx, |_, cx| {
                cx.focus_handle()
            })
            .read(cx)
            .clone();
        let lang_popover_focus = window
            .use_keyed_state("code-language-popover-focus", cx, |_, cx| cx.focus_handle())
            .read(cx)
            .clone();
        if self.focus_indentation_popover_on_next_render {
            self.focus_indentation_popover_on_next_render = false;
            indent_popover_focus.focus(window, cx);
        }
        if self.focus_line_ending_popover_on_next_render {
            self.focus_line_ending_popover_on_next_render = false;
            line_ending_popover_focus.focus(window, cx);
        }
        if self.focus_language_popover_on_next_render {
            self.focus_language_popover_on_next_render = false;
            lang_popover_focus.focus(window, cx);
        }
        let is_split_visible = self.model.is_split_visually_active();
        let active_group_idx = self.model.active_group_index();
        let visible_tab_paths: Vec<String> = self.model.group_tabs(active_group_idx).to_vec();
        let tab_focuses: Vec<FocusHandle> = (0..visible_tab_paths.len())
            .map(|idx| {
                window
                    .use_keyed_state(("code-tab-focus", idx), cx, |_, cx| {
                        cx.focus_handle().tab_stop(true)
                    })
                    .read(cx)
                    .clone()
            })
            .collect();
        let theme = cx.theme().clone();
        let palette = OxideTheme::read(cx).palette;
        let active_tab = self.active_tab();
        let active_externally_modified = active_tab
            .filter(|tab| tab.externally_modified && !tab.deleted_on_disk && !tab.loading)
            .map(|tab| (tab.path.clone(), tab.dirty));
        let active_deleted_on_disk = active_tab
            .filter(|tab| tab.deleted_on_disk && !tab.loading)
            .map(|tab| (tab.path.clone(), tab.has_text_buffer() && !tab.truncated));
        let active_is_raster =
            active_tab.is_some_and(|tab| tab.preview_capability.is_preview_only());
        let active_shows_editor = active_tab.is_some_and(|tab| {
            !tab.preview_capability.is_preview_only() && tab.view_mode != FileViewMode::Preview
        });
        let active_line_ending = active_tab
            .filter(|_| active_shows_editor)
            .map(|tab| tab.line_ending);
        let active_preview_capability = active_tab.map(|tab| tab.preview_capability);
        let active_view_mode = active_tab.map(|tab| tab.view_mode);
        let active_image_status = active_tab.and_then(|tab| image_preview_status(tab, cx));
        let active_delimited_status = active_tab.and_then(|tab| {
            if tab.view_mode == FileViewMode::Code {
                return None;
            }
            let table = tab.preview_state.delimited_table.as_ref()?;
            Some(format!(
                "{} rows · {} columns",
                table.total_rows(),
                table.total_columns()
            ))
        });
        let active_lang = active_tab.map(EditorTab::effective_language);
        let active_server_lang = if active_is_raster {
            None
        } else {
            active_lang
                .as_deref()
                .and_then(|lang| self.server_language_for(lang))
        };
        let server_state = active_server_lang.as_deref().map(|s| self.lsp.state_for(s));
        let cursor_pos = active_tab
            .filter(|_| active_shows_editor)
            .map(|tab| tab.buffer.editor_state.read(cx).cursor_position());
        let all_diags = self.all_problems_diagnostics();
        let error_count = all_diags
            .iter()
            .filter(|d| d.diagnostic.severity == Some(LspSeverity::ERROR))
            .count();
        let warn_count = all_diags
            .iter()
            .filter(|d| d.diagnostic.severity == Some(LspSeverity::WARNING))
            .count();
        let filtered_diags = filter_file_diagnostics(
            &all_diags,
            self.problems_severity_filter,
            self.problems_scope_filter,
            self.model.active_path(),
        );
        let diag_count = filtered_diags.len();

        let show_install_notice = self.trust_state == ProjectTrustState::Trusted
            && active_server_lang.as_deref().is_some_and(|srv| {
                has_builtin_installer(srv)
                    && !self.dismissed_notices.contains(srv)
                    && !CoreGlobal::read(cx)
                        .storage
                        .read::<bool>(&keys::language_dismissed(srv))
                        .unwrap_or(false)
                    && server_state
                        .as_ref()
                        .is_some_and(|st| st.status == LanguageServerStatus::NotInstalled)
            });

        let on_toggle_maximize = Rc::clone(&self.on_toggle_maximize);
        let entity = cx.entity();

        v_flex()
            .id(("code-workbench", self.project_id.unwrap_or(0)))
            .test_support()
            .key_context(CODE_CONTEXT)
            .track_focus(&self.focus_handle)
            .capture_key_down(cx.listener(Self::on_editor_capture_key_down))
            .on_action(cx.listener(Self::on_save_file_action))
            .on_action(cx.listener(Self::on_save_all_action))
            .on_action(cx.listener(Self::on_close_file_tab_action))
            .on_action(cx.listener(Self::on_reopen_closed_tab_action))
            .on_action(cx.listener(Self::on_next_file_tab_action))
            .on_action(cx.listener(Self::on_previous_file_tab_action))
            .on_action(cx.listener(Self::on_pin_file_tab_action))
            .on_action(cx.listener(Self::on_select_file_tab_1))
            .on_action(cx.listener(Self::on_select_file_tab_2))
            .on_action(cx.listener(Self::on_select_file_tab_3))
            .on_action(cx.listener(Self::on_select_file_tab_4))
            .on_action(cx.listener(Self::on_select_file_tab_5))
            .on_action(cx.listener(Self::on_select_file_tab_6))
            .on_action(cx.listener(Self::on_select_file_tab_7))
            .on_action(cx.listener(Self::on_select_file_tab_8))
            .on_action(cx.listener(Self::on_select_file_tab_9))
            .on_action(cx.listener(Self::on_toggle_preview_action))
            .on_action(cx.listener(Self::on_toggle_split_preview_action))
            .on_action(cx.listener(Self::on_toggle_split_focus_action))
            .on_action(cx.listener(Self::on_split_editor_right_action))
            .on_action(cx.listener(Self::on_focus_next_editor_group_action))
            .on_action(cx.listener(Self::on_focus_previous_editor_group_action))
            .on_action(cx.listener(Self::on_move_tab_to_other_group_action))
            .on_action(cx.listener(Self::on_open_language_popover_action))
            .on_action(cx.listener(Self::on_open_indentation_popover_action))
            .on_action(cx.listener(Self::on_quick_open_action))
            .on_action(cx.listener(Self::on_find_in_file_action))
            .on_action(cx.listener(Self::on_find_and_replace_action))
            .on_action(cx.listener(Self::on_search_in_files_action))
            .on_action(cx.listener(Self::on_replace_in_files_action))
            .on_action(cx.listener(Self::on_toggle_line_comment_action))
            .on_action(cx.listener(Self::on_toggle_block_comment_action))
            .on_action(cx.listener(Self::on_move_line_up_action))
            .on_action(cx.listener(Self::on_move_line_down_action))
            .on_action(cx.listener(Self::on_duplicate_line_up_action))
            .on_action(cx.listener(Self::on_duplicate_line_down_action))
            .on_action(cx.listener(Self::on_delete_line_action))
            .on_action(cx.listener(Self::on_insert_line_below_action))
            .on_action(cx.listener(Self::on_insert_line_above_action))
            .on_action(cx.listener(Self::on_select_line_action))
            .on_action(cx.listener(Self::on_join_lines_action))
            .on_action(cx.listener(Self::on_expand_selection_action))
            .on_action(cx.listener(Self::on_shrink_selection_action))
            .on_action(cx.listener(Self::on_add_cursor_above_action))
            .on_action(cx.listener(Self::on_add_cursor_below_action))
            .on_action(cx.listener(Self::on_select_next_occurrence_action))
            .on_action(cx.listener(Self::on_select_all_occurrences_action))
            .on_action(cx.listener(Self::on_undo_cursor_action))
            .on_action(cx.listener(Self::on_sort_lines_ascending_action))
            .on_action(cx.listener(Self::on_sort_lines_descending_action))
            .on_action(cx.listener(Self::on_fold_action))
            .on_action(cx.listener(Self::on_unfold_action))
            .on_action(cx.listener(Self::on_fold_all_action))
            .on_action(cx.listener(Self::on_unfold_all_action))
            .on_action(cx.listener(Self::on_trigger_completions_action))
            .on_action(cx.listener(Self::on_next_problem_action))
            .on_action(cx.listener(Self::on_previous_problem_action))
            .on_action(cx.listener(Self::on_next_change_action))
            .on_action(cx.listener(Self::on_previous_change_action))
            .on_action(cx.listener(Self::on_peek_diff_hunk_action))
            .on_action(cx.listener(Self::on_revert_hunk_action))
            .on_action(cx.listener(Self::on_quick_fix_action))
            .on_action(cx.listener(Self::on_jump_to_matching_bracket_action))
            .on_action(cx.listener(Self::on_go_to_definition_action))
            .on_action(cx.listener(Self::on_find_references_action))
            .on_action(cx.listener(Self::on_go_to_implementation_action))
            .on_action(cx.listener(Self::on_go_to_type_definition_action))
            .on_action(cx.listener(Self::on_workspace_symbols_action))
            .on_action(cx.listener(Self::on_show_hover_action))
            .on_action(cx.listener(Self::on_navigate_back_action))
            .on_action(cx.listener(Self::on_navigate_forward_action))
            .on_action(cx.listener(Self::on_go_to_line_action))
            .on_action(cx.listener(Self::on_go_to_symbol_action))
            .on_action(cx.listener(Self::on_reveal_in_files_view_action))
            .on_action(cx.listener(Self::on_rename_symbol_action))
            .on_action(cx.listener(Self::on_format_document_action))
            .on_action(cx.listener(Self::on_format_selection_action))
            .on_action(cx.listener(Self::on_trigger_signature_help_action))
            .on_action(cx.listener(Self::on_copy_active_file_path_action))
            .on_action(cx.listener(Self::on_copy_active_file_relative_path_action))
            .capture_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                if this.handle_preview_scroll_key(ev, window, cx) {
                    cx.stop_propagation();
                    return;
                }
                if ev.keystroke.key == "escape" {
                    let mut handled = this.model.dismiss_signature_help();
                    if let Some(tab) = this.active_tab_mut() {
                        if tab.preview_state.markdown_middle_scroll.take().is_some() {
                            handled = true;
                            cx.stop_propagation();
                        }
                        if tab.preview_state.delimited_middle_scroll.take().is_some() {
                            handled = true;
                            cx.stop_propagation();
                        }
                        if tab.buffer.code_middle_scroll.take().is_some() {
                            handled = true;
                            cx.stop_propagation();
                        }
                    }
                    if handled {
                        cx.notify();
                    }
                }
            }))
            .capture_action(cx.listener(Self::on_capture_enter))
            .capture_action(cx.listener(Self::on_capture_indent_inline))
            .capture_action(cx.listener(Self::on_capture_outdent_inline))
            .capture_action(cx.listener(Self::on_capture_escape))
            .capture_action(cx.listener(Self::on_capture_copy))
            .capture_action(cx.listener(Self::on_capture_cut))
            .capture_action(cx.listener(Self::on_capture_paste))
            .capture_action(cx.listener(Self::on_capture_move_home))
            .capture_action(cx.listener(Self::on_capture_select_to_start_of_line))
            .on_action(cx.listener(Self::on_code_backspace_action))
            .on_action(cx.listener(Self::on_code_indent_action))
            .on_action(cx.listener(Self::on_code_outdent_action))
            .size_full()
            .min_w_0()
            .min_h_0()
            .bg(theme.background)
            // Tab bar (VS Code style, 36px)
            .child(
                h_flex()
                    .w_full()
                    .h(px(36.0))
                    .items_stretch()
                    .justify_between()
                    .border_b_1()
                    .border_color(theme.border)
                    .bg(theme.tab_bar)
                    .child(
                        h_flex()
                            .id("code-tab-strip")
                            .flex_1()
                            .min_w_0()
                            .items_stretch()
                            .overflow_x_scrollbar()
                            .children(visible_tab_paths.iter().enumerate().filter_map(|(idx, path_ref)| {
                                let tab = self.model.tab(path_ref)?;
                                let path = tab.path.clone();
                                let name = tab
                                    .path
                                    .rsplit(['/', '\\'])
                                    .next()
                                    .unwrap_or(&tab.path)
                                    .to_string();
                                let all_open_paths: Vec<String> = self
                                    .model
                                    .tabs()
                                    .iter()
                                    .map(|t| t.path.clone())
                                    .collect();
                                let parent_hint =
                                    model::disambiguate_tab_parents(&all_open_paths)
                                        .remove(&path);
                                let full_path = self.full_path_for(&path);
                                let is_active = self.model.active_path() == Some(path.as_str());
                                let is_dirty = tab.dirty;
                                let is_unpinned = tab.unpinned;
                                let git_status = tab.git_status;
                                let p_select = path.clone();
                                let p_key_enter = path.clone();
                                let p_key_space = path.clone();
                                let p_key_del = path.clone();
                                let p_middle_close = path.clone();
                                let p_close = path.clone();
                                let is_menu_tab =
                                    self.menu_tab.is_open_for(&(active_group_idx, path.clone()));
                                let p_ctx = path.clone();
                                let p_drag = path;
                                let tab_group: SharedString = format!("code-tab-grp-{idx}").into();
                                let ent_ctx = entity.clone();
                                let ent_drop = entity.downgrade();
                                let can_move_other = self.model.has_split_groups()
                                    || visible_tab_paths.len() >= 2;
                                let tab_focus = tab_focuses[idx].clone();
                                let prev_tab_focus = if idx > 0 {
                                    Some(tab_focuses[idx - 1].clone())
                                } else {
                                    tab_focuses.last().cloned()
                                };
                                let next_tab_focus = if idx + 1 < tab_focuses.len() {
                                    Some(tab_focuses[idx + 1].clone())
                                } else {
                                    tab_focuses.first().cloned()
                                };
                                let tab_focused = oxide_ui::widgets::is_keyboard_focus_visible(cx)
                                    && tab_focus.is_focused(window);

                                Some(h_flex()
                                    .id(("code-tab", idx))
                                    .test_support()
                                    .track_focus(&tab_focus)
                                    .group(tab_group.clone())
                                    .relative()
                                    .px_3()
                                    .gap_2()
                                    .items_center()
                                    .border_r_1()
                                    .border_color(theme.border)
                                    .when(tab_focused, |el| {
                                        el.border_b_2().border_color(palette.focus_ring)
                                    })
                                    .cursor_pointer()
                                    .when(is_active, |el| el.bg(theme.tab_active))
                                    .when(!is_active, |el| {
                                        el.when(is_menu_tab, |el| el.bg(theme.list_hover))
                                            .hover(|h| h.bg(theme.list_hover))
                                    })
                                    .active(|h| h.bg(palette.element_active))
                                    .on_drag(
                                        DragEditorTab {
                                            from_group: active_group_idx,
                                            path: p_drag,
                                        },
                                        |drag, _, _, cx| cx.new(|_| drag.clone()),
                                    )
                                    .drag_over::<DragEditorTab>(move |el, _, _, _| {
                                        el.border_l_2()
                                            .border_color(palette.text_accent)
                                            .bg(palette.tint(palette.text_accent, 0.12))
                                    })
                                    .on_drop::<DragEditorTab>(move |drag, window, cx| {
                                        let _updated = ent_drop.update(cx, |this, cx| {
                                            this.move_tab_to_index(
                                                drag.from_group,
                                                &drag.path,
                                                active_group_idx,
                                                idx,
                                                window,
                                                cx,
                                            );
                                        });
                                    })
                                    .on_key_down(cx.listener(
                                        move |this, ev: &KeyDownEvent, window, cx| {
                                            match ev.keystroke.key.as_str() {
                                                "enter" => {
                                                    this.open_file(
                                                        p_key_enter.clone(),
                                                        true,
                                                        window,
                                                        cx,
                                                    );
                                                    this.focus(window, cx);
                                                    cx.stop_propagation();
                                                }
                                                "space" => {
                                                    this.open_file(
                                                        p_key_space.clone(),
                                                        false,
                                                        window,
                                                        cx,
                                                    );
                                                    cx.stop_propagation();
                                                }
                                                "left" => {
                                                    if let Some(prev) = &prev_tab_focus {
                                                        prev.focus(window, cx);
                                                    }
                                                    cx.stop_propagation();
                                                }
                                                "right" => {
                                                    if let Some(next) = &next_tab_focus {
                                                        next.focus(window, cx);
                                                    }
                                                    cx.stop_propagation();
                                                }
                                                "delete" | "backspace" => {
                                                    this.request_close_tab_in_group(
                                                        active_group_idx,
                                                        &p_key_del,
                                                        window,
                                                        cx,
                                                    );
                                                    cx.stop_propagation();
                                                }
                                                _ => {}
                                            }
                                        },
                                    ))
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
                                    .on_mouse_down(MouseButton::Middle, |_, _, cx| {
                                        cx.stop_propagation();
                                    })
                                    .on_mouse_up(
                                        MouseButton::Middle,
                                        cx.listener(move |this, _, window, cx| {
                                            cx.stop_propagation();
                                            this.request_close_tab_in_group(
                                                active_group_idx,
                                                &p_middle_close,
                                                window,
                                                cx,
                                            );
                                        }),
                                    )
                                    .context_menu(move |menu, window, cx| {
                                        OpenMenuRow::mark(
                                            &ent_ctx.downgrade(),
                                            (active_group_idx, p_ctx.clone()),
                                            |view| &mut view.menu_tab,
                                            &menu,
                                            window,
                                            cx,
                                        );
                                        build_tab_context_menu(
                                            menu,
                                            active_group_idx,
                                            idx,
                                            p_ctx.clone(),
                                            full_path.clone(),
                                            can_move_other,
                                            ent_ctx.clone(),
                                        )
                                    })
                                    .occlude(true)
                                    .when(is_dirty, |row| {
                                        row.child(
                                            div()
                                                .w_1p5()
                                                .h_1p5()
                                                .rounded_full()
                                                .bg(palette.text_accent),
                                        )
                                    })
                                    .child(
                                        div()
                                            .text_xs()
                                            .max_w(px(180.))
                                            .truncate()
                                            .when(is_unpinned, |el| el.italic())
                                            .text_color(
                                                if let Some(status) = git_status.filter(|s| {
                                                    *s != oxide_core::GitFileStatus::Ignored
                                                }) {
                                                    git::git_status_color(status, palette)
                                                } else if is_active {
                                                    theme.tab_active_foreground
                                                } else {
                                                    theme.tab_foreground
                                                },
                                            )
                                            .child(name),
                                    )
                                    .when_some(parent_hint, |row, hint| {
                                        row.child(
                                            div()
                                                .id(("code-tab-parent-hint", idx))
                                                .test_support()
                                                .text_xs()
                                                .text_color(theme.muted_foreground)
                                                .max_w(px(120.))
                                                .truncate()
                                                .child(hint),
                                        )
                                    })
                                    .when_some(
                                        git_status.filter(|s| !s.short_label().is_empty()),
                                        |row, status| {
                                            row.child(
                                                div()
                                                    .text_xs()
                                                    .text_color(git::git_status_color(
                                                        status, palette,
                                                    ))
                                                    .child(status.short_label()),
                                            )
                                        },
                                    )
                                    .child(
                                        div()
                                            .when(!is_active, |d| {
                                                d.opacity(0.0)
                                                    .group_hover(tab_group, |s| s.opacity(1.0))
                                            })
                                            .child(
                                                Button::new(("code-tab-close", idx))
                                                    .ghost()
                                                    .xsmall()
                                                    .icon(IconName::Close)
                                                    .on_click(cx.listener(
                                                        move |this, _, window, cx| {
                                                            cx.stop_propagation();
                                                            this.request_close_tab_in_group(
                                                                active_group_idx,
                                                                &p_close,
                                                                window,
                                                                cx,
                                                            );
                                                        },
                                                    )),
                                            ),
                                    ))
                            }))
                            .child({
                                let primary_end_drop = entity.downgrade();
                                let primary_end_idx = visible_tab_paths.len();
                                div()
                                    .id("code-tab-strip-end-drop")
                                    .test_support()
                                    .flex_1()
                                    .min_w(px(16.0))
                                    .h_full()
                                    .drag_over::<DragEditorTab>(move |el, _, _, _| {
                                        el.border_l_2()
                                            .border_color(palette.text_accent)
                                            .bg(palette.tint(palette.text_accent, 0.10))
                                    })
                                    .on_drop::<DragEditorTab>(move |drag, window, cx| {
                                        let _updated = primary_end_drop.update(cx, |this, cx| {
                                            this.move_tab_to_index(
                                                drag.from_group,
                                                &drag.path,
                                                active_group_idx,
                                                primary_end_idx,
                                                window,
                                                cx,
                                            );
                                        });
                                    })
                            }),
                    )
                    .child(
                        h_flex()
                            .px_1p5()
                            .gap_1()
                            .items_center()
                            .when(
                                active_preview_capability.is_some_and(PreviewCapability::is_dual_mode),
                                |el| {
                                    let maximized_code = self.model.maximized_code();
                                    el.child(
                                        div().id("file-view-mode-toggle").test_support().child(
                                            ToggleGroup::new("file-view-mode-toggle-group")
                                                .outline()
                                                .segmented()
                                                .single()
                                                .xsmall()
                                                .accessibility_label("File view mode")
                                                .accessibility_id("file-view-mode-toggle-group")
                                                .child(
                                                    Toggle::new("code-view-mode")
                                                        .px_1p5()
                                                        .checked(
                                                            active_view_mode
                                                                == Some(FileViewMode::Code),
                                                        )
                                                        .label("Code"),
                                                )
                                                .child(
                                                    Toggle::new("preview-view-mode")
                                                        .px_1p5()
                                                        .checked(
                                                            active_view_mode
                                                                == Some(FileViewMode::Preview),
                                                        )
                                                        .label("Preview"),
                                                )
                                                .when(maximized_code, |modes| {
                                                    modes.child(
                                                        Toggle::new("split-view-mode")
                                                            .px_1p5()
                                                            .checked(
                                                                active_view_mode
                                                                    == Some(FileViewMode::Split),
                                                            )
                                                            .label("Split"),
                                                    )
                                                })
                                                .on_click(cx.listener(
                                                    move |this, checks: &Vec<bool>, window, cx| {
                                                        let next_mode = if checks
                                                            .first()
                                                            .copied()
                                                            .unwrap_or(false)
                                                        {
                                                            Some(FileViewMode::Code)
                                                        } else if checks
                                                            .get(1)
                                                            .copied()
                                                            .unwrap_or(false)
                                                        {
                                                            Some(FileViewMode::Preview)
                                                        } else if maximized_code
                                                            && checks
                                                                .get(2)
                                                                .copied()
                                                                .unwrap_or(false)
                                                        {
                                                            Some(FileViewMode::Split)
                                                        } else {
                                                            None
                                                        };
                                                        if let Some(mode) = next_mode {
                                                            this.set_active_view_mode(
                                                                mode, window, cx,
                                                            );
                                                        }
                                                    },
                                                )),
                                        ),
                                    )
                                    .child(div().w(px(1.0)).h_3p5().bg(palette.border).mx_0p5())
                                },
                            )
                            .when(self.is_active_dirty(), |el| {
                                el.child(
                                    div().id("code-save-btn").test_support().child(
                                        Button::new("code-save-btn-inner")
                                            .primary()
                                            .xsmall()
                                            .label("Save")
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.save_active(window, cx);
                                            })),
                                    ),
                                )
                            })
                            .when(self.active_tab().is_some(), |el| {
                                el.child(
                                    Button::new("code-split-right-btn")
                                        .ghost()
                                        .xsmall()
                                        .icon(LucideIcon::Columns2)
                                        .tooltip("Split editor right")
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.split_active_tab_right(window, cx);
                                        })),
                                )
                            })
                            .child(
                                Button::new("code-maximize-toggle")
                                    .ghost()
                                    .xsmall()
                                    .selected(self.model.maximized_code())
                                    .icon(if self.model.maximized_code() {
                                        IconName::Minimize
                                    } else {
                                        IconName::Maximize
                                    })
                                    .tooltip(if self.model.maximized_code() {
                                        "Restore split"
                                    } else {
                                        "Maximize Code"
                                    })
                                    .on_click(move |_, window, cx| {
                                        on_toggle_maximize(window, cx);
                                    }),
                            ),
                    ),
            )
            // Breadcrumb bar
            .when_some(
                self.active_breadcrumb_parts(cx)
                    .filter(|(segments, symbol_chain)| {
                        active_view_mode == Some(FileViewMode::Code)
                            && (self.ssh_host.is_some()
                                || segments.len() > 1
                                || !symbol_chain.is_empty())
                    }),
                |this, (segments, symbol_chain)| {
                    this.child(
                        h_flex()
                            .w_full()
                            .h(px(24.0))
                            .px_3()
                            .gap_1()
                            .items_center()
                            .overflow_hidden()
                            .border_b_1()
                            .border_color(theme.border)
                            .bg(theme.background)
                            .when_some(self.ssh_host.clone(), |bar, ssh| {
                                bar.child(
                                    h_flex()
                                        .id("code-breadcrumb-ssh-badge")
                                        .test_support()
                                        .gap_1()
                                        .px_1p5()
                                        .py_0p5()
                                        .mr_1()
                                        .rounded(theme.radius)
                                        .bg(theme.secondary)
                                        .items_center()
                                        .flex_shrink_0()
                                        .child(
                                            Icon::new(LucideIcon::Server)
                                                .size(px(11.0))
                                                .text_color(theme.primary),
                                        )
                                        .child(
                                            div()
                                                .text_xs()
                                                .font_medium()
                                                .text_color(theme.foreground)
                                                .child(ssh.alias),
                                        ),
                                )
                            })
                            .child(
                                Breadcrumb::new()
                                    .id("code-breadcrumb-bar")
                                    .flex_1()
                                    .min_w_0()
                                    .h_full()
                                    .gap_1()
                                    .items_center()
                                    .overflow_hidden()
                                    .text_xs()
                                    .children(segments.into_iter().enumerate().map(
                                        |(seg_idx, seg)| {
                                            BreadcrumbItem::new(seg).on_click(cx.listener(
                                                move |this, _, window, cx| {
                                                    this.open_breadcrumb_dir_popover(
                                                        seg_idx, window, cx,
                                                    );
                                                },
                                            ))
                                        },
                                    ))
                                    .children(symbol_chain.into_iter().enumerate().map(
                                        |(sym_idx, (name, kind))| {
                                            BreadcrumbItem::new(format!("{kind} {name}")).on_click(
                                                cx.listener(move |this, _, window, cx| {
                                                    this.open_breadcrumb_symbols_popover(
                                                        sym_idx, window, cx,
                                                    );
                                                }),
                                            )
                                        },
                                    )),
                            ),
                    )
                },
            )
            // Language support install notice
            .when(show_install_notice, |this| {
                let srv = active_server_lang.clone().unwrap_or_default();
                let srv_install = srv.clone();
                let srv_dismiss = srv.clone();
                this.child(
                    h_flex()
                        .id("lsp-install-notice")
                        .test_support()
                        .w_full()
                        .min_w_0()
                        .overflow_hidden()
                        .px_3()
                        .py_2()
                        .gap_2()
                        .items_center()
                        .justify_between()
                        .border_b_1()
                        .border_color(theme.border)
                        .bg(theme.secondary)
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_xs()
                                .text_color(theme.foreground)
                                .child(format!(
                                    "{} language server is not installed.",
                                    server_language_display_name(&srv)
                                )),
                        )
                        .child(
                            h_flex()
                                .flex_none()
                                .gap_1()
                                .items_center()
                                .child(
                                    Button::new("lsp-install-notice-btn")
                                        .primary()
                                        .xsmall()
                                        .disabled(self.installing_language.is_some())
                                        .material_loading(
                                            "lsp-install-notice-spinner",
                                            self.installing_language.is_some(),
                                            None,
                                            "Install support",
                                            Size::XSmall,
                                        )
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.install_language_support(srv_install.clone(), cx);
                                        })),
                                )
                                .child(
                                    Button::new("lsp-dismiss-notice-btn")
                                        .ghost()
                                        .xsmall()
                                        .icon(IconName::Close)
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.dismissed_notices.insert(srv_dismiss.clone());
                                            CoreGlobal::read(cx).storage.write(
                                                &keys::language_dismissed(&srv_dismiss),
                                                &true,
                                            );
                                            this.focus(window, cx);
                                            cx.notify();
                                        })),
                                ),
                        ),
                )
            })
            // Deleted-on-disk banner
            .when_some(active_deleted_on_disk, |this, (del_path, can_save)| {
                let save_path = del_path.clone();
                let dismiss_path = del_path;
                let notice = if can_save {
                    "Deleted on disk. Save to recreate this file or close the tab."
                } else {
                    "Deleted on disk."
                };
                this.child(
                    h_flex()
                        .id("code-deleted-on-disk-banner")
                        .test_support()
                        .w_full()
                        .min_w_0()
                        .overflow_hidden()
                        .px_3()
                        .py_2()
                        .gap_2()
                        .items_center()
                        .justify_between()
                        .border_b_1()
                        .border_color(palette.tint(palette.warning, 0.30))
                        .bg(palette.tint(palette.warning, 0.12))
                        .child(
                            h_flex()
                                .flex_1()
                                .min_w_0()
                                .gap_2()
                                .items_center()
                                .child(
                                    Icon::new(IconName::TriangleAlert)
                                        .xsmall()
                                        .text_color(palette.warning),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .text_xs()
                                        .text_color(theme.foreground)
                                        .child(notice),
                                ),
                        )
                        .child(
                            h_flex()
                                .flex_none()
                                .gap_1()
                                .items_center()
                                .when(can_save, |row| {
                                    row.child(
                                        Button::new("code-save-deleted-btn")
                                            .primary()
                                            .xsmall()
                                            .label("Save")
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                this.save_file(&save_path, false, window, cx);
                                            })),
                                    )
                                })
                                .child(
                                    Button::new("code-dismiss-deleted-btn")
                                        .ghost()
                                        .xsmall()
                                        .icon(IconName::Close)
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            if let Some(tab) = this.model.tab_mut(&dismiss_path) {
                                                tab.deleted_on_disk = false;
                                                cx.notify();
                                            }
                                        })),
                                ),
                        ),
                )
            })
            // External file modification banner
            .when_some(active_externally_modified, |this, (mod_path, mod_dirty)| {
                let reload_path = mod_path.clone();
                let dismiss_path = mod_path;
                let notice = if mod_dirty {
                    "This file was modified on disk. Reloading will discard your unsaved changes."
                } else {
                    "This file was modified on disk."
                };
                this.child(
                    h_flex()
                        .id("code-externally-modified-banner")
                        .test_support()
                        .w_full()
                        .min_w_0()
                        .overflow_hidden()
                        .px_3()
                        .py_2()
                        .gap_2()
                        .items_center()
                        .justify_between()
                        .border_b_1()
                        .border_color(theme.border)
                        .bg(theme.secondary)
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_xs()
                                .text_color(theme.foreground)
                                .child(notice),
                        )
                        .child(
                            h_flex()
                                .flex_none()
                                .gap_1()
                                .items_center()
                                .child(
                                    Button::new("code-reload-modified-btn")
                                        .primary()
                                        .xsmall()
                                        .label("Reload")
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.reload_tab(&reload_path, window, cx);
                                        })),
                                )
                                .child(
                                    Button::new("code-dismiss-modified-btn")
                                        .ghost()
                                        .xsmall()
                                        .icon(IconName::Close)
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            if let Some(tab) =
                                                this.model.tab_mut(&dismiss_path)
                                            {
                                                tab.externally_modified = false;
                                                cx.notify();
                                            }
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
                        .min_w_0()
                        .overflow_hidden()
                        .px_3()
                        .py_1p5()
                        .gap_2()
                        .justify_between()
                        .items_center()
                        .bg(theme.danger)
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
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
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .when_some(self.model.rename(), |this, prompt| {
                        this.child(
                            v_flex()
                                .id("code-rename-prompt")
                                .test_support()
                                .absolute()
                                .top_2()
                                .right_4()
                                .w(px(280.0))
                                .p_2()
                                .gap_1p5()
                                .bg(theme.popover)
                                .border_1()
                                .border_color(theme.border)
                                .rounded(theme.radius)
                                .shadow_md()
                                .child(
                                    h_flex()
                                        .justify_between()
                                        .items_center()
                                        .child(
                                            div()
                                                .text_xs()
                                                .font_semibold()
                                                .text_color(theme.foreground)
                                                .child("Rename Symbol"),
                                        )
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(theme.muted_foreground)
                                                .child("Enter to rename · Esc to cancel"),
                                        ),
                                )
                                .child(Input::new(&prompt.input.field).small()),
                        )
                    })
                    .child({
                        let bounds_cell = Rc::clone(&self.editor_groups_bounds);
                        let view_for_width = view.clone();
                        let width_canvas = canvas(
                            move |bounds, _, cx| {
                                bounds_cell.set(bounds);
                                let w = f32::from(bounds.size.width);
                                if w > 1.0 {
                                    let _updated = view_for_width.update(cx, |this, cx| {
                                        if this.model.update_editor_area_width(w) {
                                            cx.notify();
                                        }
                                    });
                                }
                            },
                            |_, _, _, _| {},
                        )
                        .absolute()
                        .inset_0();
                        let [drop_left, drop_right] = self.render_edge_drop_zones(&view, cx);

                        if is_split_visible {
                            let stored_bounds = self.editor_groups_bounds.get();
                            let total_w = f32::from(stored_bounds.size.width);
                            let min_w = model::MIN_EDITOR_GROUP_WIDTH.min((total_w * 0.45).max(1.0));
                            let ratio = self.model.editor_split_ratio();
                            let left_w = (total_w > 1.0)
                                .then(|| px((total_w * ratio).clamp(min_w, (total_w - min_w).max(min_w))));
                            let bounds_for_drag = Rc::clone(&self.editor_groups_bounds);
                            let view_for_drag = view.clone();
                            let bounds_for_start = Rc::clone(&self.editor_groups_bounds);
                            let view_for_start = view.clone();
                            let view_for_reset = view.clone();
                            let apply_group_split = move |position: Point<Pixels>,
                                                          bounds_cell: &Rc<Cell<Bounds<Pixels>>>,
                                                          view_ref: &WeakEntity<Self>,
                                                          cx: &mut App| {
                                let bounds = bounds_cell.get();
                                let width = f32::from(bounds.size.width);
                                if width <= 1.0 {
                                    return;
                                }
                                let min_pane = model::MIN_EDITOR_GROUP_WIDTH.min(width * 0.45);
                                let local_x = f32::from(position.x - bounds.origin.x);
                                let clamped_x =
                                    local_x.clamp(min_pane, (width - min_pane).max(min_pane));
                                let _updated = view_ref.update(cx, |this, cx| {
                                    this.model.set_editor_split_ratio(clamped_x / width);
                                    this.persist_open_tabs(cx);
                                    cx.notify();
                                });
                            };
                            let left_group_focused = active_group_idx == 0;
                            let right_group_focused = active_group_idx == 1;
                            let left_tab = self.model.group_active_tab(0);
                            let right_tab = self.model.group_active_tab(1);
                            let (left_preview, left_split, right_preview, right_split) =
                                if left_group_focused {
                                    (dual_mode_preview, dual_mode_split, None, None)
                                } else {
                                    (None, None, dual_mode_preview, dual_mode_split)
                                };
                            let left_body = self.render_group_pane_body(
                                0,
                                left_tab,
                                left_preview,
                                left_split,
                                &view,
                                cx,
                            );
                            let right_body = self.render_group_pane_body(
                                1,
                                right_tab,
                                right_preview,
                                right_split,
                                &view,
                                cx,
                            );
                            let left_tab_bar = self.render_secondary_tab_bar(
                                0,
                                left_group_focused,
                                &entity,
                                cx,
                            );
                            let right_tab_bar = self.render_secondary_tab_bar(
                                1,
                                right_group_focused,
                                &entity,
                                cx,
                            );
                            let handle = resize_handle(
                                "code-editor-group-split-handle",
                                Axis::Horizontal,
                            )
                            .on_mouse_down(MouseButton::Left, move |ev: &MouseDownEvent, _, cx| {
                                if ev.click_count >= 2 {
                                    let _updated = view_for_reset.update(cx, |this, cx| {
                                        this.model.reset_editor_split_ratio();
                                        this.persist_open_tabs(cx);
                                        cx.notify();
                                    });
                                    cx.stop_propagation();
                                } else {
                                    apply_group_split(
                                        ev.position,
                                        &bounds_for_start,
                                        &view_for_start,
                                        cx,
                                    );
                                }
                            })
                            .on_drag(DragEditorGroupSplit, |_, _, _, cx| {
                                cx.new(|_| DragEditorGroupSplit)
                            });

                            h_flex()
                                .id("code-editor-groups")
                                .test_support()
                                .relative()
                                .size_full()
                                .min_w_0()
                                .min_h_0()
                                .on_drag_move::<DragEditorGroupSplit>(
                                    move |ev: &DragMoveEvent<DragEditorGroupSplit>, _, cx| {
                                        apply_group_split(
                                            ev.event.position,
                                            &bounds_for_drag,
                                            &view_for_drag,
                                            cx,
                                        );
                                    },
                                )
                                .child(width_canvas)
                                .child(
                                    v_flex()
                                        .id("code-editor-group-0")
                                        .test_support()
                                        .h_full()
                                        .min_w_0()
                                        .min_h_0()
                                        .when_some(left_w, |el, w| el.w(w).flex_shrink_0())
                                        .when(left_w.is_none(), |el| el.flex_1())
                                        .border_r_1()
                                        .border_color(theme.border)
                                        .on_mouse_down(
                                            MouseButton::Left,
                                            cx.listener(|this, _, window, cx| {
                                                this.focus_editor_group(0, window, cx);
                                            }),
                                        )
                                        .child(left_tab_bar)
                                        .child(
                                            div()
                                                .relative()
                                                .flex_1()
                                                .min_h_0()
                                                .w_full()
                                                .child(left_body),
                                        ),
                                )
                                .child(handle)
                                .child(
                                    v_flex()
                                        .id("code-editor-group-1")
                                        .test_support()
                                        .flex_1()
                                        .h_full()
                                        .min_w_0()
                                        .min_h_0()
                                        .on_mouse_down(
                                            MouseButton::Left,
                                            cx.listener(|this, _, window, cx| {
                                                this.focus_editor_group(1, window, cx);
                                            }),
                                        )
                                        .child(right_tab_bar)
                                        .child(
                                            div()
                                                .relative()
                                                .flex_1()
                                                .min_h_0()
                                                .w_full()
                                                .child(right_body),
                                        ),
                                )
                                .child(drop_left)
                                .child(drop_right)
                                .into_any_element()
                        } else {
                            let body = self.render_group_pane_body(
                                active_group_idx,
                                self.active_tab(),
                                dual_mode_preview,
                                dual_mode_split,
                                &view,
                                cx,
                            );
                            div()
                                .id("code-editor-groups")
                                .test_support()
                                .relative()
                                .size_full()
                                .min_w_0()
                                .min_h_0()
                                .child(width_canvas)
                                .child(body)
                                .child(drop_left)
                                .child(drop_right)
                                .into_any_element()
                        }
                    }),
            )
            // Locations drawer (References, Implementation, Type Definition)
            .when(self.locations_state.open, |this| {
                this.child(self.render_locations_drawer(cx))
            })
            // Search in Files drawer
            .when(self.search_state.open, |this| {
                this.child(self.render_search_drawer(cx))
            })
            // Problems drawer
            .when(self.problems_open, |this| {
                this.child(
                    v_flex()
                        .w_full()
                        .h(px(180.0))
                        .border_t_1()
                        .border_color(theme.border)
                        .bg(theme.background)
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
                                        .child(
                                            div()
                                                .text_xs()
                                                .font_semibold()
                                                .text_color(theme.foreground)
                                                .child(format!("Problems ({diag_count})")),
                                        )
                                        .child(
                                            h_flex()
                                                .gap_1()
                                                .items_center()
                                                .child(
                                                    div().id("problems-filter-all").test_support().child(
                                                        Button::new("problems-filter-all-btn")
                                                            .ghost()
                                                            .xsmall()
                                                            .selected(
                                                                self.problems_severity_filter
                                                                    == ProblemsSeverityFilter::All,
                                                            )
                                                            .label("All")
                                                            .on_click(cx.listener(|this, _, _, cx| {
                                                                this.problems_severity_filter =
                                                                    ProblemsSeverityFilter::All;
                                                                cx.notify();
                                                            })),
                                                    ),
                                                )
                                                .child(
                                                    div()
                                                        .id("problems-filter-errors")
                                                        .test_support()
                                                        .child(
                                                            Button::new("problems-filter-errors-btn")
                                                                .ghost()
                                                                .xsmall()
                                                                .selected(
                                                                    self.problems_severity_filter
                                                                        == ProblemsSeverityFilter::Errors,
                                                                )
                                                                .label("Errors")
                                                                .on_click(cx.listener(
                                                                    |this, _, _, cx| {
                                                                        this.problems_severity_filter =
                                                                            ProblemsSeverityFilter::Errors;
                                                                        cx.notify();
                                                                    },
                                                                )),
                                                        ),
                                                )
                                                .child(
                                                    div()
                                                        .id("problems-filter-warnings")
                                                        .test_support()
                                                        .child(
                                                            Button::new(
                                                                "problems-filter-warnings-btn",
                                                            )
                                                            .ghost()
                                                            .xsmall()
                                                            .selected(
                                                                self.problems_severity_filter
                                                                    == ProblemsSeverityFilter::Warnings,
                                                            )
                                                            .label("Warnings")
                                                            .on_click(cx.listener(
                                                                |this, _, _, cx| {
                                                                    this.problems_severity_filter =
                                                                        ProblemsSeverityFilter::Warnings;
                                                                    cx.notify();
                                                                },
                                                            )),
                                                        ),
                                                )
                                                .child(
                                                    div()
                                                        .id("problems-filter-info")
                                                        .test_support()
                                                        .child(
                                                            Button::new("problems-filter-info-btn")
                                                                .ghost()
                                                                .xsmall()
                                                                .selected(
                                                                    self.problems_severity_filter
                                                                        == ProblemsSeverityFilter::Info,
                                                                )
                                                                .label("Info")
                                                                .on_click(cx.listener(
                                                                    |this, _, _, cx| {
                                                                        this.problems_severity_filter =
                                                                            ProblemsSeverityFilter::Info;
                                                                        cx.notify();
                                                                    },
                                                                )),
                                                        ),
                                                ),
                                        )
                                        .child(
                                            h_flex()
                                                .gap_1()
                                                .items_center()
                                                .child(
                                                    div().id("problems-scope-all").test_support().child(
                                                        Button::new("problems-scope-all-btn")
                                                            .ghost()
                                                            .xsmall()
                                                            .selected(
                                                                self.problems_scope_filter
                                                                    == ProblemsScopeFilter::AllFiles,
                                                            )
                                                            .label("All files")
                                                            .on_click(cx.listener(|this, _, _, cx| {
                                                                this.problems_scope_filter =
                                                                    ProblemsScopeFilter::AllFiles;
                                                                cx.notify();
                                                            })),
                                                    ),
                                                )
                                                .child(
                                                    div()
                                                        .id("problems-scope-current")
                                                        .test_support()
                                                        .child(
                                                            Button::new(
                                                                "problems-scope-current-btn",
                                                            )
                                                            .ghost()
                                                            .xsmall()
                                                            .selected(
                                                                self.problems_scope_filter
                                                                    == ProblemsScopeFilter::CurrentFile,
                                                            )
                                                            .label("Current file")
                                                            .on_click(cx.listener(
                                                                |this, _, _, cx| {
                                                                    this.problems_scope_filter =
                                                                        ProblemsScopeFilter::CurrentFile;
                                                                    cx.notify();
                                                                },
                                                            )),
                                                        ),
                                                ),
                                        ),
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
                                .p_1p5()
                                .gap_0p5()
                                .children(filtered_diags.into_iter().enumerate().map(|(idx, item)| {
                                    let (sev_icon, sev_color) = match item.diagnostic.severity {
                                        Some(LspSeverity::ERROR) => {
                                            (IconName::CircleX, theme.danger)
                                        }
                                        Some(LspSeverity::WARNING) => {
                                            (IconName::TriangleAlert, theme.warning)
                                        }
                                        _ => (IconName::Info, theme.info),
                                    };
                                    let line = item.diagnostic.range.start.line;
                                    let col = item.diagnostic.range.start.character;
                                    let p = item.path.clone();
                                    let meta = format_diagnostic_metadata(&item.diagnostic);
                                    h_flex()
                                        .id(("problem-row", idx))
                                        .test_support()
                                        .px_2()
                                        .py_1()
                                        .gap_2()
                                        .items_center()
                                        .rounded(theme.radius)
                                        .cursor_pointer()
                                        .hover(|el| el.bg(theme.list_hover))
                                        .active(|el| el.bg(palette.element_active))
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.jump_to(&p, line, col, window, cx);
                                        }))
                                        .child(Icon::new(sev_icon).xsmall().text_color(sev_color))
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w_0()
                                                .truncate()
                                                .text_xs()
                                                .text_color(theme.foreground)
                                                .child(item.diagnostic.message),
                                        )
                                        .when_some(meta, |el, meta| {
                                            el.child(
                                                div()
                                                    .text_xs()
                                                    .font_family(theme.mono_font_family.clone())
                                                    .text_color(theme.muted_foreground)
                                                    .child(meta),
                                            )
                                        })
                                        .child(
                                            div()
                                                .text_xs()
                                                .font_family(theme.mono_font_family.clone())
                                                .text_color(theme.muted_foreground)
                                                .child(format!(
                                                    "{}:{}:{}",
                                                    item.path,
                                                    line + 1,
                                                    col + 1
                                                )),
                                        )
                                })),
                        ),
                )
            })
            // Status bar
            .child({
                let current_lang = active_lang
                    .clone()
                    .unwrap_or_else(|| "plaintext".to_string());
                let srv_opt = active_server_lang;
                let lang_label = active_lang
                    .as_deref()
                    .map(language_display_label)
                    .unwrap_or("Plain Text");
                let lang_btn_text = if self.trust_state != ProjectTrustState::Trusted
                    && srv_opt.is_some()
                {
                    format!("{lang_label} · Restricted Mode")
                } else if let Some(st) = server_state {
                    format!("{lang_label} · LSP {}", st.status.label())
                } else {
                    lang_label.to_string()
                };
                let is_trusted = self.trust_state == ProjectTrustState::Trusted;
                let srv_state_snapshot =
                    is_trusted
                        .then_some(srv_opt.as_ref())
                        .flatten()
                        .map(|s| (s.clone(), self.lsp.state_for(s)));
                let view_for_lang = entity.clone();
                let view_for_indent = entity.clone();
                let view_for_eol = entity;
                let (insert_spaces, current_tab_size) = self.active_indentation();
                let indent_label = if insert_spaces {
                    format!("Spaces: {current_tab_size}")
                } else {
                    format!("Tabs: {current_tab_size}")
                };

                StatusBar::new()
                    // Keeps the content centred in the part of the bar the window edge leaves visible.
                    .pb(status_bar_bottom_padding(
                        window.rem_size(),
                        cfg!(target_os = "macos"),
                        window.is_fullscreen(),
                    ))
                    .left(
                        h_flex()
                            .flex_none()
                            .gap_2()
                            .items_center()
                            .child(
                                div().id("code-problems-toggle").test_support().child(
                                    Button::new("code-problems-toggle-inner")
                                        .ghost()
                                        .xsmall()
                                        .selected(self.problems_open)
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.problems_open = !this.problems_open;
                                            cx.notify();
                                        }))
                                        .child(
                                            h_flex()
                                                .gap_1p5()
                                                .items_center()
                                                .child(
                                                    Icon::new(IconName::CircleX)
                                                        .xsmall()
                                                        .text_color(if error_count > 0 {
                                                            theme.danger
                                                        } else {
                                                            theme.muted_foreground
                                                        }),
                                                )
                                                .child(format!("{error_count}"))
                                                .child(
                                                    Icon::new(IconName::TriangleAlert)
                                                        .xsmall()
                                                        .text_color(if warn_count > 0 {
                                                            theme.warning
                                                        } else {
                                                            theme.muted_foreground
                                                        }),
                                                )
                                                .child(format!("{warn_count}")),
                                        ),
                                ),
                            ),
                    )
                    .child(
                        h_flex()
                            .w_full()
                            .min_w_0()
                            .overflow_hidden()
                            .justify_end()
                            .gap_2()
                            .items_center()
                            .when_some(self.install_progress.clone(), |el, msg| {
                                el.child(
                                    div()
                                        .min_w_0()
                                        .truncate()
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .child(msg),
                                )
                            })
                            .when_some(self.ssh_host.clone(), |el, ssh| {
                                el.child(
                                    h_flex()
                                        .id("code-status-ssh-badge")
                                        .test_support()
                                        .gap_1()
                                        .px_1p5()
                                        .py_0p5()
                                        .rounded(theme.radius)
                                        .bg(theme.secondary)
                                        .items_center()
                                        .flex_shrink_0()
                                        .child(
                                            Icon::new(LucideIcon::Server)
                                                .size(px(11.0))
                                                .text_color(theme.primary),
                                        )
                                        .child(
                                            div()
                                                .whitespace_nowrap()
                                                .text_xs()
                                                .font_medium()
                                                .text_color(theme.foreground)
                                                .child(ssh.alias),
                                        ),
                                )
                            })
                            .when_some(active_delimited_status, |el, status| {
                                el.child(
                                    div()
                                        .id("delimited-table-status")
                                        .test_support()
                                        .aria_label(status.clone())
                                        .whitespace_nowrap()
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .child(status),
                                )
                            })
                            .when_some(active_image_status, |el, (id, status)| {
                                el.child(
                                    div()
                                        .id(id)
                                        .test_support()
                                        .aria_label(status.clone())
                                        .whitespace_nowrap()
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .child(status),
                                )
                            })
                            .when_some(cursor_pos, |el, pos| {
                                el.child(
                                    div()
                                        .whitespace_nowrap()
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .child(format!("Ln {}, Col {}", pos.line + 1, pos.character + 1)),
                                )
                            })
                            .when(active_shows_editor, |el| {
                                el.child(
                                div().flex_none().child({
                                    let indent_popover_focus_content = indent_popover_focus.clone();
                                    let v_indent_esc = view_for_indent.clone();
                                    Popover::new("code-indentation-popover")
                                        .track_focus(&indent_popover_focus)
                                        .open(self.indentation_popover_open)
                                        .on_open_change(cx.listener(|this, open: &bool, window, cx| {
                                            this.indentation_popover_open = *open;
                                            if *open {
                                                this.focus_indentation_popover_on_next_render = true;
                                                this.restore_editor_focus_on_popover_close = true;
                                            } else if std::mem::take(
                                                &mut this.restore_editor_focus_on_popover_close,
                                            ) {
                                                this.focus(window, cx);
                                            }
                                            cx.notify();
                                        }))
                                        .trigger(
                                            Button::new("code-indentation-btn")
                                                .ghost()
                                                .xsmall()
                                                .label(indent_label),
                                        )
                                        .content(move |_, _, cx| {
                                            let v_spaces = view_for_indent.clone();
                                            let v_tabs = view_for_indent.clone();
                                            let v_conv_spaces = view_for_indent.clone();
                                            let v_conv_tabs = view_for_indent.clone();
                                            let v_detect = view_for_indent.clone();
                                            let v_esc = v_indent_esc.clone();
                                            v_flex()
                                                .w(px(220.))
                                                .gap_2()
                                                .track_focus(&indent_popover_focus_content)
                                                .on_key_down(move |ev, window, cx| {
                                                    match ev.keystroke.key.as_str() {
                                                        "down" | "right" => {
                                                            window.focus_next(cx);
                                                            cx.stop_propagation();
                                                        }
                                                        "up" | "left" => {
                                                            window.focus_prev(cx);
                                                            cx.stop_propagation();
                                                        }
                                                        "escape" => {
                                                            v_esc.update(cx, |this, cx| {
                                                                this.indentation_popover_open =
                                                                    false;
                                                                this.restore_editor_focus_on_popover_close = false;
                                                                this.focus(window, cx);
                                                                cx.notify();
                                                            });
                                                            cx.stop_propagation();
                                                        }
                                                        _ => {}
                                                    }
                                                })
                                                .child(
                                                    div()
                                                        .text_xs()
                                                        .font_semibold()
                                                        .child("Indentation"),
                                                )
                                                .child(
                                                    h_flex()
                                                        .gap_1()
                                                        .child(
                                                            Button::new("indent-mode-spaces")
                                                                .outline()
                                                                .xsmall()
                                                                .flex_1()
                                                                .selected(insert_spaces)
                                                                .label("Spaces")
                                                                .on_click(move |_, _, cx| {
                                                                    v_spaces.update(cx, |this, cx| {
                                                                        this.set_active_indentation(
                                                                            true,
                                                                            current_tab_size,
                                                                            cx,
                                                                        );
                                                                    });
                                                                }),
                                                        )
                                                        .child(
                                                            Button::new("indent-mode-tabs")
                                                                .outline()
                                                                .xsmall()
                                                                .flex_1()
                                                                .selected(!insert_spaces)
                                                                .label("Tabs")
                                                                .on_click(move |_, _, cx| {
                                                                    v_tabs.update(cx, |this, cx| {
                                                                        this.set_active_indentation(
                                                                            false,
                                                                            current_tab_size,
                                                                            cx,
                                                                        );
                                                                    });
                                                                }),
                                                        ),
                                                )
                                                .child(
                                                    div()
                                                        .text_xs()
                                                        .text_color(cx.theme().muted_foreground)
                                                        .child("Tab size"),
                                                )
                                                .child(
                                                    h_flex().gap_1().children(
                                                        TAB_SIZE_OPTIONS.iter().copied().map(|size| {
                                                            let v_size = view_for_indent.clone();
                                                            let id = match size {
                                                                2 => "indent-size-2",
                                                                4 => "indent-size-4",
                                                                _ => "indent-size-8",
                                                            };
                                                            Button::new(id)
                                                                .outline()
                                                                .xsmall()
                                                                .flex_1()
                                                                .selected(current_tab_size == size)
                                                                .label(size.to_string())
                                                                .on_click(move |_, window, cx| {
                                                                    v_size.update(cx, |this, cx| {
                                                                        this.indentation_popover_open =
                                                                            false;
                                                                        this.restore_editor_focus_on_popover_close = false;
                                                                        this.set_active_indentation(
                                                                            insert_spaces,
                                                                            size,
                                                                            cx,
                                                                        );
                                                                        this.focus(window, cx);
                                                                    });
                                                                })
                                                        }),
                                                    ),
                                                )
                                                .child(
                                                    div()
                                                        .text_xs()
                                                        .text_color(cx.theme().muted_foreground)
                                                        .child("Convert buffer"),
                                                )
                                                .child(
                                                    v_flex()
                                                        .gap_1()
                                                        .child(
                                                            Button::new("indent-convert-spaces")
                                                                .ghost()
                                                                .xsmall()
                                                                .w_full()
                                                                .justify_start()
                                                                .label("Convert Indentation to Spaces")
                                                                .on_click(move |_, window, cx| {
                                                                    v_conv_spaces.update(cx, |this, cx| {
                                                                        this.indentation_popover_open = false;
                                                                        this.restore_editor_focus_on_popover_close = false;
                                                                        this.convert_active_indentation(
                                                                            true,
                                                                            current_tab_size,
                                                                            window,
                                                                            cx,
                                                                        );
                                                                        this.focus(window, cx);
                                                                    });
                                                                }),
                                                        )
                                                        .child(
                                                            Button::new("indent-convert-tabs")
                                                                .ghost()
                                                                .xsmall()
                                                                .w_full()
                                                                .justify_start()
                                                                .label("Convert Indentation to Tabs")
                                                                .on_click(move |_, window, cx| {
                                                                    v_conv_tabs.update(cx, |this, cx| {
                                                                        this.indentation_popover_open = false;
                                                                        this.restore_editor_focus_on_popover_close = false;
                                                                        this.convert_active_indentation(
                                                                            false,
                                                                            current_tab_size,
                                                                            window,
                                                                            cx,
                                                                        );
                                                                        this.focus(window, cx);
                                                                    });
                                                                }),
                                                        )
                                                        .child(
                                                            Button::new("indent-detect-content")
                                                                .ghost()
                                                                .xsmall()
                                                                .w_full()
                                                                .justify_start()
                                                                .label("Detect Indentation from Content")
                                                                .on_click(move |_, window, cx| {
                                                                    v_detect.update(cx, |this, cx| {
                                                                        this.indentation_popover_open = false;
                                                                        this.restore_editor_focus_on_popover_close = false;
                                                                        this.redetect_active_indentation(cx);
                                                                        this.focus(window, cx);
                                                                    });
                                                                }),
                                                        ),
                                                )
                                        })
                                }),
                                )
                            })
                            .when_some(active_line_ending, |el, ending| {
                                let eol_focus_content = line_ending_popover_focus.clone();
                                let v_eol_esc = view_for_eol.clone();
                                let v_lf = view_for_eol.clone();
                                let v_crlf = view_for_eol;
                                el.child(
                                    div()
                                        .id("code-encoding-label")
                                        .test_support()
                                        .whitespace_nowrap()
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .child("UTF-8"),
                                )
                                .child(
                                    div()
                                        .id("code-line-ending-label")
                                        .test_support()
                                        .flex_none()
                                        .child(
                                        Popover::new("code-line-ending-popover")
                                            .track_focus(&line_ending_popover_focus)
                                            .open(self.line_ending_popover_open)
                                            .on_open_change(cx.listener(|this, open: &bool, window, cx| {
                                                this.line_ending_popover_open = *open;
                                                if *open {
                                                    this.focus_line_ending_popover_on_next_render = true;
                                                    this.restore_editor_focus_on_popover_close = true;
                                                } else if std::mem::take(
                                                    &mut this.restore_editor_focus_on_popover_close,
                                                ) {
                                                    this.focus(window, cx);
                                                }
                                                cx.notify();
                                            }))
                                            .trigger(
                                                Button::new("code-line-ending-btn")
                                                    .ghost()
                                                    .xsmall()
                                                    .label(ending.label()),
                                            )
                                            .content(move |_, _, _| {
                                                let v_esc = v_eol_esc.clone();
                                                let v_lf = v_lf.clone();
                                                let v_crlf = v_crlf.clone();
                                                v_flex()
                                                    .w(px(160.))
                                                    .gap_1()
                                                    .track_focus(&eol_focus_content)
                                                    .on_key_down(move |ev, window, cx| {
                                                        match ev.keystroke.key.as_str() {
                                                            "down" | "right" => {
                                                                window.focus_next(cx);
                                                                cx.stop_propagation();
                                                            }
                                                            "up" | "left" => {
                                                                window.focus_prev(cx);
                                                                cx.stop_propagation();
                                                            }
                                                            "escape" => {
                                                                v_esc.update(cx, |this, cx| {
                                                                    this.line_ending_popover_open = false;
                                                                    this.restore_editor_focus_on_popover_close = false;
                                                                    this.focus(window, cx);
                                                                    cx.notify();
                                                                });
                                                                cx.stop_propagation();
                                                            }
                                                            _ => {}
                                                        }
                                                    })
                                                    .child(
                                                        div()
                                                            .text_xs()
                                                            .font_semibold()
                                                            .child("End of Line"),
                                                    )
                                                    .child(
                                                        Button::new("eol-select-lf")
                                                            .outline()
                                                            .xsmall()
                                                            .w_full()
                                                            .selected(ending == LineEnding::Lf)
                                                            .label("LF")
                                                            .on_click(move |_, window, cx| {
                                                                v_lf.update(cx, |this, cx| {
                                                                    this.line_ending_popover_open = false;
                                                                    this.restore_editor_focus_on_popover_close = false;
                                                                    this.convert_active_line_ending(
                                                                        LineEnding::Lf,
                                                                        window,
                                                                        cx,
                                                                    );
                                                                    this.focus(window, cx);
                                                                });
                                                            }),
                                                    )
                                                    .child(
                                                        Button::new("eol-select-crlf")
                                                            .outline()
                                                            .xsmall()
                                                            .w_full()
                                                            .selected(ending == LineEnding::Crlf)
                                                            .label("CRLF")
                                                            .on_click(move |_, window, cx| {
                                                                v_crlf.update(cx, |this, cx| {
                                                                    this.line_ending_popover_open = false;
                                                                    this.restore_editor_focus_on_popover_close = false;
                                                                    this.convert_active_line_ending(
                                                                        LineEnding::Crlf,
                                                                        window,
                                                                        cx,
                                                                    );
                                                                    this.focus(window, cx);
                                                                });
                                                            }),
                                                    )
                                            }),
                                    ),
                                )
                            }),
                    )
                    .right(
                        h_flex().flex_none().items_center().when(!active_is_raster, |row| row.child({
                            let installing = self.installing_language.is_some();
                            let lang_popover_focus_content = lang_popover_focus.clone();
                            let v_lang_esc = view_for_lang.clone();
                            Popover::new("code-language-popover")
                                    .track_focus(&lang_popover_focus)
                                    .open(self.language_popover_open)
                                    .on_open_change(cx.listener(|this, open: &bool, window, cx| {
                                        this.language_popover_open = *open;
                                        if *open {
                                            this.focus_language_popover_on_next_render = true;
                                            this.restore_editor_focus_on_popover_close = true;
                                        } else if std::mem::take(
                                            &mut this.restore_editor_focus_on_popover_close,
                                        ) {
                                            this.focus(window, cx);
                                        }
                                        cx.notify();
                                    }))
                                    .w(px(296.))
                                    .p(px(0.))
                                    .trigger(
                                        Button::new("code-language-btn")
                                            .ghost()
                                            .xsmall()
                                            .icon(LucideIcon::Code)
                                            .label(lang_btn_text),
                                    )
                                    .content(move |_, window, cx| {
                                        let palette = OxideTheme::read(cx).palette;
                                        let mono_font = cx.theme().mono_font_family.clone();
                                        let srv_snap = srv_state_snapshot.clone();
                                        let v_lang = view_for_lang.clone();
                                        let v_trust = view_for_lang.clone();
                                        let cur_l = current_lang.clone();
                                        let trust_color = if is_trusted {
                                            palette.success
                                        } else {
                                            palette.warning
                                        };
                                        v_flex()
                                            .w_full()
                                            .child(
                                                v_flex()
                                                    .w_full()
                                                    .px(px(8.))
                                                    .py(px(10.))
                                                    .gap(px(6.))
                                                    .child(
                                                        div()
                                                            .px(px(8.))
                                                            .text_size(px(11.))
                                                            .font_semibold()
                                                            .text_color(palette.text_muted)
                                                            .child("Language mode"),
                                                    )
                                                    .child(
                                                        v_flex()
                                                            .w_full()
                                                            .max_h(px(208.))
                                                            .overflow_y_scrollbar()
                                                            .gap(px(2.))
                                                            .track_focus(&lang_popover_focus_content)
                                                            .on_key_down({
                                                                let v_lang_esc = v_lang_esc.clone();
                                                                move |ev, window, cx| {
                                                                    match ev.keystroke.key.as_str() {
                                                                        "down" => {
                                                                            window.focus_next(cx);
                                                                            cx.stop_propagation();
                                                                        }
                                                                        "up" => {
                                                                            window.focus_prev(cx);
                                                                            cx.stop_propagation();
                                                                        }
                                                                        "escape" => {
                                                                            v_lang_esc.update(cx, |this, cx| {
                                                                                this.language_popover_open = false;
                                                                                this.restore_editor_focus_on_popover_close = false;
                                                                                this.focus(window, cx);
                                                                                cx.notify();
                                                                            });
                                                                            cx.stop_propagation();
                                                                        }
                                                                        _ => {}
                                                                    }
                                                                }
                                                            })
                                                            .children(ALL_EDITOR_LANGUAGES.iter().enumerate().map(
                                                                |(idx, &lang)| {
                                                                    let is_cur = lang == cur_l;
                                                                    let v_set = v_lang.clone();
                                                                    let lang_focus = window
                                                                        .use_keyed_state(
                                                                            ("lang-mode-focus", idx),
                                                                            cx,
                                                                            |_, cx| {
                                                                                cx.focus_handle()
                                                                                    .tab_stop(true)
                                                                            },
                                                                        )
                                                                        .read(cx)
                                                                        .clone();
                                                                    let lang_focused = oxide_ui::widgets::is_keyboard_focus_visible(cx)
                                                                        && lang_focus.is_focused(window);
                                                                    h_flex()
                                                                        .id(("lang-mode", idx))
                                                                        .test_support()
                                                                        .track_focus(&lang_focus)
                                                                        .w_full()
                                                                        .h(px(28.))
                                                                        .px(px(8.))
                                                                        .gap(px(8.))
                                                                        .rounded(px(6.))
                                                                        .justify_between()
                                                                        .items_center()
                                                                        .cursor_pointer()
                                                                        .text_xs()
                                                                        .when(is_cur, |el| {
                                                                            el.bg(palette.element)
                                                                                .text_color(palette.text_bright)
                                                                                .font_semibold()
                                                                        })
                                                                        .when(!is_cur, |el| {
                                                                            el.text_color(palette.text)
                                                                                .hover(move |s| {
                                                                                    s.bg(palette.element_hover)
                                                                                        .text_color(palette.text_bright)
                                                                                })
                                                                                .active(move |s| {
                                                                                    s.bg(palette.element_active)
                                                                                        .text_color(palette.text_bright)
                                                                                })
                                                                        })
                                                                        .when(lang_focused, |el| {
                                                                            el.bg(palette.element_hover)
                                                                                .focus_ring_style(window, cx)
                                                                        })
                                                                        .child(language_display_label(lang))
                                                                        .when(is_cur, |el| {
                                                                            el.child(
                                                                                Icon::new(IconName::Check)
                                                                                    .with_size(px(13.))
                                                                                    .text_color(palette.text_accent),
                                                                            )
                                                                        })
                                                                        .on_key_down({
                                                                            let v_key = v_set.clone();
                                                                            move |ev, window, cx| {
                                                                                if matches!(
                                                                                    ev.keystroke.key.as_str(),
                                                                                    "enter" | "space"
                                                                                ) {
                                                                                    v_key.update(cx, |this, cx| {
                                                                                        this.select_language_mode(
                                                                                            lang,
                                                                                            window,
                                                                                            cx,
                                                                                        );
                                                                                    });
                                                                                    cx.stop_propagation();
                                                                                }
                                                                            }
                                                                        })
                                                                        .on_click(move |_, window, cx| {
                                                                            v_set.update(cx, |this, cx| {
                                                                                this.select_language_mode(
                                                                                    lang,
                                                                                    window,
                                                                                    cx,
                                                                                );
                                                                            });
                                                                        })
                                                                },
                                                            )),
                                                    ),
                                            )
                                            .when_some(srv_snap, |el, (srv, st)| {
                                                let srv_install = srv.clone();
                                                let srv_restart = srv.clone();
                                                let v_inst = v_lang.clone();
                                                let v_rest = v_lang.clone();
                                                let status_color = match st.status {
                                                    LanguageServerStatus::Ready => palette.success,
                                                    LanguageServerStatus::Stopped => palette.error,
                                                    LanguageServerStatus::NotInstalled => palette.warning,
                                                    LanguageServerStatus::Connecting => palette.text_accent,
                                                };
                                                let err_msg = st
                                                    .message
                                                    .clone()
                                                    .filter(|m| !m.trim().is_empty());
                                                el.child(
                                                    v_flex()
                                                        .w_full()
                                                        .px(px(16.))
                                                        .py(px(12.))
                                                        .gap(px(8.))
                                                        .border_t_1()
                                                        .border_color(palette.border)
                                                        .bg(palette.surface)
                                                        .child(
                                                            h_flex()
                                                                .w_full()
                                                                .justify_between()
                                                                .items_center()
                                                                .gap_2()
                                                                .child(
                                                                    div()
                                                                        .text_xs()
                                                                        .font_semibold()
                                                                        .text_color(palette.text_bright)
                                                                        .child(format!(
                                                                            "{} LSP",
                                                                            server_language_display_name(&srv)
                                                                        )),
                                                                )
                                                                .child(
                                                                    h_flex()
                                                                        .px(px(7.))
                                                                        .py(px(2.))
                                                                        .rounded_full()
                                                                        .gap(px(5.))
                                                                        .items_center()
                                                                        .bg(palette.tint(status_color, 0.14))
                                                                        .child(
                                                                            div()
                                                                                .w(px(6.))
                                                                                .h(px(6.))
                                                                                .rounded_full()
                                                                                .bg(status_color),
                                                                        )
                                                                        .child(
                                                                            div()
                                                                                .text_size(px(11.))
                                                                                .font_medium()
                                                                                .text_color(status_color)
                                                                                .child(st.status.label()),
                                                                        ),
                                                                ),
                                                        )
                                                        .when_some(err_msg, |el, msg| {
                                                            let (callout_bg, callout_border, callout_fg) =
                                                                match st.status {
                                                                    LanguageServerStatus::NotInstalled => (
                                                                        palette.tint(palette.warning, 0.10),
                                                                        palette.tint(palette.warning, 0.28),
                                                                        palette.text,
                                                                    ),
                                                                    LanguageServerStatus::Stopped => (
                                                                        palette.tint(palette.error, 0.10),
                                                                        palette.tint(palette.error, 0.28),
                                                                        palette.red_on_tint(),
                                                                    ),
                                                                    _ => (
                                                                        palette.elevated,
                                                                        palette.border,
                                                                        palette.text_muted,
                                                                    ),
                                                                };
                                                            el.child(
                                                                div()
                                                                    .w_full()
                                                                    .px(px(10.))
                                                                    .py(px(7.))
                                                                    .rounded(px(6.))
                                                                    .border_1()
                                                                    .border_color(callout_border)
                                                                    .bg(callout_bg)
                                                                    .text_xs()
                                                                    .text_color(callout_fg)
                                                                    .child(msg),
                                                            )
                                                        })
                                                        .child(
                                                            h_flex()
                                                                .w_full()
                                                                .justify_between()
                                                                .items_center()
                                                                .gap_2()
                                                                .child(
                                                                    div()
                                                                        .min_w_0()
                                                                        .truncate()
                                                                        .text_size(px(11.))
                                                                        .font_family(mono_font)
                                                                        .text_color(palette.text_muted)
                                                                        .child(server_binary_display_name(&srv)),
                                                                )
                                                                .child(
                                                                    h_flex()
                                                                        .gap_1p5()
                                                                        .items_center()
                                                                        .flex_none()
                                                                        .when(
                                                                            st.status == LanguageServerStatus::NotInstalled
                                                                                && has_builtin_installer(&srv),
                                                                            |b| {
                                                                                b.child(
                                                                                    Button::new("lsp-pop-install")
                                                                                        .primary()
                                                                                        .xsmall()
                                                                                        .disabled(installing)
                                                                                        .material_loading(
                                                                                            "lsp-pop-install-spinner",
                                                                                            installing,
                                                                                            None,
                                                                                            "Install support",
                                                                                            Size::XSmall,
                                                                                        )
                                                                                        .on_click(move |_, _, cx| {
                                                                                            v_inst.update(cx, |this, cx| {
                                                                                                this.install_language_support(
                                                                                                    srv_install.clone(),
                                                                                                    cx,
                                                                                                );
                                                                                            });
                                                                                        }),
                                                                                )
                                                                            },
                                                                        )
                                                                        .child(
                                                                            Button::new("lsp-pop-restart")
                                                                                .outline()
                                                                                .xsmall()
                                                                                .icon(LucideIcon::RotateCcw)
                                                                                .label("Restart")
                                                                                .on_click(move |_, _, cx| {
                                                                                    v_rest.update(cx, |this, cx| {
                                                                                        this.lsp.restart_server(
                                                                                            &srv_restart,
                                                                                            cx,
                                                                                            |v| &mut v.lsp,
                                                                                        );
                                                                                    });
                                                                                }),
                                                                        ),
                                                                ),
                                                        ),
                                                )
                                            })
                                            .child(
                                                v_flex()
                                                    .w_full()
                                                    .px(px(16.))
                                                    .py(px(12.))
                                                    .gap(px(6.))
                                                    .border_t_1()
                                                    .border_color(palette.border)
                                                    .bg(palette.surface)
                                                    .rounded_b(cx.theme().radius)
                                                    .child(
                                                        h_flex()
                                                            .w_full()
                                                            .justify_between()
                                                            .items_center()
                                                            .gap_2()
                                                            .child(
                                                                div()
                                                                    .text_xs()
                                                                    .font_semibold()
                                                                    .text_color(palette.text_bright)
                                                                    .child("Project trust"),
                                                            )
                                                            .child(
                                                                h_flex()
                                                                    .px(px(7.))
                                                                    .py(px(2.))
                                                                    .rounded_full()
                                                                    .bg(palette.tint(trust_color, 0.14))
                                                                    .child(
                                                                        div()
                                                                            .text_size(px(11.))
                                                                            .font_medium()
                                                                            .text_color(trust_color)
                                                                            .child(if is_trusted {
                                                                                "Trusted"
                                                                            } else {
                                                                                "Restricted"
                                                                            }),
                                                                    ),
                                                            ),
                                                    )
                                                    .child(
                                                        h_flex()
                                                            .w_full()
                                                            .justify_between()
                                                            .items_center()
                                                            .gap_3()
                                                            .child(
                                                                div()
                                                                    .flex_1()
                                                                    .text_xs()
                                                                    .text_color(palette.text_muted)
                                                                    .child(if is_trusted {
                                                                        "Build scripts and LSPs enabled."
                                                                    } else {
                                                                        "LSPs disabled in restricted mode."
                                                                    }),
                                                            )
                                                            .child(if is_trusted {
                                                                Button::new("lsp-pop-restrict")
                                                                    .outline()
                                                                    .xsmall()
                                                                    .label("Restrict")
                                                                    .on_click(move |_, _, cx| {
                                                                        v_trust.update(cx, |this, cx| {
                                                                            this.language_popover_open = false;
                                                                            this.revoke_project_trust(cx);
                                                                        });
                                                                    })
                                                            } else {
                                                                Button::new("lsp-pop-trust")
                                                                    .primary()
                                                                    .xsmall()
                                                                    .label("Trust")
                                                                    .on_click(move |_, _, cx| {
                                                                        v_trust.update(cx, |this, cx| {
                                                                            this.language_popover_open = false;
                                                                            this.trust_project(cx);
                                                                        });
                                                                    })
                                                            }),
                                                    ),
                                            )
                                            .into_any_element()
                                    })
                        })),
                    )
            })
            .when_some(
                self.model
                    .signature_help()
                    .filter(|sig| self.model.active_path() == Some(sig.path.as_str()))
                    .and_then(|sig| {
                        let tab = self.active_tab()?;
                        let state = tab.buffer.editor_state.read(cx);
                        let cursor = state.cursor();
                        let bounds = state
                            .range_to_bounds(&(cursor..cursor))
                            .or_else(|| state.cursor_layout().map(|(b, _)| b))
                            .unwrap_or_else(|| state.input_bounds());
                        let active_sig = sig.help.signatures.get(sig.active_signature)?;
                        Some((sig.clone(), active_sig.clone(), bounds))
                    }),
                |this, (sig_state, active_sig, caret_bounds)| {
                    let total = sig_state.help.signatures.len();
                    let active_idx = sig_state.active_signature + 1;
                    let active_param = active_sig
                        .active_parameter
                        .or(sig_state.help.active_parameter);
                    let active_range = active_parameter_byte_range(&active_sig, active_param);
                    let doc_text = active_param
                        .and_then(|idx| active_sig.parameters.as_ref()?.get(idx as usize))
                        .and_then(|p| p.documentation.as_ref())
                        .or(active_sig.documentation.as_ref())
                        .map(|d| documentation_text(d).to_string());

                    let pos_x = caret_bounds.left().max(px(8.0));
                    let pos_y = if caret_bounds.top() > px(80.0) {
                        caret_bounds.top() - px(44.0)
                    } else {
                        caret_bounds.bottom() + px(4.0)
                    };

                    this.child(
                        deferred(
                            v_flex()
                                .id("signature-help-popover")
                                .test_support()
                                .occlude()
                                .absolute()
                                .left(pos_x)
                                .top(pos_y)
                                .max_w(px(520.0))
                                .bg(theme.popover)
                                .border_1()
                                .border_color(theme.border)
                                .rounded(theme.radius)
                                .shadow_md()
                                .px_2p5()
                                .py_1p5()
                                .gap_1()
                                .child(
                                    h_flex()
                                        .items_center()
                                        .gap_2()
                                        .when(total > 1, |row| {
                                            row.child(
                                                h_flex()
                                                    .items_center()
                                                    .gap_0p5()
                                                    .text_xs()
                                                    .text_color(theme.muted_foreground)
                                                    .child(
                                                        div()
                                                            .id("signature-help-prev")
                                                            .cursor_pointer()
                                                            .px_1()
                                                            .on_click(cx.listener(|this, _, _, cx| {
                                                                this.cycle_signature_overload(-1, cx);
                                                            }))
                                                            .child("‹"),
                                                    )
                                                    .child(format!("{active_idx}/{total}"))
                                                    .child(
                                                        div()
                                                            .id("signature-help-next")
                                                            .cursor_pointer()
                                                            .px_1()
                                                            .on_click(cx.listener(|this, _, _, cx| {
                                                                this.cycle_signature_overload(1, cx);
                                                            }))
                                                            .child("›"),
                                                    ),
                                            )
                                        })
                                        .child({
                                            let label = &active_sig.label;
                                            let mono = theme.mono_font_family.clone();
                                            if let Some(range) = active_range {
                                                let before = label[..range.start].to_string();
                                                let active_part = label[range.clone()].to_string();
                                                let after = label[range.end..].to_string();
                                                h_flex()
                                                    .font_family(mono)
                                                    .text_xs()
                                                    .child(
                                                        div()
                                                            .text_color(theme.foreground)
                                                            .child(before),
                                                    )
                                                    .child(
                                                        div()
                                                            .id("signature-help-active-param")
                                                            .test_support()
                                                            .font_weight(FontWeight::BOLD)
                                                            .text_color(theme.accent)
                                                            .child(active_part),
                                                    )
                                                    .child(
                                                        div()
                                                            .text_color(theme.foreground)
                                                            .child(after),
                                                    )
                                                    .into_any_element()
                                            } else {
                                                div()
                                                    .font_family(mono)
                                                    .text_xs()
                                                    .text_color(theme.foreground)
                                                    .child(label.clone())
                                                    .into_any_element()
                                            }
                                        }),
                                )
                                .when_some(doc_text.filter(|d| !d.is_empty()), |col, doc| {
                                    col.child(
                                        div()
                                            .text_xs()
                                            .text_color(theme.muted_foreground)
                                            .child(doc),
                                    )
                                }),
                        )
                        .with_priority(2),
                    )
                },
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_macos_window_with_an_edge_adds_it_to_the_status_bar_padding() {
        let rem = px(16.0);
        assert_eq!(status_bar_bottom_padding(rem, true, false), px(5.0));
        assert_eq!(status_bar_bottom_padding(rem, true, true), px(4.0));
        assert_eq!(status_bar_bottom_padding(rem, false, false), px(4.0));
        assert_eq!(status_bar_bottom_padding(rem, false, true), px(4.0));
    }
}
