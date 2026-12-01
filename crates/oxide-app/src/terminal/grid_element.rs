//! Custom low-level GPUI [`Element`] for GPU-accelerated `vt100::Screen` terminal rendering.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use gpui_kit::{
    App, Bounds, CursorStyle, Element, ElementId, Font, FontStyle, FontWeight, GlobalElementId,
    Hitbox, HitboxBehavior, Hsla, InspectorElementId, LayoutId, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, Pixels, Rgba, ScrollEvent, ShapedLine, SharedString, Size, Style,
    TextAlign, TextRun, UnderlineStyle, Window, fill, point, px, rgb, size,
};
use oxide_core::diag;

use crate::theme::OxideTheme;

pub type TerminalResizeCallback = Rc<dyn Fn(u16, u16, &mut App)>;
pub type TerminalSelectionCallback = Rc<dyn Fn(Option<((u16, u16), (u16, u16))>, &mut App)>;
/// A wheel turn over the grid: lines (positive scrolls up, fractional on trackpads) and the cell under the pointer.
pub type TerminalScrollCallback = Rc<dyn Fn(f32, u16, u16, &mut App)>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GridCellPoint {
    pub row: u16,
    pub col: u16,
}

/// Cached shaped terminal rows so 120Hz scrolling of static blocks skips cell scanning and text shaping.
#[derive(Default)]
pub struct TerminalLineCache {
    font_key: Option<(SharedString, Pixels, FontWeight)>,
    selection: Option<((u16, u16), (u16, u16))>,
    failed: bool,
    soften_default_fg: bool,
    is_dark: bool,
    cursor: Option<(u16, u16)>,
    rows: HashMap<u16, CachedTerminalRow>,
}

struct CachedTerminalRow {
    bg_cells: Vec<(u16, Hsla)>,
    shaped: Option<Rc<ShapedLine>>,
}

impl TerminalLineCache {
    pub fn clear(&mut self) {
        self.rows.clear();
    }
}

pub type LineShapeCache = Rc<RefCell<TerminalLineCache>>;

/// Renders a `vt100::Screen` snapshot directly via GPUI quads and shaped text runs.
type DragAnchorState = Rc<Cell<Option<(u16, u16)>>>;

pub struct TerminalGridElement {
    id: ElementId,
    screen: Rc<vt100::Screen>,
    soften_default_fg: bool,
    failed: bool,
    show_cursor: bool,
    fill_height: bool,
    measure_only: bool,
    content_rows: Option<u16>,
    selection: Option<((u16, u16), (u16, u16))>,
    drag_anchor: Option<DragAnchorState>,
    line_cache: Option<LineShapeCache>,
    on_resize: Option<TerminalResizeCallback>,
    on_selection: Option<TerminalSelectionCallback>,
    on_scroll: Option<TerminalScrollCallback>,
}

impl TerminalGridElement {
    /// `screen` is a shared snapshot, so a render does not copy every screen and its scrollback.
    pub fn new(id: impl Into<ElementId>, screen: Rc<vt100::Screen>) -> Self {
        Self {
            id: id.into(),
            screen,
            soften_default_fg: false,
            failed: false,
            show_cursor: false,
            fill_height: false,
            measure_only: false,
            content_rows: None,
            selection: None,
            drag_anchor: None,
            line_cache: None,
            on_resize: None,
            on_selection: None,
            on_scroll: None,
        }
    }

    pub fn line_cache(mut self, cache: LineShapeCache) -> Self {
        self.line_cache = Some(cache);
        self
    }

    pub fn on_scroll(mut self, cb: impl Fn(f32, u16, u16, &mut App) + 'static) -> Self {
        self.on_scroll = Some(Rc::new(cb));
        self
    }

    pub fn drag_anchor(mut self, anchor: Rc<Cell<Option<(u16, u16)>>>) -> Self {
        self.drag_anchor = Some(anchor);
        self
    }

    pub fn soften_default_fg(mut self, soften: bool) -> Self {
        self.soften_default_fg = soften;
        self
    }

    pub fn failed(mut self, failed: bool) -> Self {
        self.failed = failed;
        self
    }

    pub fn show_cursor(mut self, show: bool) -> Self {
        self.show_cursor = show;
        self
    }

    /// Lays out and reports its size in cells through `on_resize`, drawing nothing.
    pub fn measure_only(mut self, measure: bool) -> Self {
        self.measure_only = measure;
        self
    }

    /// The screen's content rows when the caller already counted them, saving a scan per frame.
    pub fn content_rows(mut self, rows: u16) -> Self {
        self.content_rows = Some(rows);
        self
    }

    pub fn fill_height(mut self, fill: bool) -> Self {
        self.fill_height = fill;
        self
    }

    pub fn selection(mut self, selection: Option<((u16, u16), (u16, u16))>) -> Self {
        self.selection = selection;
        self
    }

    pub fn on_resize(mut self, cb: impl Fn(u16, u16, &mut App) + 'static) -> Self {
        self.on_resize = Some(Rc::new(cb));
        self
    }

    pub fn on_selection(
        mut self,
        cb: impl Fn(Option<((u16, u16), (u16, u16))>, &mut App) + 'static,
    ) -> Self {
        self.on_selection = Some(Rc::new(cb));
        self
    }
}

pub struct GridLayoutState {
    cell_width: Pixels,
    line_height: Pixels,
    font_family: SharedString,
    font_size: Pixels,
    font_weight: FontWeight,
    /// Rows with content, counted once per frame.
    content_rows: u16,
}

pub struct GridPrepaintState {
    hitbox: Hitbox,
}

fn weight_from_u16(weight: u16) -> FontWeight {
    match weight {
        100 => FontWeight::THIN,
        200 => FontWeight::EXTRA_LIGHT,
        300 => FontWeight::LIGHT,
        400 => FontWeight::NORMAL,
        500 => FontWeight::MEDIUM,
        600 => FontWeight::SEMIBOLD,
        700 => FontWeight::BOLD,
        800 => FontWeight::EXTRA_BOLD,
        _ => FontWeight::BLACK,
    }
}

fn xterm_256_color(index: u8, ansi: &[Hsla; 16]) -> Hsla {
    if index < 16 {
        return ansi[index as usize];
    }
    if index < 232 {
        let idx = index - 16;
        let r = idx / 36;
        let g = (idx % 36) / 6;
        let b = idx % 6;
        let to_u8 = |v: u8| if v == 0 { 0u32 } else { 55 + u32::from(v) * 40 };
        return rgb((to_u8(r) << 16) | (to_u8(g) << 8) | to_u8(b)).into();
    }
    let gray = 8 + u32::from(index - 232) * 10;
    rgb((gray << 16) | (gray << 8) | gray).into()
}

fn resolve_vt_color(color: vt100::Color, default_color: Hsla, ansi: &[Hsla; 16]) -> Hsla {
    match color {
        vt100::Color::Default => default_color,
        vt100::Color::Idx(idx) => xterm_256_color(idx, ansi),
        vt100::Color::Rgb(r, g, b) => {
            rgb((u32::from(r) << 16) | (u32::from(g) << 8) | u32::from(b)).into()
        }
    }
}

fn cell_in_selection(row: u16, col: u16, selection: Option<((u16, u16), (u16, u16))>) -> bool {
    let Some((a, b)) = selection else {
        return false;
    };
    let (start, end) = if a <= b { (a, b) } else { (b, a) };
    (row, col) >= start && (row, col) <= end
}

/// Rows up to the last one with content; at least one.
pub fn content_row_count(screen: &vt100::Screen) -> u16 {
    let (rows, cols) = screen.size();
    let rows = rows.get();
    let cols = cols.get();
    let mut last_non_empty = 0u16;
    for r in 0..rows {
        let mut has_content = false;
        for c in 0..cols {
            if let Some(cell) = screen.cell(r, c)
                && (cell.has_contents() || cell.bgcolor() != vt100::Color::Default)
            {
                has_content = true;
                break;
            }
        }
        if has_content {
            last_non_empty = r + 1;
        }
    }
    last_non_empty.max(1)
}

impl Element for TerminalGridElement {
    type RequestLayoutState = GridLayoutState;
    type PrepaintState = GridPrepaintState;

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let theme = OxideTheme::read(cx);
        let style_spec = theme
            .appearance
            .font_style(crate::theme::FontRole::Terminal);
        let font_family: SharedString = theme
            .appearance
            .font_family(crate::theme::FontRole::Terminal)
            .to_string()
            .into();
        let font_size = px(f32::from(style_spec.size));
        let font_weight = weight_from_u16(style_spec.weight);
        let line_height = px((f32::from(style_spec.size) * 1.4).round());

        thread_local! {
            static CELL_WIDTH_CACHE: RefCell<HashMap<(SharedString, u32, FontWeight), Pixels>> =
                RefCell::new(HashMap::new());
        }
        let size_bits = f32::from(font_size).to_bits();
        let cached_width = CELL_WIDTH_CACHE.with(|cache| {
            cache
                .borrow()
                .get(&(font_family.clone(), size_bits, font_weight))
                .copied()
        });
        let cell_width = if let Some(width) = cached_width {
            width
        } else {
            let measure_run = TextRun {
                len: 1,
                font: Font {
                    family: font_family.clone(),
                    features: Default::default(),
                    fallbacks: None,
                    weight: font_weight,
                    style: FontStyle::Normal,
                },
                color: theme.palette.terminal_fg,
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            let shaped =
                window
                    .text_system()
                    .shape_line("M".into(), font_size, &[measure_run], None);
            let width = if shaped.width > px(1.) {
                shaped.width
            } else {
                px(f32::from(style_spec.size) * 0.6)
            };
            CELL_WIDTH_CACHE.with(|cache| {
                let mut map = cache.borrow_mut();
                if map.len() > 32 {
                    map.clear();
                }
                map.insert((font_family.clone(), size_bits, font_weight), width);
            });
            width
        };

        let content_rows = if self.fill_height {
            0
        } else {
            self.content_rows
                .unwrap_or_else(|| content_row_count(&self.screen))
        };
        let layout_style = if self.fill_height {
            Style {
                size: Size {
                    width: gpui_kit::relative(1.0).into(),
                    height: gpui_kit::relative(1.0).into(),
                },
                ..Default::default()
            }
        } else {
            let rows = content_rows;
            Style {
                size: Size {
                    width: gpui_kit::relative(1.0).into(),
                    height: (line_height * f32::from(rows)).into(),
                },
                ..Default::default()
            }
        };

        let layout_id = window.request_layout(layout_style, vec![], cx);
        (
            layout_id,
            GridLayoutState {
                cell_width,
                line_height,
                font_family,
                font_size,
                font_weight,
                content_rows,
            },
        )
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);

        if let Some(on_resize) = &self.on_resize
            && bounds.size.width > px(8.)
            && bounds.size.height > px(8.)
        {
            let cols = (bounds.size.width / layout.cell_width).floor().max(20.0) as u16;
            let rows = (bounds.size.height / layout.line_height).floor().max(4.0) as u16;
            let (cur_rows, cur_cols) = self.screen.size();
            if rows != cur_rows.get() || cols != cur_cols.get() {
                let on_resize = Rc::clone(on_resize);
                window.defer(cx, move |_, cx| {
                    on_resize(rows, cols, cx);
                });
            }
        }

        GridPrepaintState { hitbox }
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        layout: &mut Self::RequestLayoutState,
        paint_state: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        if self.measure_only {
            return;
        }
        let palette = OxideTheme::read(cx).palette;
        let bg_default = if self.failed {
            palette.terminal_failed_bg
        } else {
            palette.terminal_bg
        };
        let fg_default = if self.soften_default_fg {
            palette.terminal_soft_fg
        } else {
            palette.terminal_fg
        };

        window.paint_quad(fill(bounds, bg_default));

        let (screen_rows, screen_cols) = self.screen.size();
        let max_rows = if self.fill_height {
            screen_rows.get()
        } else {
            layout.content_rows.min(screen_rows.get())
        };
        let cols = screen_cols.get();
        let (cursor_row, cursor_col) = self.screen.cursor_position();

        // Only the rows the scroll area shows: a long output off screen costs nothing per frame.
        let visible = window.content_mask().bounds;
        let active_cursor =
            (self.show_cursor && !self.screen.hide_cursor()).then_some((cursor_row, cursor_col));
        let font_key = (
            layout.font_family.clone(),
            layout.font_size,
            layout.font_weight,
        );
        if let Some(cache) = &self.line_cache {
            let mut guard = cache.borrow_mut();
            if guard.font_key.as_ref() != Some(&font_key)
                || guard.selection != self.selection
                || guard.failed != self.failed
                || guard.soften_default_fg != self.soften_default_fg
                || guard.is_dark != palette.is_dark
                || guard.cursor != active_cursor
            {
                guard.rows.clear();
                guard.font_key = Some(font_key);
                guard.selection = self.selection;
                guard.failed = self.failed;
                guard.soften_default_fg = self.soften_default_fg;
                guard.is_dark = palette.is_dark;
                guard.cursor = active_cursor;
            }
        }

        for row in 0..max_rows {
            let y = bounds.origin.y + layout.line_height * f32::from(row);
            if y >= bounds.bottom() || y >= visible.bottom() {
                break;
            }
            if y + layout.line_height <= visible.top() {
                continue;
            }

            if let Some(cache) = &self.line_cache
                && let Some(cached) = cache.borrow().rows.get(&row)
            {
                for &(col, bg) in &cached.bg_cells {
                    let x = bounds.origin.x + layout.cell_width * f32::from(col);
                    let cell_bounds =
                        Bounds::new(point(x, y), size(layout.cell_width, layout.line_height));
                    window.paint_quad(fill(cell_bounds, bg));
                }
                if let Some(shaped) = &cached.shaped {
                    diag::best_effort(
                        "paint terminal line",
                        shaped.paint(
                            point(bounds.origin.x, y),
                            layout.line_height,
                            TextAlign::Left,
                            None,
                            window,
                            cx,
                        ),
                    );
                }
                continue;
            }

            let mut line_text = String::new();
            let mut runs: Vec<TextRun> = Vec::new();
            let mut bg_cells: Vec<(u16, Hsla)> = Vec::new();

            for col in 0..cols {
                let x = bounds.origin.x + layout.cell_width * f32::from(col);
                let selected = cell_in_selection(row, col, self.selection);
                let is_cursor = active_cursor == Some((row, col));

                let cell = self.screen.cell(row, col);
                let (ch_str, mut fg, mut bg, bold, dim, italic, underline, inverse, wide_cont) =
                    match cell {
                        Some(c) => (
                            if c.has_contents() { c.contents() } else { " " },
                            resolve_vt_color(c.fgcolor(), fg_default, &palette.terminal_ansi),
                            resolve_vt_color(c.bgcolor(), bg_default, &palette.terminal_ansi),
                            c.bold(),
                            c.dim(),
                            c.italic(),
                            c.underline(),
                            c.inverse(),
                            c.is_wide_continuation(),
                        ),
                        None => (
                            " ", fg_default, bg_default, false, false, false, false, false, false,
                        ),
                    };

                if inverse {
                    std::mem::swap(&mut fg, &mut bg);
                }
                if dim {
                    let mut rgb_val: Rgba = fg.to_rgb();
                    rgb_val.a *= 0.65;
                    fg = rgb_val.into();
                }

                if selected {
                    bg = palette.terminal_selection_bg;
                }
                if bg != bg_default {
                    let cell_bounds =
                        Bounds::new(point(x, y), size(layout.cell_width, layout.line_height));
                    window.paint_quad(fill(cell_bounds, bg));
                    bg_cells.push((col, bg));
                }
                if is_cursor {
                    let cursor_bounds =
                        Bounds::new(point(x, y), size(layout.cell_width, layout.line_height));
                    window.paint_quad(fill(cursor_bounds, palette.terminal_cursor));
                    bg_cells.push((col, palette.terminal_cursor));
                    fg = bg_default;
                }

                if wide_cont {
                    continue;
                }

                let byte_len = ch_str.len();
                line_text.push_str(ch_str);
                let weight = if bold {
                    FontWeight::BOLD
                } else {
                    layout.font_weight
                };
                let style = if italic {
                    FontStyle::Italic
                } else {
                    FontStyle::Normal
                };
                let underline_style = underline.then_some(UnderlineStyle {
                    thickness: px(1.),
                    color: Some(fg),
                    wavy: false,
                });

                if let Some(last) = runs.last_mut()
                    && last.color == fg
                    && last.font.weight == weight
                    && last.font.style == style
                    && last.underline == underline_style
                {
                    last.len += byte_len;
                } else {
                    runs.push(TextRun {
                        len: byte_len,
                        font: Font {
                            family: layout.font_family.clone(),
                            features: Default::default(),
                            fallbacks: None,
                            weight,
                            style,
                        },
                        color: fg,
                        background_color: None,
                        underline: underline_style,
                        strikethrough: None,
                    });
                }
            }

            let shaped = if !line_text.trim_end().is_empty() && !runs.is_empty() {
                let shaped = Rc::new(window.text_system().shape_line(
                    line_text.into(),
                    layout.font_size,
                    &runs,
                    None,
                ));
                diag::best_effort(
                    "paint terminal line",
                    shaped.paint(
                        point(bounds.origin.x, y),
                        layout.line_height,
                        TextAlign::Left,
                        None,
                        window,
                        cx,
                    ),
                );
                Some(shaped)
            } else {
                None
            };

            if let Some(cache) = &self.line_cache {
                cache
                    .borrow_mut()
                    .rows
                    .insert(row, CachedTerminalRow { bg_cells, shaped });
            }
        }

        window.set_cursor_style(CursorStyle::IBeam, &paint_state.hitbox);

        if let Some(on_scroll) = &self.on_scroll {
            let hitbox = paint_state.hitbox.clone();
            let cell_w = layout.cell_width;
            let line_h = layout.line_height;
            let origin = bounds.origin;
            let on_scroll = Rc::clone(on_scroll);
            window.on_mouse_event(move |event: &ScrollEvent, phase, window, cx| {
                if phase.bubble() && hitbox.is_hovered(window) {
                    let lines = event.delta.pixel_delta(line_h).y / line_h;
                    let col = ((event.position.x - origin.x) / cell_w).floor().max(0.0) as u16;
                    let row = ((event.position.y - origin.y) / line_h).floor().max(0.0) as u16;
                    on_scroll(lines, row, col, cx);
                    cx.stop_propagation();
                }
            });
        }

        if let Some(on_selection) = &self.on_selection {
            let hitbox = paint_state.hitbox.clone();
            let cell_w = layout.cell_width;
            let line_h = layout.line_height;
            let origin = bounds.origin;
            let max_col = cols.saturating_sub(1);
            let max_row = max_rows.saturating_sub(1);
            let on_sel_down = Rc::clone(on_selection);
            let drag_anchor = self
                .drag_anchor
                .clone()
                .unwrap_or_else(|| Rc::new(Cell::new(None)));
            let anchor_down = Rc::clone(&drag_anchor);
            window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
                if event.button == MouseButton::Left && hitbox.is_hovered(window) && phase.bubble()
                {
                    let col = (((event.position.x - origin.x) / cell_w).floor().max(0.0) as u16)
                        .min(max_col);
                    let row = (((event.position.y - origin.y) / line_h).floor().max(0.0) as u16)
                        .min(max_row);
                    anchor_down.set(Some((row, col)));
                    on_sel_down(None, cx);
                }
            });

            let on_sel_move = Rc::clone(on_selection);
            let anchor_move = Rc::clone(&drag_anchor);
            window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                if phase.bubble()
                    && let Some(start) = anchor_move.get()
                {
                    let col = (((event.position.x - origin.x) / cell_w).floor().max(0.0) as u16)
                        .min(max_col);
                    let row = (((event.position.y - origin.y) / line_h).floor().max(0.0) as u16)
                        .min(max_row);
                    on_sel_move(Some((start, (row, col))), cx);
                }
            });

            let anchor_up = drag_anchor;
            window.on_mouse_event(move |_: &MouseUpEvent, phase, _, _| {
                if phase.bubble() {
                    anchor_up.set(None);
                }
            });
        }
    }
}

/// Extracts selected text from a `vt100::Screen` for clipboard copy.
pub fn selected_text(screen: &vt100::Screen, selection: ((u16, u16), (u16, u16))) -> String {
    let (a, b) = selection;
    let (start, end) = if a <= b { (a, b) } else { (b, a) };
    let (_, cols) = screen.size();
    let max_col = cols.get().saturating_sub(1);
    let mut out = Vec::new();
    for r in start.0..=end.0 {
        let c_start = if r == start.0 { start.1 } else { 0 };
        let c_end = if r == end.0 { end.1 } else { max_col };
        let mut line = String::new();
        for c in c_start..=c_end {
            if let Some(cell) = screen.cell(r, c) {
                line.push_str(if cell.has_contents() {
                    cell.contents()
                } else {
                    " "
                });
            }
        }
        out.push(line.trim_end().to_string());
    }
    out.join("\n")
}
