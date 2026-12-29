//! Sidebar Terminals view rendering, keyboard traversal, and drag-to-reorder for [`WorkspaceShell`].

use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::Input;
use gpui_kit::component::menu::ContextMenuExt as _;
use gpui_kit::component::tag::Tag;
use gpui_kit::component::{
    ActiveTheme as _, Icon, IconName, InteractiveElementExt as _, Sizable as _, StyledExt as _,
    h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AppContext as _, Axis, Bounds, ClipboardItem, Context, Empty, Focusable as _,
    InteractiveElement as _, IntoElement, KeyDownEvent, MouseButton, ParentElement as _, Pixels,
    Point, Render, StatefulInteractiveElement as _, StyleRefinement, Styled as _,
    TestSupportExt as _, Window, canvas, div, img, px, relative,
};

use super::navigation::FocusLandmark;
use super::{DragSidebar, WorkspaceShell};
use oxide_terminal_ui::sidebar_drag::{
    PART_GAP_PX, SidebarDragGhost, SidebarDragItem, SidebarDragPayload, SidebarDragState,
    SidebarDropFlash, fallback_spans, render_drop_flash, render_drop_indicator, spans_from_bounds,
    wrap_parting_slot,
};
use oxide_terminal_ui::sidebar_entries::{
    SidebarEntry, SidebarFocusItem, SidebarTopKey, compute_drop_slot, drop_indicator_center_y,
    sidebar_entries, sidebar_group_first_child_for_item, sidebar_parent_focus_item, ssh_host_key,
    terminal_display_title, visible_sidebar_items_with_ssh,
};
use oxide_terminal_ui::status::TerminalStatus;
use oxide_terminal_ui::status_mark::{status_color, status_mark};
use oxide_terminal_ui::tab::{SshConnectionState, TerminalTab};
use oxide_ui::assets::LucideIcon;
use oxide_ui::paths::readable_path;
use oxide_ui::shortcuts::{ShortcutActionId, ShortcutsGlobal};
use oxide_ui::theme::OxideTheme;
use oxide_ui::widgets::menu::{OpenMenuRow, context_menu_item};
use oxide_ui::widgets::resize_handle::{HandleEdge, resize_handle};

/// Drag payload of the divider between the sidebar's Terminals and Files views.
#[derive(Clone)]
struct DragSidebarFiles;

impl Render for DragSidebarFiles {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        Empty
    }
}

/// The Terminals pane never shrinks below this, however small the window gets; the Files sheet
/// may be dragged down to its collapsed height instead.
const SIDEBAR_PANE_MIN_HEIGHT: f32 = 96.0;

/// Height of the Files sheet when a double-click on its handle collapsed it to the header bar,
/// and the smallest height the sheet can be dragged to.
const FILES_COLLAPSED_HEIGHT: f32 = 36.0;

/// Opacity of black laid over the sidebar surface to tint the Files sheet, and of its upward
/// shadow, in the dark and light themes.
const FILES_SHEET_TINT: (f32, f32) = (0.14, 0.035);
const FILES_SHEET_SHADOW: (f32, f32) = (0.3, 0.08);

impl WorkspaceShell {
    fn begin_sidebar_drag(&mut self, payload: &SidebarDragPayload, cx: &mut Context<Self>) {
        self.hovered_terminal = None;
        self.renaming_tab = None;
        self.sidebar_drop_flash = None;

        let (entries, group_len) = {
            let m = self.model.read(cx);
            let entries = sidebar_entries(&m.tabs, &m.projects);
            let group_len = match payload.item {
                SidebarDragItem::ProjectTerminal { project_id, .. } => m
                    .tabs
                    .iter()
                    .filter(|t| t.project_id == Some(project_id))
                    .count(),
                SidebarDragItem::SshTerminal { host_key, .. } => m
                    .tabs
                    .iter()
                    .filter(|t| {
                        t.ssh
                            .as_ref()
                            .is_some_and(|s| ssh_host_key(&s.connection_key) == host_key)
                    })
                    .count(),
                SidebarDragItem::TopLevel(_) => 0,
            };
            (entries, group_len)
        };

        let cache = self.sidebar_layout_cache.borrow();
        let (source_ix, rest_spans) = match payload.item {
            SidebarDragItem::TopLevel(key) => {
                let Some(ix) = entries.iter().position(|e| e.top_key() == key) else {
                    return;
                };
                let spans = if cache.top_spans.len() == entries.len() {
                    cache.top_spans.clone()
                } else {
                    fallback_spans(entries.len(), 36.0, 2.0)
                };
                (ix, spans)
            }
            SidebarDragItem::ProjectTerminal { project_id, tab_id } => {
                let Some(SidebarEntry::Group { tabs, .. }) = entries.iter().find(|e| {
                    matches!(e, SidebarEntry::Group { project, .. } if project.id == project_id)
                }) else {
                    return;
                };
                let Some(ix) = tabs.iter().position(|t| t.id == tab_id) else {
                    return;
                };
                let cached = cache.group_spans.get(&project_id);
                let spans = if let Some(s) = cached
                    && s.len() == group_len
                {
                    s.clone()
                } else {
                    fallback_spans(tabs.len(), 30.0, 2.0)
                };
                (ix, spans)
            }
            SidebarDragItem::SshTerminal { host_key, tab_id } => {
                let Some(SidebarEntry::SshGroup { tabs, .. }) = entries.iter().find(|e| {
                    matches!(
                        e,
                        SidebarEntry::SshGroup { ssh, .. }
                            if ssh_host_key(&ssh.connection_key) == host_key
                    )
                }) else {
                    return;
                };
                let Some(ix) = tabs.iter().position(|t| t.id == tab_id) else {
                    return;
                };
                let cached = cache.ssh_group_spans.get(&host_key);
                let spans = if let Some(s) = cached
                    && s.len() == group_len
                {
                    s.clone()
                } else {
                    fallback_spans(tabs.len(), 30.0, 2.0)
                };
                (ix, spans)
            }
        };
        drop(cache);

        let last_indicator_y = drop_indicator_center_y(&rest_spans, source_ix, PART_GAP_PX);
        self.sidebar_drag = Some(SidebarDragState {
            item: payload.item,
            source_ix,
            rest_spans,
            target_slot: None,
            last_indicator_y,
            pointer_in_viewport: true,
        });
        cx.notify();
    }

    fn update_sidebar_drag_viewport(
        &mut self,
        bounds: Bounds<Pixels>,
        pos: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        let Some(drag) = self.sidebar_drag.as_mut() else {
            return;
        };
        let inside = pos.x >= bounds.left() - px(20.0)
            && pos.x <= bounds.right() + px(28.0)
            && pos.y >= bounds.top() - px(12.0)
            && pos.y <= bounds.bottom() + px(12.0);
        if drag.pointer_in_viewport != inside {
            drag.pointer_in_viewport = inside;
            if !inside && drag.target_slot.take().is_some() {
                cx.notify();
            }
        }
    }

    fn update_sidebar_drag_top_level(
        &mut self,
        bounds: Bounds<Pixels>,
        pos: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        let Some(drag) = self.sidebar_drag.as_mut() else {
            return;
        };
        if !matches!(drag.item, SidebarDragItem::TopLevel(_)) || !drag.pointer_in_viewport {
            return;
        }
        let local_y = f32::from(pos.y) - f32::from(bounds.top());
        let next_slot = compute_drop_slot(&drag.rest_spans, local_y, drag.source_ix);
        if next_slot != drag.target_slot {
            drag.target_slot = next_slot;
            if let Some(slot) = next_slot {
                drag.last_indicator_y =
                    drop_indicator_center_y(&drag.rest_spans, slot, PART_GAP_PX);
            }
            cx.notify();
        }
    }

    fn update_sidebar_drag_group(
        &mut self,
        project_id: u32,
        bounds: Bounds<Pixels>,
        pos: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        let Some(drag) = self.sidebar_drag.as_mut() else {
            return;
        };
        if !matches!(
            drag.item,
            SidebarDragItem::ProjectTerminal { project_id: pid, .. } if pid == project_id
        ) {
            return;
        }
        self.update_sidebar_drag_group_bounds(bounds, pos, cx);
    }

    fn update_sidebar_drag_ssh_group(
        &mut self,
        host_key: u64,
        bounds: Bounds<Pixels>,
        pos: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        let Some(drag) = self.sidebar_drag.as_mut() else {
            return;
        };
        if !matches!(
            drag.item,
            SidebarDragItem::SshTerminal { host_key: hk, .. } if hk == host_key
        ) {
            return;
        }
        self.update_sidebar_drag_group_bounds(bounds, pos, cx);
    }

    fn update_sidebar_drag_group_bounds(
        &mut self,
        bounds: Bounds<Pixels>,
        pos: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        let Some(drag) = self.sidebar_drag.as_mut() else {
            return;
        };
        if !drag.pointer_in_viewport {
            if drag.target_slot.take().is_some() {
                cx.notify();
            }
            return;
        }
        let local_y = f32::from(pos.y) - f32::from(bounds.top());
        let height = f32::from(bounds.size.height);
        let next_slot = if local_y < -4.0 || local_y > height + 4.0 {
            None
        } else {
            compute_drop_slot(&drag.rest_spans, local_y, drag.source_ix)
        };
        if next_slot != drag.target_slot {
            drag.target_slot = next_slot;
            if let Some(slot) = next_slot {
                drag.last_indicator_y =
                    drop_indicator_center_y(&drag.rest_spans, slot, PART_GAP_PX);
            }
            cx.notify();
        }
    }

    fn commit_sidebar_drag(&mut self, payload: &SidebarDragPayload, cx: &mut Context<Self>) {
        let Some(state) = self.sidebar_drag.take() else {
            return;
        };
        if state.item == payload.item
            && let Some(target_slot) = state.target_slot
        {
            let reordered = match payload.item {
                SidebarDragItem::TopLevel(source) => self
                    .model
                    .update(cx, |m, cx| m.reorder_sidebar_entry(source, target_slot, cx)),
                SidebarDragItem::ProjectTerminal { project_id, tab_id } => {
                    self.model.update(cx, |m, cx| {
                        m.reorder_project_terminal(project_id, tab_id, target_slot, cx)
                    })
                }
                SidebarDragItem::SshTerminal { host_key, tab_id } => {
                    let key = self.model.read(cx).tabs.iter().find_map(|t| {
                        t.ssh
                            .as_ref()
                            .filter(|s| ssh_host_key(&s.connection_key) == host_key)
                            .map(|s| s.connection_key.clone())
                    });
                    key.is_some_and(|connection_key| {
                        self.model.update(cx, |m, cx| {
                            m.reorder_ssh_terminal(&connection_key, tab_id, target_slot, cx)
                        })
                    })
                }
            };
            if reordered {
                self.sidebar_drop_flash_gen = self.sidebar_drop_flash_gen.saturating_add(1);
                self.sidebar_drop_flash = Some(SidebarDropFlash {
                    item: payload.item,
                    generation: self.sidebar_drop_flash_gen,
                });
            }
        }
        cx.notify();
    }

    pub(super) fn cancel_sidebar_drag(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.sidebar_drag.take().is_some() {
            cx.stop_active_drag(window);
            cx.notify();
            true
        } else {
            false
        }
    }

    pub(super) fn sync_sidebar_focus_handles(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (entries, folded, folded_ssh, selected_tab_id) = {
            let m = self.model.read(cx);
            (
                sidebar_entries(&m.tabs, &m.projects),
                m.folded_projects.clone(),
                m.folded_ssh_hosts.clone(),
                m.selected_tab_id,
            )
        };
        let visible = visible_sidebar_items_with_ssh(&entries, &folded, &folded_ssh);
        self.sidebar_row_focus_handles
            .retain(|k, _| visible.contains(k));
        for &item in &visible {
            self.sidebar_row_focus_handles
                .entry(item)
                .or_insert_with(|| cx.focus_handle().tab_stop(false));
        }
        let group_pids: Vec<u32> = entries
            .iter()
            .filter_map(|e| match e {
                SidebarEntry::Group { project, .. } => Some(project.id),
                SidebarEntry::SshGroup { .. } | SidebarEntry::Terminal { .. } => None,
            })
            .collect();
        self.group_new_focus_handles
            .retain(|pid, _| group_pids.contains(pid));
        for pid in group_pids {
            self.group_new_focus_handles
                .entry(pid)
                .or_insert_with(|| cx.focus_handle().tab_stop(true));
        }
        let ssh_group_keys: Vec<u64> = entries
            .iter()
            .filter_map(|e| match e {
                SidebarEntry::SshGroup { ssh, .. } => Some(ssh_host_key(&ssh.connection_key)),
                SidebarEntry::Group { .. } | SidebarEntry::Terminal { .. } => None,
            })
            .collect();
        self.ssh_group_new_focus_handles
            .retain(|key, _| ssh_group_keys.contains(key));
        for key in ssh_group_keys {
            self.ssh_group_new_focus_handles
                .entry(key)
                .or_insert_with(|| cx.focus_handle().tab_stop(true));
        }
        self.sidebar_row_bounds
            .borrow_mut()
            .retain(|k, _| visible.contains(k));

        if let Some(cur) = self.sidebar_focused_item
            && !visible.contains(&cur)
        {
            self.sidebar_focused_item =
                Self::default_sidebar_focus_item(&entries, &visible, selected_tab_id);
        }
        if let Some((tab_id, ref input, _)) = self.renaming_tab {
            let is_focused = input.read(cx).focus_handle(cx).is_focused(window);
            if is_focused {
                self.rename_was_focused = true;
            } else if self.rename_was_focused {
                let next = input.read(cx).value().to_string();
                self.model
                    .update(cx, |m, cx| m.rename_terminal(tab_id, &next, cx));
                self.renaming_tab = None;
                self.rename_from_sidebar = false;
                self.rename_was_focused = false;
            }
        }
        if self.terminals_focus_handle.is_focused(window)
            && !visible.is_empty()
            && self.renaming_tab.is_none()
        {
            if std::mem::take(&mut self.sidebar_mouse_clicked) {
                self.sidebar_keyboard_focus_visible = false;
                self.focus_active_terminal(window, cx);
            } else {
                self.focus_terminals_view_row(window, cx);
            }
        } else {
            self.sidebar_mouse_clicked = false;
        }
    }

    fn default_sidebar_focus_item(
        entries: &[SidebarEntry],
        visible: &[SidebarFocusItem],
        selected_tab_id: Option<u32>,
    ) -> Option<SidebarFocusItem> {
        if let Some(tab_id) = selected_tab_id {
            let candidate = SidebarFocusItem::Terminal(tab_id);
            if visible.contains(&candidate) {
                return Some(candidate);
            }
            if let Some(group) = sidebar_parent_focus_item(entries, tab_id)
                && visible.contains(&group)
            {
                return Some(group);
            }
        }
        visible.first().copied()
    }

    pub(super) fn focus_terminals_view_row(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (entries, folded, folded_ssh, selected_tab_id) = {
            let m = self.model.read(cx);
            (
                sidebar_entries(&m.tabs, &m.projects),
                m.folded_projects.clone(),
                m.folded_ssh_hosts.clone(),
                m.selected_tab_id,
            )
        };
        let visible = visible_sidebar_items_with_ssh(&entries, &folded, &folded_ssh);
        if visible.is_empty() {
            self.sidebar_focused_item = None;
            self.terminals_focus_handle.focus(window, cx);
            return;
        }
        let target = self
            .sidebar_focused_item
            .filter(|item| visible.contains(item))
            .or_else(|| Self::default_sidebar_focus_item(&entries, &visible, selected_tab_id))
            .unwrap_or(visible[0]);
        self.focus_sidebar_item(target, window, cx);
    }

    pub(super) fn focus_sidebar_item(
        &mut self,
        item: SidebarFocusItem,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.sidebar_focused_item = Some(item);
        self.sidebar_keyboard_focus_visible = true;
        oxide_ui::widgets::set_keyboard_focus_visible(true, cx);
        let fh = self
            .sidebar_row_focus_handles
            .entry(item)
            .or_insert_with(|| cx.focus_handle().tab_stop(false))
            .clone();
        fh.focus(window, cx);
        self.scroll_sidebar_item_into_view(item, window, cx);
        cx.notify();
    }

    fn focused_sidebar_item(&self, window: &Window) -> Option<SidebarFocusItem> {
        self.sidebar_row_focus_handles
            .iter()
            .find_map(|(&item, fh)| fh.is_focused(window).then_some(item))
    }

    fn scroll_sidebar_item_into_view(
        &mut self,
        item: SidebarFocusItem,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.apply_sidebar_scroll(item) {
            self.pending_sidebar_scroll = Some(item);
        }
        let weak = cx.entity().downgrade();
        window.on_next_frame(move |_, cx| {
            let _updated = weak.update(cx, |this, _| {
                if let Some(pending) = this.pending_sidebar_scroll.take() {
                    this.apply_sidebar_scroll(pending);
                }
            });
        });
    }

    fn apply_sidebar_scroll(&self, item: SidebarFocusItem) -> bool {
        let Some(item_bounds) = self.sidebar_row_bounds.borrow().get(&item).copied() else {
            return false;
        };
        let viewport = self.terminals_scroll_handle.bounds();
        if viewport.size.height <= px(0.0) {
            return false;
        }
        let viewport_top = f32::from(viewport.top());
        let viewport_bottom = f32::from(viewport.bottom());
        let item_top = f32::from(item_bounds.top());
        let item_bottom = f32::from(item_bounds.bottom());
        let max_y = f32::from(self.terminals_scroll_handle.max_offset().y.max(px(0.0)));
        let mut offset = self.terminals_scroll_handle.offset();
        let offset_y = f32::from(offset.y);
        if item_top < viewport_top {
            offset.y = px((offset_y + (viewport_top - item_top)).clamp(-max_y, 0.0));
            self.terminals_scroll_handle.set_offset(offset);
        } else if item_bottom > viewport_bottom {
            offset.y = px((offset_y - (item_bottom - viewport_bottom)).clamp(-max_y, 0.0));
            self.terminals_scroll_handle.set_offset(offset);
        }
        true
    }

    fn reorder_focused_sidebar_item(
        &mut self,
        item: SidebarFocusItem,
        delta: isize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let entries = {
            let m = self.model.read(cx);
            sidebar_entries(&m.tabs, &m.projects)
        };
        let moved = match item {
            SidebarFocusItem::Terminal(tab_id) => {
                match sidebar_parent_focus_item(&entries, tab_id) {
                    Some(SidebarFocusItem::ProjectGroup(pid)) => {
                        let Some(tabs) = entries.iter().find_map(|e| match e {
                            SidebarEntry::Group { project, tabs } if project.id == pid => {
                                Some(tabs)
                            }
                            _ => None,
                        }) else {
                            return;
                        };
                        let Some(from_ix) = tabs.iter().position(|t| t.id == tab_id) else {
                            return;
                        };
                        let target_ix = from_ix as isize + delta;
                        if target_ix < 0 || target_ix >= tabs.len() as isize {
                            return;
                        }
                        let target_slot = if delta < 0 { from_ix - 1 } else { from_ix + 2 };
                        self.model.update(cx, |m, cx| {
                            m.reorder_project_terminal(pid, tab_id, target_slot, cx)
                        })
                    }
                    Some(SidebarFocusItem::SshGroup(host_key)) => {
                        let Some((connection_key, tabs)) = entries.iter().find_map(|e| match e {
                            SidebarEntry::SshGroup { ssh, tabs }
                                if ssh_host_key(&ssh.connection_key) == host_key =>
                            {
                                Some((ssh.connection_key.clone(), tabs))
                            }
                            _ => None,
                        }) else {
                            return;
                        };
                        let Some(from_ix) = tabs.iter().position(|t| t.id == tab_id) else {
                            return;
                        };
                        let target_ix = from_ix as isize + delta;
                        if target_ix < 0 || target_ix >= tabs.len() as isize {
                            return;
                        }
                        let target_slot = if delta < 0 { from_ix - 1 } else { from_ix + 2 };
                        self.model.update(cx, |m, cx| {
                            m.reorder_ssh_terminal(&connection_key, tab_id, target_slot, cx)
                        })
                    }
                    _ => {
                        let Some((from_ix, top_key)) =
                            entries.iter().enumerate().find_map(|(ix, e)| match e {
                                SidebarEntry::Terminal { tab, .. } if tab.id == tab_id => {
                                    Some((ix, e.top_key()))
                                }
                                _ => None,
                            })
                        else {
                            return;
                        };
                        let target_ix = from_ix as isize + delta;
                        if target_ix < 0 || target_ix >= entries.len() as isize {
                            return;
                        }
                        let target_slot = if delta < 0 { from_ix - 1 } else { from_ix + 2 };
                        self.model.update(cx, |m, cx| {
                            m.reorder_sidebar_entry(top_key, target_slot, cx)
                        })
                    }
                }
            }
            SidebarFocusItem::ProjectGroup(pid) => {
                let Some(from_ix) = entries.iter().position(
                    |e| matches!(e, SidebarEntry::Group { project, .. } if project.id == pid),
                ) else {
                    return;
                };
                let target_ix = from_ix as isize + delta;
                if target_ix < 0 || target_ix >= entries.len() as isize {
                    return;
                }
                let target_slot = if delta < 0 { from_ix - 1 } else { from_ix + 2 };
                self.model.update(cx, |m, cx| {
                    m.reorder_sidebar_entry(SidebarTopKey::Project(pid), target_slot, cx)
                })
            }
            SidebarFocusItem::SshGroup(host_key) => {
                let Some(from_ix) = entries.iter().position(|e| {
                    matches!(
                        e,
                        SidebarEntry::SshGroup { ssh, .. }
                            if ssh_host_key(&ssh.connection_key) == host_key
                    )
                }) else {
                    return;
                };
                let target_ix = from_ix as isize + delta;
                if target_ix < 0 || target_ix >= entries.len() as isize {
                    return;
                }
                let target_slot = if delta < 0 { from_ix - 1 } else { from_ix + 2 };
                self.model.update(cx, |m, cx| {
                    m.reorder_sidebar_entry(SidebarTopKey::SshHost(host_key), target_slot, cx)
                })
            }
        };
        if moved {
            self.focus_sidebar_item(item, window, cx);
        }
    }

    fn on_terminals_view_key_down(
        &mut self,
        ev: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.renaming_tab.is_some() {
            return;
        }
        let mods = &ev.keystroke.modifiers;
        let key = ev.keystroke.key.as_str();

        if mods.alt
            && !mods.platform
            && !mods.control
            && !mods.shift
            && matches!(key, "up" | "down")
        {
            if let Some(focused_item) = self.focused_sidebar_item(window) {
                let delta = if key == "up" { -1 } else { 1 };
                self.reorder_focused_sidebar_item(focused_item, delta, window, cx);
                cx.stop_propagation();
            }
            return;
        }

        if mods.platform || mods.control || mods.alt {
            return;
        }

        if matches!(key, "menu" | "contextmenu") && !mods.shift {
            if self.focused_sidebar_item(window).is_some() {
                window.dispatch_action(Box::new(gpui_kit::component::menu::ShowContextMenu), cx);
                cx.stop_propagation();
            }
            return;
        }

        if mods.shift {
            return;
        }

        let (entries, folded, folded_ssh) = {
            let m = self.model.read(cx);
            (
                sidebar_entries(&m.tabs, &m.projects),
                m.folded_projects.clone(),
                m.folded_ssh_hosts.clone(),
            )
        };
        let visible = visible_sidebar_items_with_ssh(&entries, &folded, &folded_ssh);

        match key {
            "up" | "down" | "home" | "end" => {
                if visible.is_empty() {
                    return;
                }
                let current_ix = self
                    .focused_sidebar_item(window)
                    .and_then(|item| visible.iter().position(|&x| x == item));
                let next_ix = match key {
                    "up" => current_ix.map(|ix| ix.saturating_sub(1)).unwrap_or(0),
                    "down" => current_ix
                        .map(|ix| (ix + 1).min(visible.len() - 1))
                        .unwrap_or(0),
                    "home" => 0,
                    "end" => visible.len() - 1,
                    _ => unreachable!(),
                };
                self.focus_sidebar_item(visible[next_ix], window, cx);
                cx.stop_propagation();
            }
            "enter" | "space" => {
                let Some(focused_item) = self.focused_sidebar_item(window) else {
                    return;
                };
                match focused_item {
                    SidebarFocusItem::Terminal(tab_id) => {
                        self.model.update(cx, |m, cx| m.select_terminal(tab_id, cx));
                        self.focus_landmark(FocusLandmark::TerminalHalf, window, cx);
                    }
                    SidebarFocusItem::ProjectGroup(pid) => {
                        self.model
                            .update(cx, |m, cx| m.toggle_project_fold(pid, cx));
                    }
                    SidebarFocusItem::SshGroup(host_key) => {
                        if let Some(key) = entries.iter().find_map(|e| match e {
                            SidebarEntry::SshGroup { ssh, .. }
                                if ssh_host_key(&ssh.connection_key) == host_key =>
                            {
                                Some(ssh.connection_key.clone())
                            }
                            _ => None,
                        }) {
                            self.model
                                .update(cx, |m, cx| m.toggle_ssh_host_fold(&key, cx));
                        }
                    }
                }
                cx.stop_propagation();
            }
            "right" => match self.focused_sidebar_item(window) {
                Some(SidebarFocusItem::ProjectGroup(pid)) => {
                    if folded.contains(&pid) {
                        self.model
                            .update(cx, |m, cx| m.toggle_project_fold(pid, cx));
                    } else if let Some(first_child) = sidebar_group_first_child_for_item(
                        &entries,
                        SidebarFocusItem::ProjectGroup(pid),
                    ) {
                        self.focus_sidebar_item(
                            SidebarFocusItem::Terminal(first_child),
                            window,
                            cx,
                        );
                    }
                    cx.stop_propagation();
                }
                Some(SidebarFocusItem::SshGroup(host_key)) => {
                    if let Some(key) = entries.iter().find_map(|e| match e {
                        SidebarEntry::SshGroup { ssh, .. }
                            if ssh_host_key(&ssh.connection_key) == host_key =>
                        {
                            Some(ssh.connection_key.clone())
                        }
                        _ => None,
                    }) {
                        if folded_ssh.contains(&key) {
                            self.model
                                .update(cx, |m, cx| m.toggle_ssh_host_fold(&key, cx));
                        } else if let Some(first_child) = sidebar_group_first_child_for_item(
                            &entries,
                            SidebarFocusItem::SshGroup(host_key),
                        ) {
                            self.focus_sidebar_item(
                                SidebarFocusItem::Terminal(first_child),
                                window,
                                cx,
                            );
                        }
                        cx.stop_propagation();
                    }
                }
                _ => {}
            },
            "left" => {
                let Some(focused_item) = self.focused_sidebar_item(window) else {
                    return;
                };
                match focused_item {
                    SidebarFocusItem::ProjectGroup(pid) => {
                        if !folded.contains(&pid) {
                            self.model
                                .update(cx, |m, cx| m.toggle_project_fold(pid, cx));
                        }
                        cx.stop_propagation();
                    }
                    SidebarFocusItem::SshGroup(host_key) => {
                        if let Some(key) = entries.iter().find_map(|e| match e {
                            SidebarEntry::SshGroup { ssh, .. }
                                if ssh_host_key(&ssh.connection_key) == host_key =>
                            {
                                Some(ssh.connection_key.clone())
                            }
                            _ => None,
                        }) && !folded_ssh.contains(&key)
                        {
                            self.model
                                .update(cx, |m, cx| m.toggle_ssh_host_fold(&key, cx));
                        }
                        cx.stop_propagation();
                    }
                    SidebarFocusItem::Terminal(tab_id) => {
                        if let Some(parent) = sidebar_parent_focus_item(&entries, tab_id) {
                            self.focus_sidebar_item(parent, window, cx);
                            cx.stop_propagation();
                        }
                    }
                }
            }
            "f2" => {
                if let Some(SidebarFocusItem::Terminal(tab_id)) = self.focused_sidebar_item(window)
                {
                    self.start_rename_tab_from_sidebar(tab_id, window, cx);
                    cx.stop_propagation();
                }
            }
            "delete" | "backspace" => {
                if let Some(SidebarFocusItem::Terminal(tab_id)) = self.focused_sidebar_item(window)
                {
                    let neighbor = visible
                        .iter()
                        .position(|&item| item == SidebarFocusItem::Terminal(tab_id))
                        .and_then(|ix| {
                            visible
                                .get(ix + 1)
                                .copied()
                                .or_else(|| ix.checked_sub(1).and_then(|p| visible.get(p).copied()))
                        });
                    if let Some(next_item) = neighbor {
                        self.sidebar_focused_item = Some(next_item);
                    } else {
                        self.sidebar_focused_item = None;
                    }
                    self.preserve_sidebar_focus = true;
                    self.terminals_focus_handle.focus(window, cx);
                    self.model
                        .update(cx, |m, cx| m.request_close_terminal(tab_id, window, cx));
                    cx.stop_propagation();
                }
            }
            _ => {}
        }
    }

    fn render_terminal_row(
        &self,
        tab: &TerminalTab,
        subtitle: Option<String>,
        indented: bool,
        project_id: Option<u32>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let m = self.model.read(cx);
        let is_selected = m.selected_tab_id == Some(tab.id);
        let palette = OxideTheme::read(cx).palette;
        let tab_id = tab.id;
        let is_renaming = self
            .renaming_tab
            .as_ref()
            .is_some_and(|(id, _, _)| *id == tab_id);
        let title = terminal_display_title(tab);
        let can_add_project = project_id.is_none() && tab.ssh.is_none() && tab.shell_id.is_some();
        let ssh_connection_key = tab.ssh.as_ref().map(|s| s.connection_key.clone());
        let ssh_state = ssh_connection_key
            .as_deref()
            .map(|k| m.ssh_host_state(k))
            .unwrap_or(SshConnectionState::Connected);
        let agent = tab.running.as_ref().and_then(|running| running.agent);
        let status = tab.status;
        // An alert tints the whole row; the selected row keeps the selection colour.
        let tint = status
            .filter(|s| s.is_alert())
            .map(|s| status_color(s, &palette));
        let is_hovered = self.hovered_terminal == Some(tab_id);
        let is_menu_row = self
            .sidebar_menu_row
            .is_open_for(&SidebarFocusItem::Terminal(tab_id));
        let drag_item = if indented && let Some(pid) = project_id {
            SidebarDragItem::ProjectTerminal {
                project_id: pid,
                tab_id,
            }
        } else if indented && let Some(key) = ssh_connection_key.as_deref() {
            SidebarDragItem::SshTerminal {
                host_key: ssh_host_key(key),
                tab_id,
            }
        } else if let Some(pid) = project_id {
            SidebarDragItem::TopLevel(SidebarTopKey::Project(pid))
        } else if let Some(key) = ssh_connection_key.as_deref() {
            SidebarDragItem::TopLevel(SidebarTopKey::SshHost(ssh_host_key(key)))
        } else {
            SidebarDragItem::TopLevel(SidebarTopKey::Terminal(tab_id))
        };
        let is_being_dragged = self
            .sidebar_drag
            .as_ref()
            .is_some_and(|d| d.item == drag_item);
        let drop_flash_gen = self
            .sidebar_drop_flash
            .filter(|f| f.item == drag_item)
            .map(|f| f.generation);
        let drag_payload = SidebarDragPayload {
            item: drag_item,
            label: title.clone().into(),
            subtitle: subtitle.clone().map(Into::into),
            agent,
            group_count: None,
            is_ssh: tab.ssh.is_some(),
        };
        let shell_for_drag = cx.entity().downgrade();

        let model_select = self.model.clone();
        let model_close = self.model.clone();
        let model_middle_close = self.model.clone();
        let model_ctx_new = self.model.clone();
        let model_ctx_add = self.model.clone();
        let model_ctx_close = self.model.clone();
        let folder_ctx = tab.folder.clone();
        let shell_weak = cx.entity().downgrade();

        let row_focus_handle = self
            .sidebar_row_focus_handles
            .get(&SidebarFocusItem::Terminal(tab_id));
        let is_row_focused = !is_renaming
            && oxide_ui::widgets::is_keyboard_focus_visible(cx)
            && self.sidebar_keyboard_focus_visible
            && row_focus_handle.is_some_and(|fh| fh.is_focused(window));
        let row_bounds_cache = Rc::clone(&self.sidebar_row_bounds);

        let rename_input_el = is_renaming
            .then(|| self.renaming_tab.as_ref().map(|(_, input, _)| input))
            .flatten()
            .map(|input| {
                div()
                    .id("terminal-rename-input")
                    .test_support()
                    .w_full()
                    .min_w_0()
                    .h(px(20.0))
                    .on_key_down(cx.listener(move |this, ev: &KeyDownEvent, window, cx| {
                        if ev.keystroke.key == "escape" {
                            let return_to_sidebar = this.rename_from_sidebar;
                            this.renaming_tab = None;
                            this.rename_from_sidebar = false;
                            if return_to_sidebar {
                                this.focus_sidebar_item(
                                    SidebarFocusItem::Terminal(tab_id),
                                    window,
                                    cx,
                                );
                            } else {
                                this.focus_active_terminal(window, cx);
                            }
                            cx.notify();
                            cx.stop_propagation();
                        }
                    }))
                    .child(
                        Input::new(input)
                            .xsmall()
                            .appearance(false)
                            .bordered(false)
                            .p_0()
                            .h(px(20.0))
                            .text_size(px(14.0))
                            .line_height(px(20.0))
                            .font_medium()
                            .text_color(palette.text_bright),
                    )
                    .into_any_element()
            });

        h_flex()
            .id(("sidebar-terminal", tab_id))
            .test_support()
            .when_some(row_focus_handle, |row, fh| {
                row.track_focus(fh).tab_stop(false)
            })
            .border_1()
            .border_color(if is_row_focused {
                palette.focus_ring
            } else {
                cx.theme().transparent
            })
            .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                let next = if *hovered {
                    Some(tab_id)
                } else {
                    this.hovered_terminal.filter(|id| *id != tab_id)
                };
                if this.hovered_terminal != next {
                    this.hovered_terminal = next;
                    cx.notify();
                }
            }))
            .relative()
            .w_full()
            .min_h(px(30.0))
            .px(px(8.0))
            .py(px(5.0))
            .gap(px(8.0))
            .rounded(px(6.0))
            .justify_between()
            .items_center()
            .cursor_pointer()
            .when(is_selected, |row| {
                row.bg(palette.element).text_color(palette.text_bright)
            })
            .when(!is_selected, |row| match tint {
                Some(color) => {
                    let hover = color.opacity(0.16);
                    row.bg(if is_menu_row {
                        hover
                    } else {
                        color.opacity(0.10)
                    })
                    .hover(move |s| s.bg(hover))
                }
                None => row
                    .when(is_menu_row, |row| row.bg(palette.elevated))
                    .hover(|s| s.bg(palette.elevated)),
            })
            .active(|s| s.bg(palette.element_active))
            .when(is_being_dragged, |row| row.opacity(0.35))
            .when(!is_renaming, |row| {
                row.on_drag(drag_payload, move |drag, _, _, cx| {
                    let _updated = shell_for_drag.update(cx, |shell, cx| {
                        shell.begin_sidebar_drag(drag, cx);
                    });
                    let payload = drag.clone();
                    cx.new(|_| SidebarDragGhost::new(payload))
                })
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    if this.sidebar_keyboard_focus_visible {
                        this.sidebar_keyboard_focus_visible = false;
                        cx.notify();
                    }
                }),
            )
            .on_click(
                cx.listener(move |this, ev: &gpui_kit::ClickEvent, window, cx| {
                    if ev.click_count() >= 2 {
                        this.start_rename_tab(tab_id, window, cx);
                    } else {
                        model_select.update(cx, |m, cx| m.select_terminal(tab_id, cx));
                        if matches!(ev, gpui_kit::ClickEvent::Mouse(_)) {
                            this.sidebar_keyboard_focus_visible = false;
                            this.focus_active_terminal(window, cx);
                        }
                    }
                }),
            )
            .when(!is_renaming, |row| {
                row.on_mouse_down(MouseButton::Middle, |_, _, cx| {
                    cx.stop_propagation();
                })
                .on_mouse_up(MouseButton::Middle, move |_, window, cx| {
                    cx.stop_propagation();
                    model_middle_close.update(cx, |m, cx| {
                        m.request_close_terminal(tab_id, window, cx);
                    });
                })
            })
            .context_menu(move |menu, window, cx| {
                OpenMenuRow::mark(
                    &shell_weak,
                    SidebarFocusItem::Terminal(tab_id),
                    |shell| &mut shell.sidebar_menu_row,
                    window,
                    cx,
                );
                let weak_rename = shell_weak.clone();
                let m_new = model_ctx_new.clone();
                let m_mode = model_ctx_new.clone();
                let m_add = model_ctx_add.clone();
                let m_close = model_ctx_close.clone();
                let f_copy = folder_ctx.clone();
                menu.item(context_menu_item(
                    ("ctx-term-rename", tab_id),
                    "Rename",
                    None,
                    true,
                    move |_, window, cx| {
                        let _updated = weak_rename.update(cx, |shell, cx| {
                            shell.start_rename_tab(tab_id, window, cx);
                        });
                    },
                ))
                .when(!indented, |m| {
                    let weak_new = shell_weak.clone();
                    let ssh_key_new = ssh_connection_key.clone();
                    let weak_reconn = shell_weak.clone();
                    let ssh_key_reconn = ssh_connection_key.clone();
                    let weak_install = shell_weak.clone();
                    let weak_edit = shell_weak.clone();
                    m.item(context_menu_item(
                        ("ctx-term-new", tab_id),
                        "New terminal here",
                        Some(IconName::Plus),
                        true,
                        move |_, window, cx| {
                            if let Some(key) = ssh_key_new.as_deref() {
                                let _updated = weak_new.update(cx, |shell, cx| {
                                    shell.open_ssh_terminal_on_host(key, window, cx);
                                });
                            } else {
                                m_new.update(cx, |model, cx| {
                                    model.open_terminal(project_id, cx);
                                });
                            }
                        },
                    ))
                    .when_some(ssh_key_reconn, |m2, key| {
                        let key_install = key.clone();
                        let key_detach = key.clone();
                        let weak_detach = weak_reconn.clone();
                        let is_persistent = matches!(
                            m_mode.read(cx).ssh_transport_mode(&key),
                            Some(oxide_core::SshTransportMode::Persistent)
                        );
                        let install_label = if is_persistent {
                            "Reinstall oxide-remote"
                        } else {
                            "Install oxide-remote"
                        };
                        let is_disconnected = ssh_state == SshConnectionState::Disconnected;
                        let is_reconnecting = ssh_state == SshConnectionState::Reconnecting;
                        m2.when(is_disconnected, |m3| {
                            let k = key.clone();
                            let w = weak_reconn.clone();
                            m3.item(context_menu_item(
                                ("ctx-term-ssh-conn", tab_id),
                                "Reconnect",
                                None,
                                true,
                                move |_, window, cx| {
                                    let _updated = w.update(cx, |shell, cx| {
                                        shell.reconnect_ssh_host(&k, window, cx);
                                    });
                                },
                            ))
                        })
                        .when(!is_disconnected && is_persistent, |m3| {
                            let weak_sessions = weak_reconn.clone();
                            let key_sessions = key.clone();
                            let weak_detach_one = weak_reconn.clone();
                            m3.item(context_menu_item(
                                ("ctx-term-ssh-sessions", tab_id),
                                "Remote sessions…",
                                None,
                                !is_reconnecting,
                                move |_, window, cx| {
                                    let _updated = weak_sessions.update(cx, |shell, cx| {
                                        shell.open_remote_ssh_sessions_dialog(
                                            &key_sessions,
                                            window,
                                            cx,
                                        );
                                    });
                                },
                            ))
                            .item(context_menu_item(
                                ("ctx-term-ssh-detach-one", tab_id),
                                "Detach terminal",
                                None,
                                !is_reconnecting,
                                move |_, window, cx| {
                                    let _updated = weak_detach_one.update(cx, |shell, cx| {
                                        shell.detach_terminal_by_id(tab_id, window, cx);
                                    });
                                },
                            ))
                            .item(context_menu_item(
                                ("ctx-term-ssh-detach", tab_id),
                                "Detach host",
                                None,
                                !is_reconnecting,
                                move |_, _, cx| {
                                    let _updated = weak_detach.update(cx, |shell, cx| {
                                        shell.disconnect_ssh_host(&key_detach, cx);
                                    });
                                },
                            ))
                        })
                        .when(!is_disconnected, |m3| {
                            let k = key.clone();
                            let w = weak_reconn.clone();
                            m3.item(context_menu_item(
                                ("ctx-term-ssh-conn", tab_id),
                                "Disconnect",
                                None,
                                !is_reconnecting,
                                move |_, _, cx| {
                                    let _updated = w.update(cx, |shell, cx| {
                                        shell.disconnect_ssh_host_full(&k, cx);
                                    });
                                },
                            ))
                        })
                        .item(context_menu_item(
                            ("ctx-term-ssh-install-remote", tab_id),
                            install_label,
                            None,
                            !is_reconnecting,
                            move |_, window, cx| {
                                let _updated = weak_install.update(cx, |shell, cx| {
                                    shell.install_oxide_remote_on_host(&key_install, window, cx);
                                });
                            },
                        ))
                        .item(context_menu_item(
                            ("ctx-term-ssh-edit", tab_id),
                            "Edit host",
                            None,
                            true,
                            move |_, window, cx| {
                                let _updated = weak_edit.update(cx, |shell, cx| {
                                    shell.open_ssh_hosts(window, cx);
                                });
                            },
                        ))
                    })
                    .when(can_add_project, |m2| {
                        let m_add = m_add.clone();
                        m2.item(context_menu_item(
                            ("ctx-term-add-proj", tab_id),
                            "Add as Project",
                            Some(IconName::Folder),
                            true,
                            move |_, _, cx| {
                                m_add.update(cx, |model, cx| {
                                    model.add_terminal_as_project(tab_id, cx);
                                });
                            },
                        ))
                    })
                })
                .when_some(f_copy, |m, folder| {
                    m.separator().item(context_menu_item(
                        ("ctx-term-copy-folder", tab_id),
                        "Copy folder path",
                        Some(IconName::Copy),
                        true,
                        move |_, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(folder.clone()));
                        },
                    ))
                })
                .when_some(project_id, |m, pid| {
                    m.item(context_menu_item(
                        ("ctx-term-reveal", tab_id),
                        oxide_ui::widgets::menu::reveal_label(),
                        Some(IconName::ExternalLink),
                        true,
                        move |_, _, cx| {
                            let core = Arc::clone(&oxide_ui::bridge::CoreGlobal::read(cx).core);
                            cx.background_executor()
                                .spawn(async move {
                                    oxide_core::diag::best_effort(
                                        "reveal folder",
                                        core.reveal_in_finder(pid),
                                    );
                                })
                                .detach();
                        },
                    ))
                })
                .separator()
                .item(context_menu_item(
                    ("ctx-term-close", tab_id),
                    "Close terminal",
                    Some(IconName::Close),
                    true,
                    move |_, window, cx| {
                        m_close.update(cx, |model, cx| {
                            model.request_close_terminal(tab_id, window, cx)
                        });
                    },
                ))
            })
            .occlude(true)
            .when(
                is_selected && !indented && (project_id.is_some() || tab.ssh.is_some()),
                |row| {
                    row.child(
                        div()
                            .absolute()
                            .left_0()
                            .top(px(6.0))
                            .bottom(px(6.0))
                            .w(px(3.0))
                            .rounded_r(px(2.0))
                            .bg(palette.accent),
                    )
                },
            )
            .child(if let Some(agent) = agent {
                img(agent.asset_path)
                    .size(px(16.0))
                    .flex_shrink_0()
                    .into_any_element()
            } else if tab.ssh.is_some() {
                Icon::new(LucideIcon::Server)
                    .size(px(16.0))
                    .flex_shrink_0()
                    .text_color(if is_selected {
                        palette.accent
                    } else {
                        palette.text_accent
                    })
                    .into_any_element()
            } else {
                Icon::new(IconName::SquareTerminal)
                    .size(px(16.0))
                    .flex_shrink_0()
                    .text_color(if is_selected {
                        palette.text_bright
                    } else {
                        palette.text_muted
                    })
                    .into_any_element()
            })
            .child(if !indented {
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .when_some(subtitle, |col, sub| {
                        let is_group_sub = project_id.is_some() || tab.ssh.is_some();
                        let sub_color = if is_selected && is_group_sub {
                            palette.text_accent
                        } else if is_group_sub {
                            palette.text_muted
                        } else {
                            palette.text_disabled
                        };
                        col.child(
                            div()
                                .text_size(px(11.0))
                                .line_height(px(16.0))
                                .when(is_group_sub, |d| d.font_semibold())
                                .when(!is_group_sub, |d| d.font_medium())
                                .truncate()
                                .text_color(sub_color)
                                .child(sub),
                        )
                    })
                    .child(rename_input_el.unwrap_or_else(|| {
                        div()
                            .id(("sidebar-terminal-title", tab_id))
                            .test_support()
                            .text_size(px(14.0))
                            .line_height(px(20.0))
                            .font_medium()
                            .truncate()
                            .text_color(if is_selected {
                                palette.text_bright
                            } else {
                                palette.text_muted
                            })
                            .child(title)
                            .into_any_element()
                    }))
                    .into_any_element()
            } else if let Some(input_el) = rename_input_el {
                div().flex_1().min_w_0().child(input_el).into_any_element()
            } else {
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(px(14.0))
                    .line_height(px(20.0))
                    .font_medium()
                    .truncate()
                    .text_color(if is_selected {
                        palette.text_bright
                    } else {
                        palette.text_muted
                    })
                    .child(title)
                    .into_any_element()
            })
            .when_some(tab.ssh.as_ref().filter(|_| !indented), |row, ssh| {
                let shell_click = cx.entity().downgrade();
                let key = ssh.connection_key.clone();
                let mode = self.model.read(cx).ssh_transport_mode(&key);
                let is_fallback = matches!(
                    mode,
                    Some(oxide_core::SshTransportMode::DirectFallback { .. })
                );
                let is_persistent = matches!(mode, Some(oxide_core::SshTransportMode::Persistent));
                let (chip_label, chip_color) = match ssh_state {
                    SshConnectionState::Connected if is_persistent => ("Remote", palette.success),
                    SshConnectionState::Connected if is_fallback => ("SSHv2", palette.accent),
                    SshConnectionState::Connected => ("SSH", palette.accent),
                    SshConnectionState::Reconnecting => ("Reconnecting…", palette.text_muted),
                    SshConnectionState::Disconnected => ("Reconnect", palette.warning),
                };
                row.child(
                    div()
                        .id(("sidebar-ssh-host-chip", tab_id))
                        .test_support()
                        .flex_shrink_0()
                        .px(px(5.0))
                        .py(px(1.0))
                        .rounded(px(4.0))
                        .bg(chip_color.opacity(0.15))
                        .text_size(px(10.0))
                        .font_weight(gpui_kit::FontWeight::MEDIUM)
                        .text_color(chip_color)
                        .cursor_pointer()
                        .on_click(move |_, window, cx| {
                            cx.stop_propagation();
                            oxide_core::diag::best_effort(
                                "handle ssh chip click",
                                shell_click.update(cx, |shell, cx| {
                                    if ssh_state == SshConnectionState::Disconnected {
                                        shell.reconnect_ssh_host(&key, window, cx);
                                    } else {
                                        shell.open_ssh_hosts(window, cx);
                                    }
                                }),
                            );
                        })
                        .child(chip_label),
                )
            })
            .child(
                // The close button takes room only under the pointer, so the status mark sits at
                // the row's edge. A hover style can't do this: it repaints but doesn't lay out.
                h_flex()
                    .gap_1()
                    .items_center()
                    .when_some(status, |el, status| {
                        el.child(status_mark(status, tab_id, &palette))
                    })
                    .when(is_hovered, |el| {
                        el.child(
                            // Stop left mouse-down from reaching the row's `on_drag`, which would
                            // otherwise turn tiny pointer jitter into a drag and drop the click.
                            div()
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .child(
                                    Button::new(("sidebar-close-terminal", tab_id))
                                        .ghost()
                                        .text_color(palette.text_muted)
                                        .active(move |s| {
                                            s.bg(palette.element_active)
                                                .text_color(palette.text_bright)
                                        })
                                        .xsmall()
                                        .icon(IconName::Close)
                                        .tooltip("Close terminal")
                                        .on_click(move |_, window, cx| {
                                            cx.stop_propagation();
                                            model_close.update(cx, |m, cx| {
                                                m.request_close_terminal(tab_id, window, cx)
                                            });
                                        }),
                                ),
                        )
                    }),
            )
            .when_some(drop_flash_gen, |row, gen_id| {
                row.child(render_drop_flash(gen_id, &palette))
            })
            .child(
                canvas(
                    move |bounds, _, _| {
                        row_bounds_cache
                            .borrow_mut()
                            .insert(SidebarFocusItem::Terminal(tab_id), bounds);
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .inset_0(),
            )
    }

    pub(super) fn render_sidebar(
        &self,
        width: f32,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let (
            files_fraction,
            files_collapsed,
            folded_projects,
            folded_ssh_hosts,
            entries,
            active_project_id,
            active_ssh_key,
            ssh_states,
        ) = {
            let m = self.model.read(cx);
            (
                m.files_fraction(),
                m.files_collapsed(),
                m.folded_projects.clone(),
                m.folded_ssh_hosts.clone(),
                sidebar_entries(&m.tabs, &m.projects),
                m.selected_project().map(|p| p.id),
                m.selected_tab()
                    .and_then(|t| t.ssh.as_ref().map(|s| s.connection_key.clone())),
                m.ssh_states.clone(),
            )
        };
        let palette = OxideTheme::read(cx).palette;
        let shortcuts = cx.global::<ShortcutsGlobal>();
        let new_tip =
            shortcuts.title_with_shortcut("New terminal", ShortcutActionId::NewTerminalPicker);
        let model_for_reset = self.model.clone();
        let model_for_files_reset = self.model.clone();
        let model_for_files_drag = self.model.clone();
        let drag_snapshot = self.sidebar_drag.clone();
        let drop_flash = self.sidebar_drop_flash;
        let is_any_drag = drag_snapshot.is_some();
        let is_top_dragging = matches!(
            drag_snapshot.as_ref().map(|d| d.item),
            Some(SidebarDragItem::TopLevel(_))
        );
        let top_target_slot = if is_top_dragging {
            drag_snapshot.as_ref().and_then(|d| d.target_slot)
        } else {
            None
        };
        let top_indicator_y = if is_top_dragging {
            drag_snapshot.as_ref().and_then(|d| d.last_indicator_y)
        } else {
            None
        };

        let entry_count = entries.len();
        let sidebar_items: Vec<gpui_kit::AnyElement> = {
            entries
                .into_iter()
                .enumerate()
                .map(|(entry_ix, entry)| {
                    let top_key = entry.top_key();
                    let entry_el = match entry {
                        SidebarEntry::Terminal { tab, project } => {
                            let subtitle = project
                                .as_ref()
                                .map(|p| p.name.clone())
                                .or_else(|| tab.ssh.as_ref().map(|s| s.alias.clone()))
                                .or_else(|| tab.folder.as_deref().map(readable_path))
                                // A Terminal outside any Project starts in the home folder.
                                .or_else(|| Some("~".to_string()));
                            self.render_terminal_row(
                                &tab,
                                subtitle,
                                false,
                                project.map(|p| p.id),
                                window,
                                cx,
                            )
                            .into_any_element()
                        }
                        SidebarEntry::Group { project, tabs } => {
                            let pid = project.id;
                            let folded = folded_projects.contains(&pid);
                            let is_active_project = active_project_id == Some(pid);
                            let count = tabs.len();
                            let group_drag_item =
                                SidebarDragItem::TopLevel(SidebarTopKey::Project(pid));
                            let is_group_self_dragged = drag_snapshot
                                .as_ref()
                                .is_some_and(|d| d.item == group_drag_item);
                            let group_drop_flash_gen = drop_flash
                                .filter(|f| f.item == group_drag_item)
                                .map(|f| f.generation);
                            let is_group_child_dragging = matches!(
                                drag_snapshot.as_ref().map(|d| d.item),
                                Some(SidebarDragItem::ProjectTerminal { project_id, .. })
                                    if project_id == pid
                            );
                            let group_target_slot = if is_group_child_dragging {
                                drag_snapshot.as_ref().and_then(|d| d.target_slot)
                            } else {
                                None
                            };
                            let group_indicator_y = if is_group_child_dragging {
                                drag_snapshot.as_ref().and_then(|d| d.last_indicator_y)
                            } else {
                                None
                            };
                            let group_payload = SidebarDragPayload {
                                item: group_drag_item,
                                label: project.name.clone().into(),
                                subtitle: None,
                                agent: None,
                                group_count: Some(count),
                                is_ssh: false,
                            };
                            let shell_for_group_drag = cx.entity().downgrade();
                            let layout_cache_group = Rc::clone(&self.sidebar_layout_cache);

                            // Folded, the group speaks for the rows it hides.
                            let group_status = folded
                                .then(|| {
                                    TerminalStatus::most_urgent(
                                        tabs.iter().filter_map(|t| t.status),
                                    )
                                })
                                .flatten();
                            let group_name: gpui_kit::SharedString =
                                format!("sidebar-group-{pid}").into();
                            let model_fold = self.model.clone();
                            let model_new = self.model.clone();
                            let model_ctx_new = self.model.clone();
                            let model_ctx_close_all = self.model.clone();
                            let shell_ctx = cx.entity().downgrade();
                            let proj_path = project.path.clone();
                            let proj_missing = project.missing;
                            let child_count = tabs.len();
                            let child_rows: Vec<gpui_kit::AnyElement> = if folded {
                                Vec::new()
                            } else {
                                tabs.iter()
                                    .enumerate()
                                    .map(|(child_ix, tab)| {
                                        let row = self
                                            .render_terminal_row(
                                                tab,
                                                None,
                                                true,
                                                Some(pid),
                                                window,
                                                cx,
                                            )
                                            .into_any_element();
                                        wrap_parting_slot(
                                            "sidebar-tab-mt",
                                            "sidebar-tab-mb",
                                            u64::from(tab.id),
                                            child_ix,
                                            child_count,
                                            group_target_slot,
                                            is_group_child_dragging,
                                            row,
                                        )
                                    })
                                    .collect()
                            };

                            let group_focus_handle = self
                                .sidebar_row_focus_handles
                                .get(&SidebarFocusItem::ProjectGroup(pid));
                            let is_menu_row =
                                self.sidebar_menu_row.is_open_for(&SidebarFocusItem::ProjectGroup(pid));
                            let is_group_focused = oxide_ui::widgets::is_keyboard_focus_visible(cx)
                                && self.sidebar_keyboard_focus_visible
                                && group_focus_handle.is_some_and(|fh| fh.is_focused(window));
                            let group_new_fh = self.group_new_focus_handles.get(&pid);
                            let is_group_new_focused = oxide_ui::widgets::is_keyboard_focus_visible(cx)
                                && group_new_fh.is_some_and(|fh| fh.is_focused(window));
                            let group_bounds_cache = Rc::clone(&self.sidebar_row_bounds);

                            v_flex()
                                .w_full()
                                .gap_0p5()
                                .when(is_group_self_dragged, |col| col.opacity(0.35))
                                .child(
                                    h_flex()
                                        .id(("sidebar-group", pid))
                                        .test_support()
                                        .when_some(group_focus_handle, |el, fh| {
                                            el.track_focus(fh).tab_stop(false)
                                        })
                                        .border_1()
                                        .border_color(if is_group_focused {
                                            palette.focus_ring
                                        } else {
                                            cx.theme().transparent
                                        })
                                        .group(group_name.clone())
                                        .relative()
                                        .w_full()
                                        .px(px(8.0))
                                        .py(px(6.0))
                                        .gap(px(8.0))
                                        .items_center()
                                        .justify_between()
                                        .rounded(px(6.0))
                                        .cursor_pointer()
                                        .when(is_active_project, |el| {
                                            let hover = palette.tint(palette.accent, 0.20);
                                            el.bg(if is_menu_row {
                                                hover
                                            } else {
                                                palette.tint(palette.accent, 0.14)
                                            })
                                            .hover(move |s| s.bg(hover))
                                        })
                                        .when(!is_active_project, |el| {
                                            el.when(is_menu_row, |el| el.bg(palette.elevated))
                                                .hover(|s| s.bg(palette.elevated))
                                        })
                                        .active(|s| s.bg(palette.element_active))
                                        .on_drag(group_payload, move |drag, _, _, cx| {
                                            let _updated =
                                                shell_for_group_drag.update(cx, |shell, cx| {
                                                    shell.begin_sidebar_drag(drag, cx);
                                                });
                                            let payload = drag.clone();
                                            cx.new(|_| SidebarDragGhost::new(payload))
                                        })
                                        .on_mouse_down(
                                            MouseButton::Left,
                                            cx.listener(|this, _, _, cx| {
                                                if this.sidebar_keyboard_focus_visible {
                                                    this.sidebar_keyboard_focus_visible = false;
                                                    cx.notify();
                                                }
                                            }),
                                        )
                                        .on_click(move |_, _, cx| {
                                            model_fold.update(cx, |m, cx| {
                                                m.toggle_project_fold(pid, cx);
                                            });
                                        })
                                    .context_menu(move |menu, window, cx| {
                                        OpenMenuRow::mark(
                                            &shell_ctx,
                                            SidebarFocusItem::ProjectGroup(pid),
                                            |shell| &mut shell.sidebar_menu_row,
                                            window,
                                            cx,
                                        );
                                        let m_new = model_ctx_new.clone();
                                        let m_close = model_ctx_close_all.clone();
                                        let p_copy = proj_path.clone();
                                        menu.item(context_menu_item(
                                            ("ctx-proj-new", pid),
                                            "New terminal here",
                                            Some(IconName::Plus),
                                            true,
                                            move |_, _, cx| {
                                                m_new.update(cx, |m, cx| {
                                                    m.open_terminal_for_project(pid, cx);
                                                });
                                            },
                                        ))
                                        .separator()
                                        .item(context_menu_item(
                                            ("ctx-proj-reveal", pid),
                                            oxide_ui::widgets::menu::reveal_label(),
                                            Some(IconName::ExternalLink),
                                            true,
                                            move |_, _, cx| {
                                                let core = Arc::clone(
                                                    &oxide_ui::bridge::CoreGlobal::read(cx).core,
                                                );
                                                cx.background_executor()
                                                    .spawn(async move {
                                                        oxide_core::diag::best_effort(
                                                            "reveal folder",
                                                            core.reveal_in_finder(pid),
                                                        );
                                                    })
                                                    .detach();
                                            },
                                        ))
                                        .item(context_menu_item(
                                            ("ctx-proj-copy", pid),
                                            "Copy path",
                                            Some(IconName::Copy),
                                            true,
                                            move |_, _, cx| {
                                                cx.write_to_clipboard(ClipboardItem::new_string(
                                                    p_copy.clone(),
                                                ));
                                            },
                                        ))
                                        .separator()
                                        .item(
                                            context_menu_item(
                                                ("ctx-proj-close-all", pid),
                                                "Close all terminals",
                                                Some(IconName::Close),
                                                true,
                                                move |_, window, cx| {
                                                    m_close.update(cx, |m, cx| {
                                                        m.request_close_project_terminals(
                                                            pid, window, cx,
                                                        );
                                                    });
                                                },
                                            ),
                                        )
                                    })
                                    .occlude(true)
                                    .when(is_active_project, |el| {
                                        el.child(
                                            div()
                                                .absolute()
                                                .left_0()
                                                .top(px(6.0))
                                                .bottom(px(6.0))
                                                .w(px(3.0))
                                                .rounded_r(px(2.0))
                                                .bg(palette.accent),
                                        )
                                    })
                                    .child(
                                        h_flex()
                                            .flex_1()
                                            .min_w_0()
                                            .gap(px(8.0))
                                            .items_center()
                                            .child(
                                                Icon::new(LucideIcon::FolderGit2)
                                                    .size(px(16.0))
                                                    .flex_shrink_0()
                                                    .text_color(if is_active_project {
                                                        palette.text_accent
                                                    } else if folded {
                                                        palette.text_disabled
                                                    } else {
                                                        palette.text_bright
                                                    }),
                                            )
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .truncate()
                                                    .text_size(px(14.0))
                                                    .line_height(px(20.0))
                                                    .font_semibold()
                                                    .text_color(palette.text_muted)
                                                    .when(proj_missing, |d| {
                                                        d.line_through()
                                                            .text_color(palette.text_disabled)
                                                    })
                                                    .when(!proj_missing && is_active_project, |d| {
                                                        d.text_color(palette.text_bright)
                                                    })
                                                    .child(project.name),
                                            )
                                            .when(proj_missing, |row| {
                                                row.child(
                                                    Tag::secondary().xsmall().child("MISSING"),
                                                )
                                            }),
                                    )
                                    .child(
                                        h_flex()
                                            .gap_1()
                                            .items_center()
                                            .when_some(group_status, |row, status| {
                                                row.child(status_mark(status, pid, &palette))
                                            })
                                            .when(folded, |row| {
                                                row.child(
                                                    div()
                                                        .text_size(px(11.0))
                                                        .text_color(palette.text_disabled)
                                                        .group_hover(group_name.clone(), |s| {
                                                            s.opacity(0.0)
                                                        })
                                                        .child(format!("{count}")),
                                                )
                                            })
                                            .child(
                                                div()
                                                    .opacity(if is_group_new_focused { 1.0 } else { 0.0 })
                                                    .group_hover(group_name, |s| s.opacity(1.0))
                                                    .child(
                                                        Button::new(("group-new", pid))
                                                            .when_some(group_new_fh, |b, fh| {
                                                                b.track_focus(fh)
                                                            })
                                                            .ghost()
                                                            .xsmall()
                                                            .icon(IconName::Plus)
                                                            .tooltip("New terminal")
                                                            .on_click(move |_, _, cx| {
                                                                cx.stop_propagation();
                                                                model_new.update(cx, |m, cx| {
                                                                    m.open_terminal_for_project(
                                                                        pid, cx,
                                                                    );
                                                                });
                                                            }),
                                                    ),
                                            ),
                                    )
                                    .when_some(group_drop_flash_gen, |header, gen_id| {
                                        header.child(render_drop_flash(gen_id, &palette))
                                    })
                                    .child(
                                        canvas(
                                            move |bounds, _, _| {
                                                group_bounds_cache.borrow_mut().insert(
                                                    SidebarFocusItem::ProjectGroup(pid),
                                                    bounds,
                                                );
                                            },
                                            |_, _, _, _| {},
                                        )
                                        .absolute()
                                        .inset_0(),
                                    ),
                            )
                            .when(!child_rows.is_empty(), |col| {
                                col.child(
                                    div()
                                        .relative()
                                        .ml(px(14.0))
                                        .my(px(2.0))
                                        .pl(px(8.0))
                                        .border_l_1()
                                        .border_color(if is_group_child_dragging {
                                            palette.accent.opacity(0.65)
                                        } else {
                                            palette.element_border
                                        })
                                        .on_drag_move::<SidebarDragPayload>(cx.listener(
                                            move |this, ev: &gpui_kit::DragMoveEvent<SidebarDragPayload>, _, cx| {
                                                this.update_sidebar_drag_group(
                                                    pid,
                                                    ev.bounds,
                                                    ev.event.position,
                                                    cx,
                                                );
                                            },
                                        ))
                                        .child(
                                            v_flex()
                                                .w_full()
                                                .gap_0p5()
                                                .on_children_prepainted(move |bounds, _, _| {
                                                    if !is_any_drag {
                                                        layout_cache_group
                                                            .borrow_mut()
                                                            .group_spans
                                                            .insert(pid, spans_from_bounds(&bounds));
                                                    }
                                                })
                                                .children(child_rows),
                                        )
                                        .when(is_group_child_dragging, |wrap| {
                                            wrap.when_some(group_indicator_y, |w, y| {
                                                w.child(render_drop_indicator(
                                                    u64::from(pid) + 1,
                                                    y,
                                                    group_target_slot.is_some(),
                                                    &palette,
                                                ))
                                            })
                                        }),
                                )
                            })
                            .into_any_element()
                        }
                        SidebarEntry::SshGroup { ssh, tabs } => {
                            let connection_key = ssh.connection_key.clone();
                            let host_key = ssh_host_key(&connection_key);
                            let folded = folded_ssh_hosts.contains(&connection_key);
                            let is_active_ssh =
                                active_ssh_key.as_deref() == Some(connection_key.as_str());
                            let ssh_state = ssh_states
                                .get(&connection_key)
                                .copied()
                                .unwrap_or(SshConnectionState::Connected);
                            let count = tabs.len();
                            let group_drag_item =
                                SidebarDragItem::TopLevel(SidebarTopKey::SshHost(host_key));
                            let is_group_self_dragged = drag_snapshot
                                .as_ref()
                                .is_some_and(|d| d.item == group_drag_item);
                            let group_drop_flash_gen = drop_flash
                                .filter(|f| f.item == group_drag_item)
                                .map(|f| f.generation);
                            let is_group_child_dragging = matches!(
                                drag_snapshot.as_ref().map(|d| d.item),
                                Some(SidebarDragItem::SshTerminal { host_key: hk, .. })
                                    if hk == host_key
                            );
                            let group_target_slot = if is_group_child_dragging {
                                drag_snapshot.as_ref().and_then(|d| d.target_slot)
                            } else {
                                None
                            };
                            let group_indicator_y = if is_group_child_dragging {
                                drag_snapshot.as_ref().and_then(|d| d.last_indicator_y)
                            } else {
                                None
                            };
                            let group_payload = SidebarDragPayload {
                                item: group_drag_item,
                                label: ssh.alias.clone().into(),
                                subtitle: None,
                                agent: None,
                                group_count: Some(count),
                                is_ssh: true,
                            };
                            let shell_for_group_drag = cx.entity().downgrade();
                            let layout_cache_group = Rc::clone(&self.sidebar_layout_cache);

                            let group_status = folded
                                .then(|| {
                                    TerminalStatus::most_urgent(
                                        tabs.iter().filter_map(|t| t.status),
                                    )
                                })
                                .flatten();
                            let group_name: gpui_kit::SharedString =
                                format!("sidebar-ssh-group-{host_key}").into();
                            let model_fold = self.model.clone();
                            let model_ctx_close_all = self.model.clone();
                            let shell_new = cx.entity().downgrade();
                            let shell_reconn = cx.entity().downgrade();
                            let shell_ctx_new = cx.entity().downgrade();
                            let shell_ctx_conn = cx.entity().downgrade();
                            let shell_ctx_edit = cx.entity().downgrade();
                            let key_fold = connection_key.clone();
                            let key_new = connection_key.clone();
                            let key_reconn = connection_key.clone();
                            let key_ctx_new = connection_key.clone();
                            let key_ctx_conn = connection_key.clone();
                            let key_ctx_close = connection_key;

                            let child_count = tabs.len();
                            let child_rows: Vec<gpui_kit::AnyElement> = if folded {
                                Vec::new()
                            } else {
                                tabs.iter()
                                    .enumerate()
                                    .map(|(child_ix, tab)| {
                                        let row = self
                                            .render_terminal_row(
                                                tab,
                                                None,
                                                true,
                                                None,
                                                window,
                                                cx,
                                            )
                                            .into_any_element();
                                        wrap_parting_slot(
                                            "sidebar-ssh-tab-mt",
                                            "sidebar-ssh-tab-mb",
                                            u64::from(tab.id),
                                            child_ix,
                                            child_count,
                                            group_target_slot,
                                            is_group_child_dragging,
                                            row,
                                        )
                                    })
                                    .collect()
                            };

                            let group_focus_handle = self
                                .sidebar_row_focus_handles
                                .get(&SidebarFocusItem::SshGroup(host_key));
                            let is_menu_row =
                                self.sidebar_menu_row.is_open_for(&SidebarFocusItem::SshGroup(host_key));
                            let is_group_focused = oxide_ui::widgets::is_keyboard_focus_visible(cx)
                                && self.sidebar_keyboard_focus_visible
                                && group_focus_handle.is_some_and(|fh| fh.is_focused(window));
                            let group_new_fh = self.ssh_group_new_focus_handles.get(&host_key);
                            let is_group_new_focused = oxide_ui::widgets::is_keyboard_focus_visible(cx)
                                && group_new_fh.is_some_and(|fh| fh.is_focused(window));
                            let group_bounds_cache = Rc::clone(&self.sidebar_row_bounds);

                            v_flex()
                                .w_full()
                                .gap_0p5()
                                .when(is_group_self_dragged, |col| col.opacity(0.35))
                                .child(
                                    h_flex()
                                        .id(("sidebar-ssh-group", host_key))
                                        .test_support()
                                        .when_some(group_focus_handle, |el, fh| {
                                            el.track_focus(fh).tab_stop(false)
                                        })
                                        .border_1()
                                        .border_color(if is_group_focused {
                                            palette.focus_ring
                                        } else {
                                            cx.theme().transparent
                                        })
                                        .group(group_name.clone())
                                        .relative()
                                        .w_full()
                                        .px(px(8.0))
                                        .py(px(6.0))
                                        .gap(px(8.0))
                                        .items_center()
                                        .justify_between()
                                        .rounded(px(6.0))
                                        .cursor_pointer()
                                        .when(is_active_ssh, |el| {
                                            let hover = palette.tint(palette.accent, 0.20);
                                            el.bg(if is_menu_row {
                                                hover
                                            } else {
                                                palette.tint(palette.accent, 0.14)
                                            })
                                            .hover(move |s| s.bg(hover))
                                        })
                                        .when(!is_active_ssh, |el| {
                                            el.when(is_menu_row, |el| el.bg(palette.elevated))
                                                .hover(|s| s.bg(palette.elevated))
                                        })
                                        .active(|s| s.bg(palette.element_active))
                                        .on_drag(group_payload, move |drag, _, _, cx| {
                                            let _updated =
                                                shell_for_group_drag.update(cx, |shell, cx| {
                                                    shell.begin_sidebar_drag(drag, cx);
                                                });
                                            let payload = drag.clone();
                                            cx.new(|_| SidebarDragGhost::new(payload))
                                        })
                                        .on_mouse_down(
                                            MouseButton::Left,
                                            cx.listener(|this, _, _, cx| {
                                                if this.sidebar_keyboard_focus_visible {
                                                    this.sidebar_keyboard_focus_visible = false;
                                                    cx.notify();
                                                }
                                            }),
                                        )
                                        .on_click(move |_, _, cx| {
                                            model_fold.update(cx, |m, cx| {
                                                m.toggle_ssh_host_fold(&key_fold, cx);
                                            });
                                        })
                                        .context_menu(move |menu, window, cx| {
                                            OpenMenuRow::mark(
                                                &shell_ctx_new,
                                                SidebarFocusItem::SshGroup(host_key),
                                                |shell| &mut shell.sidebar_menu_row,
                                                window,
                                                cx,
                                            );
                                            let s_new = shell_ctx_new.clone();
                                            let s_conn = shell_ctx_conn.clone();
                                            let s_install = shell_ctx_edit.clone();
                                            let s_edit = shell_ctx_edit.clone();
                                            let m_close = model_ctx_close_all.clone();
                                            let k_new = key_ctx_new.clone();
                                            let k_conn = key_ctx_conn.clone();
                                            let k_install = key_ctx_conn.clone();
                                            let k_close = key_ctx_close.clone();
                                            let is_persistent = matches!(
                                                m_close.read(cx).ssh_transport_mode(&k_install),
                                                Some(oxide_core::SshTransportMode::Persistent)
                                            );
                                            let install_label = if is_persistent {
                                                "Reinstall oxide-remote"
                                            } else {
                                                "Install oxide-remote"
                                            };
                                            let is_disconnected =
                                                ssh_state == SshConnectionState::Disconnected;
                                            let is_reconnecting =
                                                ssh_state == SshConnectionState::Reconnecting;
                                            let s_detach = s_conn.clone();
                                            let k_detach = k_conn.clone();
                                            menu.item(context_menu_item(
                                                ("ctx-ssh-new", host_key),
                                                "New terminal here",
                                                Some(IconName::Plus),
                                                true,
                                                move |_, window, cx| {
                                                    let _updated = s_new.update(cx, |shell, cx| {
                                                        shell.open_ssh_terminal_on_host(
                                                            &k_new, window, cx,
                                                        );
                                                    });
                                                },
                                            ))
                                            .when(is_disconnected, |m3| {
                                                let s = s_conn.clone();
                                                let k = k_conn.clone();
                                                m3.item(context_menu_item(
                                                    ("ctx-ssh-conn", host_key),
                                                    "Reconnect",
                                                    None,
                                                    true,
                                                    move |_, window, cx| {
                                                        let _updated = s.update(cx, |shell, cx| {
                                                            shell.reconnect_ssh_host(
                                                                &k, window, cx,
                                                            );
                                                        });
                                                    },
                                                ))
                                            })
                                            .when(!is_disconnected && is_persistent, |m3| {
                                                let s_sessions = s_conn.clone();
                                                let k_sessions = k_conn.clone();
                                                m3.item(context_menu_item(
                                                    ("ctx-ssh-sessions", host_key),
                                                    "Remote sessions…",
                                                    None,
                                                    !is_reconnecting,
                                                    move |_, window, cx| {
                                                        let _updated =
                                                            s_sessions.update(cx, |shell, cx| {
                                                                shell.open_remote_ssh_sessions_dialog(
                                                                    &k_sessions,
                                                                    window,
                                                                    cx,
                                                                );
                                                            });
                                                    },
                                                ))
                                                .item(context_menu_item(
                                                    ("ctx-ssh-detach", host_key),
                                                    "Detach",
                                                    None,
                                                    !is_reconnecting,
                                                    move |_, _, cx| {
                                                        let _updated =
                                                            s_detach.update(cx, |shell, cx| {
                                                                shell.disconnect_ssh_host(
                                                                    &k_detach, cx,
                                                                );
                                                            });
                                                    },
                                                ))
                                            })
                                            .when(!is_disconnected, |m3| {
                                                let s = s_conn.clone();
                                                let k = k_conn.clone();
                                                m3.item(context_menu_item(
                                                    ("ctx-ssh-conn", host_key),
                                                    "Disconnect",
                                                    None,
                                                    !is_reconnecting,
                                                    move |_, _, cx| {
                                                        let _updated = s.update(cx, |shell, cx| {
                                                            shell.disconnect_ssh_host_full(&k, cx);
                                                        });
                                                    },
                                                ))
                                            })
                                            .item(context_menu_item(
                                                ("ctx-ssh-install-remote", host_key),
                                                install_label,
                                                None,
                                                !is_reconnecting,
                                                move |_, window, cx| {
                                                    let _updated =
                                                        s_install.update(cx, |shell, cx| {
                                                            shell.install_oxide_remote_on_host(
                                                                &k_install, window, cx,
                                                            );
                                                        });
                                                },
                                            ))
                                            .item(context_menu_item(
                                                ("ctx-ssh-edit", host_key),
                                                "Edit host",
                                                None,
                                                true,
                                                move |_, window, cx| {
                                                    let _updated =
                                                        s_edit.update(cx, |shell, cx| {
                                                            shell.open_ssh_hosts(window, cx);
                                                        });
                                                },
                                            ))
                                            .separator()
                                            .item(context_menu_item(
                                                ("ctx-ssh-close-all", host_key),
                                                "Close all terminals",
                                                Some(IconName::Close),
                                                true,
                                                move |_, window, cx| {
                                                    m_close.update(cx, |m, cx| {
                                                        m.request_close_ssh_terminals(
                                                            &k_close, window, cx,
                                                        );
                                                    });
                                                },
                                            ))
                                        })
                                        .occlude(true)
                                        .when(is_active_ssh, |el| {
                                            el.child(
                                                div()
                                                    .absolute()
                                                    .left_0()
                                                    .top(px(6.0))
                                                    .bottom(px(6.0))
                                                    .w(px(3.0))
                                                    .rounded_r(px(2.0))
                                                    .bg(palette.accent),
                                            )
                                        })
                                        .child(
                                            h_flex()
                                                .flex_1()
                                                .min_w_0()
                                                .gap(px(8.0))
                                                .items_center()
                                                .child(
                                                    Icon::new(LucideIcon::Server)
                                                        .size(px(16.0))
                                                        .flex_shrink_0()
                                                        .text_color(if is_active_ssh {
                                                            palette.text_accent
                                                        } else if folded {
                                                            palette.text_disabled
                                                        } else {
                                                            palette.text_bright
                                                        }),
                                                )
                                                .child(
                                                    div()
                                                        .flex_1()
                                                        .min_w_0()
                                                        .truncate()
                                                        .text_size(px(14.0))
                                                        .line_height(px(20.0))
                                                        .font_semibold()
                                                        .text_color(if is_active_ssh {
                                                            palette.text_bright
                                                        } else {
                                                            palette.text_muted
                                                        })
                                                        .child(ssh.alias),
                                                )
                                                .child(match ssh_state {
                                                    SshConnectionState::Connected => {
                                                        let mode = self
                                                            .model
                                                            .read(cx)
                                                            .ssh_transport_mode(&key_reconn);
                                                        let is_fallback = matches!(
                                                            mode,
                                                            Some(oxide_core::SshTransportMode::DirectFallback { .. })
                                                        );
                                                        let is_persistent = matches!(
                                                            mode,
                                                            Some(oxide_core::SshTransportMode::Persistent)
                                                        );
                                                        h_flex()
                                                            .gap_1()
                                                            .items_center()
                                                            .child(
                                                                div()
                                                                    .id((
                                                                        "ssh-state-connected",
                                                                        host_key,
                                                                    ))
                                                                    .test_support()
                                                                    .size(px(6.0))
                                                                    .flex_shrink_0()
                                                                    .rounded_full()
                                                                    .bg(palette.success),
                                                            )
                                                            .when(is_persistent, |row| {
                                                                row.child(
                                                                    div()
                                                                        .id((
                                                                            "ssh-state-persistent",
                                                                            host_key,
                                                                        ))
                                                                        .test_support()
                                                                        .flex_shrink_0()
                                                                        .px(px(4.0))
                                                                        .py(px(1.0))
                                                                        .rounded(px(4.0))
                                                                        .bg(palette.tint(
                                                                            palette.success,
                                                                            0.14,
                                                                        ))
                                                                        .text_size(px(9.0))
                                                                        .text_color(
                                                                            palette.success,
                                                                        )
                                                                        .child("Remote"),
                                                                )
                                                            })
                                                            .when(is_fallback, |row| {
                                                                row.child(
                                                                    div()
                                                                        .id((
                                                                            "ssh-state-fallback",
                                                                            host_key,
                                                                        ))
                                                                        .test_support()
                                                                        .flex_shrink_0()
                                                                        .px(px(4.0))
                                                                        .py(px(1.0))
                                                                        .rounded(px(4.0))
                                                                        .bg(palette.tint(
                                                                            palette.text_muted,
                                                                            0.14,
                                                                        ))
                                                                        .text_size(px(9.0))
                                                                        .text_color(
                                                                            palette.text_muted,
                                                                        )
                                                                        .child("SSHv2"),
                                                                )
                                                            })
                                                            .into_any_element()
                                                    }
                                                    SshConnectionState::Reconnecting => div()
                                                        .id(("ssh-state-reconnecting", host_key))
                                                        .test_support()
                                                        .flex_shrink_0()
                                                        .px(px(5.0))
                                                        .py(px(1.0))
                                                        .rounded(px(4.0))
                                                        .bg(palette.tint(palette.accent, 0.16))
                                                        .text_size(px(10.0))
                                                        .text_color(palette.text_accent)
                                                        .child("Reconnecting")
                                                        .into_any_element(),
                                                    SshConnectionState::Disconnected => div()
                                                        .id(("ssh-state-disconnected", host_key))
                                                        .test_support()
                                                        .flex_shrink_0()
                                                        .px(px(5.0))
                                                        .py(px(1.0))
                                                        .rounded(px(4.0))
                                                        .bg(palette.tint(palette.warning, 0.16))
                                                        .text_size(px(10.0))
                                                        .text_color(palette.warning)
                                                        .cursor_pointer()
                                                        .on_mouse_down(
                                                            MouseButton::Left,
                                                            |_, _, cx| cx.stop_propagation(),
                                                        )
                                                        .on_click(move |_, window, cx| {
                                                            cx.stop_propagation();
                                                            let _updated = shell_reconn.update(
                                                                cx,
                                                                |shell, cx| {
                                                                    shell.reconnect_ssh_host(
                                                                        &key_reconn,
                                                                        window,
                                                                        cx,
                                                                    );
                                                                },
                                                            );
                                                        })
                                                        .child("Reconnect")
                                                        .into_any_element(),
                                                }),
                                        )
                                        .child(
                                            h_flex()
                                                .gap_1()
                                                .items_center()
                                                .when_some(group_status, |row, status| {
                                                    row.child(status_mark(
                                                        status,
                                                        host_key as u32,
                                                        &palette,
                                                    ))
                                                })
                                                .when(folded, |row| {
                                                    row.child(
                                                        div()
                                                            .id(("ssh-group-count", host_key))
                                                            .test_support()
                                                            .text_size(px(11.0))
                                                            .text_color(palette.text_disabled)
                                                            .group_hover(group_name.clone(), |s| {
                                                                s.opacity(0.0)
                                                            })
                                                            .child(format!("{count}")),
                                                    )
                                                })
                                                .child(
                                                    div()
                                                        .opacity(if is_group_new_focused {
                                                            1.0
                                                        } else {
                                                            0.0
                                                        })
                                                        .group_hover(group_name, |s| s.opacity(1.0))
                                                        .child(
                                                            Button::new(("ssh-group-new", host_key))
                                                                .when_some(
                                                                    group_new_fh,
                                                                    |b, fh| b.track_focus(fh),
                                                                )
                                                                .ghost()
                                                                .xsmall()
                                                                .icon(IconName::Plus)
                                                                .tooltip("New terminal")
                                                                .on_click(move |_, window, cx| {
                                                                    cx.stop_propagation();
                                                                    let _updated = shell_new.update(
                                                                        cx,
                                                                        |shell, cx| {
                                                                            shell.open_ssh_terminal_on_host(
                                                                                &key_new, window, cx,
                                                                            );
                                                                        },
                                                                    );
                                                                }),
                                                        ),
                                                ),
                                        )
                                        .when_some(group_drop_flash_gen, |header, gen_id| {
                                            header.child(render_drop_flash(gen_id, &palette))
                                        })
                                        .child(
                                            canvas(
                                                move |bounds, _, _| {
                                                    group_bounds_cache.borrow_mut().insert(
                                                        SidebarFocusItem::SshGroup(host_key),
                                                        bounds,
                                                    );
                                                },
                                                |_, _, _, _| {},
                                            )
                                            .absolute()
                                            .inset_0(),
                                        ),
                                )
                                .when(!child_rows.is_empty(), |col| {
                                    col.child(
                                        div()
                                            .relative()
                                            .ml(px(14.0))
                                            .my(px(2.0))
                                            .pl(px(8.0))
                                            .border_l_1()
                                            .border_color(if is_group_child_dragging {
                                                palette.accent.opacity(0.65)
                                            } else {
                                                palette.element_border
                                            })
                                            .on_drag_move::<SidebarDragPayload>(cx.listener(
                                                move |this,
                                                      ev: &gpui_kit::DragMoveEvent<
                                                    SidebarDragPayload,
                                                >,
                                                      _,
                                                      cx| {
                                                    this.update_sidebar_drag_ssh_group(
                                                        host_key,
                                                        ev.bounds,
                                                        ev.event.position,
                                                        cx,
                                                    );
                                                },
                                            ))
                                            .child(
                                                v_flex()
                                                    .w_full()
                                                    .gap_0p5()
                                                    .on_children_prepainted(move |bounds, _, _| {
                                                        if !is_any_drag {
                                                            layout_cache_group
                                                                .borrow_mut()
                                                                .ssh_group_spans
                                                                .insert(
                                                                    host_key,
                                                                    spans_from_bounds(&bounds),
                                                                );
                                                        }
                                                    })
                                                    .children(child_rows),
                                            )
                                            .when(is_group_child_dragging, |wrap| {
                                                wrap.when_some(group_indicator_y, |w, y| {
                                                    w.child(render_drop_indicator(
                                                        host_key.wrapping_add(1),
                                                        y,
                                                        group_target_slot.is_some(),
                                                        &palette,
                                                    ))
                                                })
                                            }),
                                    )
                                })
                                .into_any_element()
                        }
                    };
                    wrap_parting_slot(
                        "sidebar-top-mt",
                        "sidebar-top-mb",
                        top_key.element_key(),
                        entry_ix,
                        entry_count,
                        top_target_slot,
                        is_top_dragging,
                        entry_el,
                    )
                })
                .collect()
        };
        let layout_cache_top = Rc::clone(&self.sidebar_layout_cache);

        v_flex()
            .id("workspace-sidebar")
            .test_support()
            .relative()
            .w(px(width))
            .h_full()
            .flex_shrink_0()
            .bg(cx.theme().sidebar)
            .text_color(cx.theme().sidebar_foreground)
            .child(
                v_flex()
                    .w_full()
                    .flex_1()
                    .min_h_0()
                    .on_drag_move::<DragSidebarFiles>(move |ev, _, cx| {
                        let top: f32 = ev.bounds.top().into();
                        let height: f32 = ev.bounds.size.height.into();
                        if height <= 0.0 {
                            return;
                        }
                        let y: f32 = ev.event.position.y.into();
                        let fraction =
                            ((top + height - y) / height).max(FILES_COLLAPSED_HEIGHT / height);
                        model_for_files_drag
                            .update(cx, |m, cx| m.set_files_fraction(Some(fraction), cx));
                    })
                    .child(
                        v_flex()
                            .id("sidebar-terminals")
                            .test_support()
                            .track_focus(&self.terminals_focus_handle)
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| {
                                    this.sidebar_mouse_clicked = true;
                                    if this.sidebar_keyboard_focus_visible {
                                        this.sidebar_keyboard_focus_visible = false;
                                        cx.notify();
                                    }
                                }),
                            )
                            .on_key_down(cx.listener(Self::on_terminals_view_key_down))
                            .w_full()
                            .flex_1()
                            .min_h(px(SIDEBAR_PANE_MIN_HEIGHT))
                            .child(
                                div()
                                    .id("sidebar-new-terminal")
                                    .test_support()
                                    .w_full()
                                    .p_3()
                                    .child(
                                        Button::new("sidebar-new-terminal-btn")
                                            .outline()
                                            .w_full()
                                            .h(px(32.0))
                                            .text_size(px(14.0))
                                            .font_medium()
                                            .icon(IconName::Plus)
                                            .label("New terminal")
                                            .tooltip(new_tip)
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.open_new_terminal_picker(window, cx);
                                            })),
                                    ),
                            )
                            .child(if sidebar_items.is_empty() {
                                v_flex()
                                    .flex_1()
                                    .min_h_0()
                                    .px_5()
                                    .py_6()
                                    .gap_2()
                                    .items_start()
                                    .child(
                                        Icon::new(IconName::SquareTerminal)
                                            .size_5()
                                            .text_color(palette.text_disabled),
                                    )
                                    .child(
                                        div()
                                            .text_sm()
                                            .font_semibold()
                                            .text_color(cx.theme().foreground)
                                            .child("No terminals"),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(cx.theme().muted_foreground)
                                            .child("Open one with New terminal."),
                                    )
                                    .into_any_element()
                            } else {
                                div()
                            .relative()
                            .flex_1()
                            .min_h_0()
                            .w_full()
                            .child(
                                v_flex()
                                    .id("sidebar-terminals-list")
                                    .test_support()
                                    .size_full()
                                    .px_2()
                                    .pb_2()
                                    .overflow_y_scroll()
                                    .track_scroll(&self.terminals_scroll_handle)
                                    .on_drag_move::<SidebarDragPayload>(cx.listener(
                                        |this,
                                         ev: &gpui_kit::DragMoveEvent<SidebarDragPayload>,
                                         _,
                                         cx| {
                                            this.update_sidebar_drag_viewport(
                                                ev.bounds,
                                                ev.event.position,
                                                cx,
                                            );
                                        },
                                    ))
                                    .on_drop::<SidebarDragPayload>(cx.listener(
                                        |this, drag, _, cx| {
                                            this.commit_sidebar_drag(drag, cx);
                                        },
                                    ))
                                    .child(
                                        div()
                                            .relative()
                                            .w_full()
                                            .on_drag_move::<SidebarDragPayload>(cx.listener(
                                                |this,
                                                 ev: &gpui_kit::DragMoveEvent<SidebarDragPayload>,
                                                 _,
                                                 cx| {
                                                    this.update_sidebar_drag_top_level(
                                                        ev.bounds,
                                                        ev.event.position,
                                                        cx,
                                                    );
                                                },
                                            ))
                                            .child(
                                                v_flex()
                                                    .w_full()
                                                    .gap_0p5()
                                                    .on_children_prepainted(move |bounds, _, _| {
                                                        if !is_any_drag {
                                                            layout_cache_top
                                                                .borrow_mut()
                                                                .top_spans =
                                                                spans_from_bounds(&bounds);
                                                        }
                                                    })
                                                    .children(sidebar_items),
                                            )
                                            .when(is_top_dragging, |wrap| {
                                                wrap.when_some(top_indicator_y, |w, y| {
                                                    w.child(render_drop_indicator(
                                                        0,
                                                        y,
                                                        top_target_slot.is_some(),
                                                        &palette,
                                                    ))
                                                })
                                            }),
                                    ),
                            )
                            .child(gpui_kit::component::scroll::Scrollbar::vertical(
                                &self.terminals_scroll_handle,
                            ))
                            .into_any_element()
                            }),
                    )
                    .child(
                        div()
                            .id("sidebar-files")
                            .test_support()
                            .relative()
                            .w_full()
                            .flex_shrink_0()
                            .when(files_collapsed, |el| {
                                el.h(px(FILES_COLLAPSED_HEIGHT))
                                    .min_h(px(FILES_COLLAPSED_HEIGHT))
                            })
                            .when(!files_collapsed, |el| {
                                el.h(relative(files_fraction))
                                    .min_h(px(FILES_COLLAPSED_HEIGHT))
                            })
                            .border_t_1()
                            .border_color(palette.border)
                            // The Files view is a sheet resting on the Terminals list: a hair
                            // darker than the list, with an upward shadow, square corners.
                            .bg(cx.theme().sidebar.blend(gpui_kit::black().opacity(
                                if palette.is_dark {
                                    FILES_SHEET_TINT.0
                                } else {
                                    FILES_SHEET_TINT.1
                                },
                            )))
                            .shadow(vec![gpui_kit::BoxShadow {
                                color: gpui_kit::black().opacity(if palette.is_dark {
                                    FILES_SHEET_SHADOW.0
                                } else {
                                    FILES_SHEET_SHADOW.1
                                }),
                                offset: gpui_kit::point(px(0.0), px(-1.0)),
                                blur_radius: px(6.0),
                                spread_radius: px(0.0),
                                inset: false,
                            }])
                            .child(
                                self.files_view
                                    .clone()
                                    .cached(StyleRefinement::default().size_full()),
                            )
                            .child(
                                resize_handle("sidebar-files-resize-handle", Axis::Vertical)
                                    .inside(HandleEdge::Leading)
                                    .on_drag(DragSidebarFiles, |drag, _, _, cx| {
                                        cx.new(|_| drag.clone())
                                    })
                                    .on_double_click(move |_, _, cx| {
                                        model_for_files_reset
                                            .update(cx, |m, cx| m.toggle_files_snap(cx));
                                    }),
                            ),
                    ),
            )
            .when(oxide_ui::preferences::footer_shown(cx), |sidebar| {
                sidebar.child(self.footer.clone())
            })
            .child(
                resize_handle("sidebar-resize-handle", Axis::Horizontal)
                    .inside(HandleEdge::Trailing)
                    .on_drag(DragSidebar, |drag, _, _, cx| cx.new(|_| drag.clone()))
                    .on_double_click(move |_, _, cx| {
                        model_for_reset.update(cx, |m, cx| m.set_sidebar_width(None, cx));
                    }),
            )
    }
}
