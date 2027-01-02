//! Custom low-level GPUI [`Element`] for GPU-accelerated `vt100::Screen` terminal rendering.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use gpui_kit::{
    App, Bounds, ContentMask, CursorStyle, Element, ElementId, Font, FontFeatureTag, FontFeatures,
    FontStyle, FontWeight, GlobalElementId, Hitbox, HitboxBehavior, Hsla, InspectorElementId,
    LayoutId, Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Rgba,
    ScrollDelta, ScrollEvent, ShapedLine, SharedString, Size, Style, TextAlign, TextRun,
    UnderlineStyle, Window, fill, point, px, rgb, size,
};
use oxide_core::diag;

use super::box_drawing::{custom_cell_quads, is_custom_cell_char};
use super::cursor_motion::{Corner, swept_cells};
use super::cursor_view::{
    CursorFrame, CursorGlyph, CursorLink, CursorSeen, CursorTrack, GridContext,
};
use oxide_ui::preferences::{CursorMovement, cursor_movement};
use oxide_ui::theme::OxideTheme;

pub type TerminalResizeCallback = Rc<dyn Fn(u16, u16, &mut App)>;
pub type TerminalSelectionCallback = Rc<dyn Fn(Option<((u32, u16), (u32, u16))>, &mut App)>;
/// A wheel or trackpad scroll event over the grid with pixel delta, line height, and cell under pointer.
#[derive(Debug, Clone, Copy)]
pub struct TerminalGridScroll {
    pub delta_px: f32,
    pub line_height: f32,
    pub is_pixels: bool,
    pub row: u16,
    pub col: u16,
}
pub type TerminalScrollCallback = Rc<dyn Fn(TerminalGridScroll, &mut App)>;
pub type TerminalMouseCallback =
    Rc<dyn Fn(TerminalMouseKind, u16, u16, Modifiers, &mut Window, &mut App)>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TerminalMouseKind {
    Down(MouseButton),
    Up(MouseButton),
    Move(Option<MouseButton>),
}

#[derive(Default)]
pub struct TerminalMouseTrack {
    pub pressed: Option<MouseButton>,
    pub last_cell: Option<(u16, u16)>,
}

pub type MouseTrackState = Rc<RefCell<TerminalMouseTrack>>;

/// Cached shaped terminal rows so 120Hz scrolling of static blocks skips cell scanning and text shaping.
#[derive(Default)]
pub struct TerminalLineCache {
    font_key: Option<(SharedString, Pixels, FontWeight)>,
    selection: Option<((u32, u16), (u32, u16))>,
    failed: bool,
    soften_default_fg: bool,
    is_dark: bool,
    /// Layout, parser revision, and whether the cache was shaped from the live screen or a frozen
    /// synchronized frame. A source switch must invalidate the keyed rows even when their layout
    /// is unchanged.
    screen_layout: (u32, u16, u16, bool, u64, bool),
    rows: HashMap<u32, CachedTerminalRow>,
}

struct ShapedSpan {
    start_col: u16,
    shaped: Rc<ShapedLine>,
}

struct CachedTerminalRow {
    bg_runs: Vec<(u16, u16, Hsla)>,
    custom_cells: Vec<(u16, char, Hsla)>,
    text_spans: Vec<ShapedSpan>,
}

impl TerminalLineCache {
    pub fn clear(&mut self) {
        self.rows.clear();
    }

    /// The first shaped span of a cached row, to tell whether the row was shaped again.
    #[cfg(test)]
    pub(crate) fn first_shaped_span(&self, row: u32) -> Option<Rc<ShapedLine>> {
        let row = self.rows.get(&row)?;
        row.text_spans.first().map(|span| Rc::clone(&span.shaped))
    }

    #[cfg(test)]
    pub fn cached_row_count(&self) -> usize {
        self.rows.len()
    }
}

pub type LineShapeCache = Rc<RefCell<TerminalLineCache>>;

pub type TerminalOpenUrlCallback = Rc<dyn Fn(String, &mut Window, &mut App)>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TerminalLinkTarget {
    Url(String),
    File(String),
}

pub type TerminalLinkHintCallback =
    Rc<dyn Fn(TerminalLinkTarget, gpui_kit::Point<Pixels>, &mut Window, &mut App)>;

pub type TerminalLinkHoverCallback = Rc<dyn Fn(bool, &mut Window, &mut App)>;

/// Whether a path token read from the output names a local path that can be opened. The grid only
/// offers a file link when this says yes, so a token that merely contains a slash (`foo/bar`,
/// `feat/branch`, `10/20`, a MIME type) stays ordinary text.
pub type TerminalLocalPathCheck = Rc<dyn Fn(&str) -> bool>;

pub type TerminalMiddleClickCallback = Rc<dyn Fn(&mut Window, &mut App)>;

type DragAnchorState = Rc<Cell<Option<(u32, u16)>>>;
type DragPointState = Rc<Cell<Option<gpui_kit::Point<Pixels>>>>;
pub type TerminalDragAutoscrollCallback = Rc<dyn Fn(&mut Window, &mut App)>;

/// Viewport geometry captured during [`TerminalGridElement::paint`] so drag autoscroll can
/// convert pointer coordinates to logical cells across frames.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DragViewportGeometry {
    pub origin_x: f32,
    pub row_origin_y: f32,
    pub cell_width: f32,
    pub line_height: f32,
    pub start_row: u32,
    pub max_col: u16,
    pub max_logical_row: u32,
    pub viewport_top: f32,
    pub viewport_bottom: f32,
}

impl DragViewportGeometry {
    /// Maps a window-space pointer position to a clamped `(row, col)` cell within the visible viewport.
    pub fn cell_at_clamped(&self, pos_x: f32, pos_y: f32) -> (u32, u16) {
        let clamped_y = if self.viewport_bottom > self.viewport_top {
            pos_y.clamp(
                self.viewport_top,
                (self.viewport_bottom - 0.5).max(self.viewport_top),
            )
        } else {
            pos_y
        };
        let col =
            (((pos_x - self.origin_x) / self.cell_width).floor().max(0.0) as u16).min(self.max_col);
        let visual_row = ((clamped_y - self.row_origin_y) / self.line_height)
            .floor()
            .max(0.0) as u32;
        let row = visual_row
            .saturating_add(self.start_row)
            .min(self.max_logical_row);
        (row, col)
    }
}

/// Computes vertical autoscroll speed in `px/sec` (`< 0` = scroll up, `> 0` = scroll down, `0` = none)
/// when dragging a terminal selection near or past the top/bottom viewport edges.
pub(crate) fn selection_autoscroll_speed_px_per_sec(
    mouse_y: f32,
    down_y: Option<f32>,
    viewport_top: f32,
    viewport_bottom: f32,
    line_height: f32,
) -> f32 {
    let viewport_h = viewport_bottom - viewport_top;
    if viewport_h <= 0.0 || line_height <= 0.0 {
        return 0.0;
    }
    let edge_margin = (line_height * 1.25).min(viewport_h * 0.25).max(8.0);
    let min_speed = line_height * 6.0;
    let max_speed = line_height * 40.0;
    let overshoot_range = 120.0;

    if mouse_y < viewport_top {
        let t = ((viewport_top - mouse_y) / overshoot_range).clamp(0.0, 1.0);
        return -(min_speed + (max_speed - min_speed) * t);
    }
    if mouse_y > viewport_bottom {
        let t = ((mouse_y - viewport_bottom) / overshoot_range).clamp(0.0, 1.0);
        return min_speed + (max_speed - min_speed) * t;
    }

    let top_edge = viewport_top + edge_margin;
    if mouse_y < top_edge {
        let allow_inner = match down_y {
            Some(dy) => dy >= top_edge || mouse_y < dy - 2.0,
            None => true,
        };
        if allow_inner {
            let t = ((top_edge - mouse_y) / edge_margin).clamp(0.0, 1.0);
            return -(min_speed * (0.35 + 0.65 * t));
        }
    }

    let bottom_edge = viewport_bottom - edge_margin;
    if mouse_y > bottom_edge {
        let allow_inner = match down_y {
            Some(dy) => dy <= bottom_edge || mouse_y > dy + 2.0,
            None => true,
        };
        if allow_inner {
            let t = ((mouse_y - bottom_edge) / edge_margin).clamp(0.0, 1.0);
            return min_speed * (0.35 + 0.65 * t);
        }
    }

    0.0
}

/// Backing screen source for [`TerminalGridElement`]: either a cached snapshot or a live parser.
#[derive(Clone)]
pub enum TerminalScreenSource {
    Cached(Rc<RefCell<vt100::Screen>>),
    Live(Arc<Mutex<vt100::Parser<super::model::TerminalQueryHandler>>>),
}

impl TerminalScreenSource {
    fn with_screen<R>(&self, f: impl FnOnce(&vt100::Screen) -> R) -> R {
        match self {
            Self::Cached(screen) => f(&screen.borrow()),
            Self::Live(parser) => {
                let guard = oxide_core::LockExt::lock_recover(&**parser);
                f(super::model::visible_screen(&guard))
            }
        }
    }

    fn with_screen_mut<R>(&self, f: impl FnOnce(&mut vt100::Screen) -> R) -> R {
        match self {
            Self::Cached(screen) => f(&mut screen.borrow_mut()),
            Self::Live(parser) => {
                let mut guard = oxide_core::LockExt::lock_recover(&**parser);
                let screen = if let Some(screen) = guard.callbacks_mut().sync_screen.as_mut() {
                    screen
                } else {
                    guard.screen_mut()
                };
                f(screen)
            }
        }
    }

    /// How many times the program had erased the whole display in what is on screen.
    fn erases(&self) -> u64 {
        match self {
            Self::Cached(_) => 0,
            Self::Live(parser) => oxide_core::LockExt::lock_recover(&**parser)
                .callbacks()
                .shown_erases(),
        }
    }

    fn revision(&self) -> (u64, bool) {
        match self {
            Self::Cached(_) => (0, false),
            Self::Live(parser) => {
                let guard = oxide_core::LockExt::lock_recover(&**parser);
                let cb = guard.callbacks();
                (cb.sync_revision, cb.sync_screen.is_some())
            }
        }
    }
}

impl From<Rc<RefCell<vt100::Screen>>> for TerminalScreenSource {
    fn from(screen: Rc<RefCell<vt100::Screen>>) -> Self {
        Self::Cached(screen)
    }
}

impl From<Arc<Mutex<vt100::Parser<super::model::TerminalQueryHandler>>>> for TerminalScreenSource {
    fn from(parser: Arc<Mutex<vt100::Parser<super::model::TerminalQueryHandler>>>) -> Self {
        Self::Live(parser)
    }
}

/// Renders a `vt100::Screen` snapshot directly via GPUI quads and shaped text runs.
pub struct TerminalGridElement {
    id: ElementId,
    screen: TerminalScreenSource,
    soften_default_fg: bool,
    failed: bool,
    show_cursor: bool,
    cursor_link: Option<Rc<CursorLink>>,
    fill_height: bool,
    measure_only: bool,
    start_row: u32,
    content_rows: Option<u32>,
    scroll_offset_px: f32,
    selection: Option<((u32, u16), (u32, u16))>,
    drag_anchor: Option<DragAnchorState>,
    drag_mouse_pos: Option<DragPointState>,
    drag_down_pos: Option<DragPointState>,
    drag_geometry: Option<Rc<Cell<Option<DragViewportGeometry>>>>,
    link_hint_anchor: Option<DragAnchorState>,
    link_hover_state: Option<Rc<Cell<bool>>>,
    mouse_track: Option<MouseTrackState>,
    line_cache: Option<LineShapeCache>,
    on_resize: Option<TerminalResizeCallback>,
    on_selection: Option<TerminalSelectionCallback>,
    on_drag_autoscroll: Option<TerminalDragAutoscrollCallback>,
    on_scroll: Option<TerminalScrollCallback>,
    on_mouse: Option<TerminalMouseCallback>,
    on_open_url: Option<TerminalOpenUrlCallback>,
    on_open_file: Option<TerminalOpenUrlCallback>,
    local_path_check: Option<TerminalLocalPathCheck>,
    on_hint_link: Option<TerminalLinkHintCallback>,
    on_link_hover: Option<TerminalLinkHoverCallback>,
    on_middle_click: Option<TerminalMiddleClickCallback>,
    osc8_links: Option<Rc<Osc8Snapshot>>,
}

impl TerminalGridElement {
    /// `screen` is a shared snapshot or live parser, so a render does not copy scrollback.
    pub fn new(id: impl Into<ElementId>, screen: impl Into<TerminalScreenSource>) -> Self {
        Self {
            id: id.into(),
            screen: screen.into(),
            soften_default_fg: false,
            failed: false,
            show_cursor: false,
            cursor_link: None,
            fill_height: false,
            measure_only: false,
            start_row: 0,
            content_rows: None,
            scroll_offset_px: 0.0,
            selection: None,
            drag_anchor: None,
            drag_mouse_pos: None,
            drag_down_pos: None,
            drag_geometry: None,
            link_hint_anchor: None,
            link_hover_state: None,
            mouse_track: None,
            line_cache: None,
            on_resize: None,
            on_selection: None,
            on_drag_autoscroll: None,
            on_scroll: None,
            on_mouse: None,
            on_open_url: None,
            on_open_file: None,
            local_path_check: None,
            on_hint_link: None,
            on_link_hover: None,
            on_middle_click: None,
            osc8_links: None,
        }
    }

    pub fn osc8_links(mut self, links: Rc<Osc8Snapshot>) -> Self {
        self.osc8_links = Some(links);
        self
    }

    pub fn line_cache(mut self, cache: LineShapeCache) -> Self {
        self.line_cache = Some(cache);
        self
    }

    pub fn on_scroll(mut self, cb: impl Fn(TerminalGridScroll, &mut App) + 'static) -> Self {
        self.on_scroll = Some(Rc::new(cb));
        self
    }

    pub fn scroll_offset_px(mut self, offset_px: f32) -> Self {
        self.scroll_offset_px = if offset_px.is_finite() {
            offset_px.max(0.0)
        } else {
            0.0
        };
        self
    }

    pub fn on_mouse(
        mut self,
        cb: impl Fn(TerminalMouseKind, u16, u16, Modifiers, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_mouse = Some(Rc::new(cb));
        self
    }

    pub fn on_open_url(mut self, cb: impl Fn(String, &mut Window, &mut App) + 'static) -> Self {
        self.on_open_url = Some(Rc::new(cb));
        self
    }

    pub fn on_open_file(mut self, cb: impl Fn(String, &mut Window, &mut App) + 'static) -> Self {
        self.on_open_file = Some(Rc::new(cb));
        self
    }

    /// Confirms a path token against the filesystem before it becomes a link. Without one, every
    /// token that reads like a path is offered.
    pub fn local_path_check(mut self, cb: impl Fn(&str) -> bool + 'static) -> Self {
        self.local_path_check = Some(Rc::new(cb));
        self
    }

    pub fn on_hint_link(
        mut self,
        cb: impl Fn(TerminalLinkTarget, gpui_kit::Point<Pixels>, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_hint_link = Some(Rc::new(cb));
        self
    }

    pub fn on_link_hover(mut self, cb: impl Fn(bool, &mut Window, &mut App) + 'static) -> Self {
        self.on_link_hover = Some(Rc::new(cb));
        self
    }

    pub fn mouse_track(mut self, track: MouseTrackState) -> Self {
        self.mouse_track = Some(track);
        self
    }

    pub fn drag_anchor(mut self, anchor: Rc<Cell<Option<(u32, u16)>>>) -> Self {
        self.drag_anchor = Some(anchor);
        self
    }

    pub fn drag_mouse_pos(mut self, pos: Rc<Cell<Option<gpui_kit::Point<Pixels>>>>) -> Self {
        self.drag_mouse_pos = Some(pos);
        self
    }

    pub fn drag_down_pos(mut self, pos: Rc<Cell<Option<gpui_kit::Point<Pixels>>>>) -> Self {
        self.drag_down_pos = Some(pos);
        self
    }

    pub fn drag_geometry(mut self, geom: Rc<Cell<Option<DragViewportGeometry>>>) -> Self {
        self.drag_geometry = Some(geom);
        self
    }

    pub fn on_drag_autoscroll(mut self, cb: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_drag_autoscroll = Some(Rc::new(cb));
        self
    }

    pub fn link_hint_anchor(mut self, anchor: Rc<Cell<Option<(u32, u16)>>>) -> Self {
        self.link_hint_anchor = Some(anchor);
        self
    }

    pub fn link_hover_state(mut self, state: Rc<Cell<bool>>) -> Self {
        self.link_hover_state = Some(state);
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

    /// Publishes the cursor it finds through `link` for the cursor view to draw: the grid draws
    /// none.
    pub(crate) fn cursor_link(mut self, link: Rc<CursorLink>) -> Self {
        self.cursor_link = Some(link);
        self
    }

    pub(crate) fn fills_height(&self) -> bool {
        self.fill_height
    }

    /// Lays out and reports its size in cells through `on_resize`, drawing nothing.
    pub fn measure_only(mut self, measure: bool) -> Self {
        self.measure_only = measure;
        self
    }

    /// First logical row to render (used to trim leading blank lines in inline blocks).
    pub fn start_row(mut self, row: u32) -> Self {
        self.start_row = row;
        self
    }

    /// The screen's content rows when the caller already counted them, saving a scan per frame.
    pub fn content_rows(mut self, rows: u32) -> Self {
        self.content_rows = Some(rows);
        self
    }

    pub fn fill_height(mut self, fill: bool) -> Self {
        self.fill_height = fill;
        self
    }

    pub fn selection(mut self, selection: Option<((u32, u16), (u32, u16))>) -> Self {
        self.selection = selection;
        self
    }

    pub fn on_resize(mut self, cb: impl Fn(u16, u16, &mut App) + 'static) -> Self {
        self.on_resize = Some(Rc::new(cb));
        self
    }

    pub fn on_selection(
        mut self,
        cb: impl Fn(Option<((u32, u16), (u32, u16))>, &mut App) + 'static,
    ) -> Self {
        self.on_selection = Some(Rc::new(cb));
        self
    }

    pub fn on_middle_click(mut self, cb: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_middle_click = Some(Rc::new(cb));
        self
    }
}

#[cfg(test)]
thread_local! {
    pub(crate) static GRID_LAYOUTS: Cell<usize> = const { Cell::new(0) };
    pub(crate) static GRID_PAINTS: Cell<usize> = const { Cell::new(0) };
}

pub struct GridLayoutState {
    cell_width: Pixels,
    line_height: Pixels,
    /// `(ascent - descent) * 0.5` of the primary terminal font, used to align fallback-font spans
    /// to the same baseline as ASCII text.
    baseline_delta: Pixels,
    font_family: SharedString,
    font_size: Pixels,
    font_weight: FontWeight,
    /// First logical row to draw (0 for full-screen grids).
    start_row: u32,
    /// Rows with content, counted once per frame.
    content_rows: u32,
}

pub struct GridPrepaintState {
    hitbox: Hitbox,
}

fn col_x(origin_x: Pixels, cell_width: Pixels, col: u16) -> Pixels {
    px((f32::from(origin_x) + f32::from(cell_width) * f32::from(col)).round())
}

fn row_y(origin_y: Pixels, line_height: Pixels, row: u32) -> Pixels {
    px((f32::from(origin_y) + f32::from(line_height) * (row as f32)).round())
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

/// How wide one terminal cell is in the terminal font, and how far that font's baseline sits from
/// the shaped line's.
#[derive(Clone, Copy)]
struct CellMetrics {
    width: Pixels,
    baseline_delta: Pixels,
}

/// Reads the cell metrics off a shaped `M` in the terminal font. GPUI places glyph *n* of a span
/// at `n * width`, so this is the unit every character of the grid is locked to.
fn measure_cell_metrics(
    window: &Window,
    font_family: &SharedString,
    font_size: Pixels,
    font_weight: FontWeight,
    fg: Hsla,
) -> CellMetrics {
    let measure_run = TextRun {
        len: 1,
        font: Font {
            family: font_family.clone(),
            features: terminal_font_features(),
            fallbacks: None,
            weight: font_weight,
            style: FontStyle::Normal,
        },
        color: fg,
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let shaped = window
        .text_system()
        .shape_line("M".into(), font_size, &[measure_run], None);
    let width = if shaped.width > px(1.) {
        shaped.width
    } else {
        px(f32::from(font_size) * 0.6)
    };
    let baseline_delta = px((f32::from(shaped.ascent) - f32::from(shaped.descent)) * 0.5);
    CellMetrics {
        width,
        baseline_delta,
    }
}

/// Turns off every ligature feature a programming font ships with, so each terminal
/// character shapes to exactly one glyph.
///
/// A terminal locks characters to the cell grid by shaping a run with a forced cell
/// width, which places glyph *n* at `n * cell_width`. That count is only correct while
/// one character is one glyph: with `calt`/`liga`/`clig`/`dlig` on, a font like Fira
/// Code or JetBrains Mono merges `...` or `=>` into a single glyph, so every character
/// after it is drawn one or more cells left of its column. The row then jumps sideways
/// whenever the shaped text changes — typing a third dot, or a colour highlight crossing
/// the dots and splitting the run — which reads as characters scrambling or the cursor
/// jumping forward and back.
fn terminal_font_features() -> FontFeatures {
    FontFeatures::new([
        (FontFeatureTag::expect_valid(*b"calt"), 0),
        (FontFeatureTag::expect_valid(*b"liga"), 0),
        (FontFeatureTag::expect_valid(*b"clig"), 0),
        (FontFeatureTag::expect_valid(*b"dlig"), 0),
    ])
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

fn cell_in_selection(row: u32, col: u16, selection: Option<((u32, u16), (u32, u16))>) -> bool {
    let Some((a, b)) = selection else {
        return false;
    };
    let (start, end) = if a <= b { (a, b) } else { (b, a) };
    (row, col) >= start && (row, col) <= end
}

pub struct TerminalContentMetrics {
    pub has_visible: bool,
    pub first_row: u32,
    pub total_rows: u32,
}

/// Combines visibility, first content, and content extent with early-exit scans from both ends.
pub fn terminal_content_metrics(
    screen: &vt100::Screen,
    include_cursor: bool,
) -> TerminalContentMetrics {
    let (rows, cols) = screen.size();
    let rows = rows.get();
    let cols = cols.get();
    let row_has_content = |r: u16| {
        (0..cols).any(|c| {
            screen
                .cell(r, c)
                .is_some_and(|cell| cell.has_contents() || cell.bgcolor() != vt100::Color::Default)
        })
    };
    let has_scrollback = screen.scrollback_len() > 0;
    let mut first_non_empty = None;
    if !has_scrollback {
        for r in 0..rows {
            if row_has_content(r) {
                first_non_empty = Some(r);
                break;
            }
        }
    }
    let mut visible_rows = 0;
    if has_scrollback || first_non_empty.is_some() {
        for r in (0..rows).rev() {
            if row_has_content(r) {
                visible_rows = r + 1;
                break;
            }
        }
    }
    let has_visible = has_scrollback || first_non_empty.is_some();
    let first_row = if has_scrollback {
        0
    } else if let Some(first) = first_non_empty {
        if include_cursor && !screen.hide_cursor() {
            first.min(screen.cursor_position().0)
        } else {
            first
        }
    } else {
        0
    };
    if include_cursor && !screen.hide_cursor() {
        visible_rows = visible_rows.max(screen.cursor_position().0.saturating_add(1));
    }
    let visible_rows = visible_rows.max(1);
    let scrollback = u32::try_from(screen.scrollback_len()).unwrap_or(u32::MAX);
    let total_rows = scrollback.saturating_add(u32::from(visible_rows));
    TerminalContentMetrics {
        has_visible,
        first_row: u32::from(first_row),
        total_rows,
    }
}

/// Rows up to the last one with content in the visible viewport; at least one.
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

/// First logical row with visible content (0 when scrollback exists or the grid is empty).
pub fn first_content_row(screen: &vt100::Screen, include_cursor: bool) -> u32 {
    if screen.scrollback_len() > 0 {
        return 0;
    }
    let (rows, cols) = screen.size();
    let rows = rows.get();
    let cols = cols.get();
    let mut first_non_empty: Option<u16> = None;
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
            first_non_empty = Some(r);
            break;
        }
    }
    let Some(mut first) = first_non_empty else {
        return 0;
    };
    if include_cursor && !screen.hide_cursor() {
        first = first.min(screen.cursor_position().0);
    }
    u32::from(first)
}

/// Total logical rows (scrollback + visible viewport rows up to last non-empty row or cursor).
pub fn total_content_rows(screen: &vt100::Screen, include_cursor: bool) -> u32 {
    let scrollback = u32::try_from(screen.scrollback_len()).unwrap_or(u32::MAX);
    let mut visible = content_row_count(screen);
    if include_cursor && !screen.hide_cursor() {
        visible = visible.max(screen.cursor_position().0.saturating_add(1));
    }
    scrollback.saturating_add(u32::from(visible))
}

/// Whether `screen` has any non-empty cell or background fill (including scrollback).
pub fn has_visible_content(screen: &vt100::Screen) -> bool {
    if screen.scrollback_len() > 0 {
        return true;
    }
    let (rows, cols) = screen.size();
    for r in 0..rows.get() {
        for c in 0..cols.get() {
            if let Some(cell) = screen.cell(r, c)
                && (cell.has_contents() || cell.bgcolor() != vt100::Color::Default)
            {
                return true;
            }
        }
    }
    false
}

/// Encodes a pointer event into xterm mouse protocol bytes when reporting is enabled.
/// Even integer line height (~1.25x) keeps half-blocks and box-drawing arms exact.
/// Even integer line height (~1.25x) keeps half-blocks and box-drawing arms exact.
pub(crate) fn terminal_cell_line_height(font_size: f32) -> f32 {
    let raw_lh = (font_size * 1.25).round().max(10.0) as u32;
    let even_lh = if raw_lh % 2 == 1 { raw_lh + 1 } else { raw_lh };
    even_lh as f32
}

/// Computes `(scrollback_len, start_row, visible_rows, subpixel_shift_px)` for a `fill_height`
/// viewport given `scroll_offset_px` (pixels scrolled above live bottom).
pub(crate) fn fullscreen_scroll_window(
    screen_scrollback_len: usize,
    screen_rows: u16,
    viewport_height: f32,
    line_height: f32,
    scroll_offset_px: f32,
    alt_screen: bool,
) -> (u32, u32, u32, f32) {
    if alt_screen || line_height <= 0.0 {
        return (0, 0, u32::from(screen_rows), 0.0);
    }
    let scrollback_len = u32::try_from(screen_scrollback_len).unwrap_or(u32::MAX);
    let max_scroll_px = (scrollback_len as f32) * line_height;
    let clamped_offset = if scroll_offset_px.is_finite() {
        scroll_offset_px.clamp(0.0, max_scroll_px)
    } else {
        0.0
    };
    let top_offset_rows = (scrollback_len as f32) - (clamped_offset / line_height);
    let first_row = top_offset_rows.floor().max(0.0) as u32;
    let subpixel_shift = (first_row as f32 - top_offset_rows) * line_height;
    let total_rows = scrollback_len.saturating_add(u32::from(screen_rows));
    let needed_rows = ((viewport_height - subpixel_shift) / line_height)
        .ceil()
        .max(0.0) as u32;
    let visible_rows = needed_rows.min(total_rows.saturating_sub(first_row));
    (scrollback_len, first_row, visible_rows, subpixel_shift)
}

pub fn encode_mouse_event(
    mode: vt100::MouseProtocolMode,
    encoding: vt100::MouseProtocolEncoding,
    kind: TerminalMouseKind,
    row: u16,
    col: u16,
    modifiers: Modifiers,
) -> Option<Vec<u8>> {
    if mode == vt100::MouseProtocolMode::None || modifiers.shift {
        return None;
    }
    match kind {
        TerminalMouseKind::Down(_) => {}
        TerminalMouseKind::Up(_) => {
            if mode == vt100::MouseProtocolMode::Press {
                return None;
            }
        }
        TerminalMouseKind::Move(pressed) => {
            let allowed = match mode {
                vt100::MouseProtocolMode::ButtonMotion => pressed.is_some(),
                vt100::MouseProtocolMode::AnyMotion => true,
                vt100::MouseProtocolMode::None
                | vt100::MouseProtocolMode::Press
                | vt100::MouseProtocolMode::PressRelease => false,
            };
            if !allowed {
                return None;
            }
        }
    }

    let button_code = |btn: MouseButton| -> Option<u16> {
        match btn {
            MouseButton::Left => Some(0),
            MouseButton::Middle => Some(1),
            MouseButton::Right => Some(2),
            _ => None,
        }
    };

    let mut cb: u16 = match kind {
        TerminalMouseKind::Down(btn) => button_code(btn)?,
        TerminalMouseKind::Up(btn) => {
            if encoding == vt100::MouseProtocolEncoding::Sgr {
                button_code(btn)?
            } else {
                button_code(btn)?;
                3
            }
        }
        TerminalMouseKind::Move(Some(btn)) => button_code(btn)? + 32,
        TerminalMouseKind::Move(None) => 3 + 32,
    };
    if modifiers.alt {
        cb |= 8;
    }
    if modifiers.control {
        cb |= 16;
    }

    let x = col.saturating_add(1);
    let y = row.saturating_add(1);
    let mut bytes = Vec::new();
    match encoding {
        vt100::MouseProtocolEncoding::Sgr => {
            let suffix = if matches!(kind, TerminalMouseKind::Up(_)) {
                'm'
            } else {
                'M'
            };
            bytes.extend_from_slice(format!("\x1b[<{cb};{x};{y}{suffix}").as_bytes());
        }
        vt100::MouseProtocolEncoding::Utf8 => {
            bytes.extend_from_slice(b"\x1b[M");
            for v in [cb + 32, x + 32, y + 32] {
                let ch = char::from_u32(u32::from(v)).unwrap_or(' ');
                let mut buf = [0u8; 4];
                bytes.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
            }
        }
        vt100::MouseProtocolEncoding::Default => {
            bytes.extend_from_slice(b"\x1b[M");
            for v in [cb + 32, (x.min(223)) + 32, (y.min(223)) + 32] {
                bytes.push(u8::try_from(v).unwrap_or(u8::MAX));
            }
        }
    }
    Some(bytes)
}

/// The colours a grid draws its cells with.
struct GridColors {
    fg_default: Hsla,
    bg_default: Hsla,
    ansi: [Hsla; 16],
    selection_bg: Hsla,
}

impl GridColors {
    /// A cell's foreground and background, with inverse, dim and selection applied.
    fn of_cell(&self, cell: Option<&vt100::Cell>, selected: bool) -> (Hsla, Hsla) {
        let (mut fg, mut bg) = cell.map_or((self.fg_default, self.bg_default), |cell| {
            (
                resolve_vt_color(cell.fgcolor(), self.fg_default, &self.ansi),
                resolve_vt_color(cell.bgcolor(), self.bg_default, &self.ansi),
            )
        });
        if cell.is_some_and(vt100::Cell::inverse) {
            std::mem::swap(&mut fg, &mut bg);
        }
        if cell.is_some_and(vt100::Cell::dim) {
            let mut rgb_val: Rgba = fg.to_rgb();
            rgb_val.a *= 0.65;
            fg = rgb_val.into();
        }
        if selected {
            bg = self.selection_bg;
        }
        (fg, bg)
    }
}

fn is_block_cursor(style: vt100::CursorStyle) -> bool {
    !matches!(
        style,
        vt100::CursorStyle::BlinkVerticalBar
            | vt100::CursorStyle::SteadyVerticalBar
            | vt100::CursorStyle::BlinkUnderline
            | vt100::CursorStyle::SteadyUnderline
    )
}

/// The cells whose characters a cursor crossing `cells` of the live screen draws over: the first
/// half of a wide character stands for both.
fn transit_glyphs(screen: &vt100::Screen, cells: &[(u32, u16)]) -> Vec<(u32, u16)> {
    let mut leads: Vec<(u32, u16)> = cells
        .iter()
        .map(|&(row, col)| {
            let continues = u16::try_from(row)
                .ok()
                .and_then(|row| screen.cell(row, col))
                .is_some_and(vt100::Cell::is_wide_continuation);
            (row, col.saturating_sub(u16::from(continues)))
        })
        .collect();
    leads.dedup();
    leads
}

/// Shapes the character at the cursor in the inverse colour, the way its row draws it. On the
/// second half of a wide character, that character keeps its colour and shows above the cursor.
#[allow(clippy::too_many_arguments)]
fn glyph_under_cursor(
    screen: &vt100::Screen,
    row: u16,
    col: u16,
    cursor: Bounds<Pixels>,
    origin_x: Pixels,
    selected: bool,
    colors: &GridColors,
    layout: &GridLayoutState,
    window: &mut Window,
) -> CursorGlyph {
    let here = screen.cell(row, col);
    let lead = col
        .checked_sub(1)
        .filter(|_| here.is_some_and(vt100::Cell::is_wide_continuation))
        .and_then(|previous| screen.cell(row, previous))
        .filter(|previous| previous.is_wide());
    let second_half = lead.is_some();
    let cell = lead.or(here);
    let (color, x) = if second_half {
        (
            colors.of_cell(cell, selected).0,
            col_x(origin_x, layout.cell_width, col - 1),
        )
    } else {
        (colors.bg_default, cursor.origin.x)
    };
    let wide = cell.is_some_and(vt100::Cell::is_wide);
    let mut text = cell
        .filter(|cell| cell.has_contents())
        .map_or(" ", vt100::Cell::contents);
    if text.chars().all(|ch| ch.is_ascii_control()) {
        text = " ";
    }

    let mut chars = text.chars();
    let single = chars.next().filter(|_| chars.next().is_none());
    let mut glyph = CursorGlyph {
        cell: cursor,
        extent: cursor,
        beside: None,
        text: None,
        custom: None,
        color,
    };
    if let Some(ch) = single.filter(|&ch| !wide && is_custom_cell_char(ch)) {
        glyph.custom = Some(ch);
        return glyph;
    }
    if wide && !second_half {
        let beside = Bounds::new(point(cursor.right(), cursor.top()), cursor.size);
        // The selection is read for the cursor's cell only, which the character starts on.
        let background = colors
            .of_cell(screen.cell(row, col.saturating_add(1)), selected)
            .1;
        glyph.beside = Some((beside, background));
        glyph.extent.size.width = cursor.size.width * 2.;
    }
    let underline = cell
        .is_some_and(vt100::Cell::underline)
        .then_some(UnderlineStyle {
            thickness: px(1.),
            color: Some(color),
            wavy: false,
        });
    if text.trim().is_empty() && underline.is_none() {
        return glyph;
    }
    let run = TextRun {
        len: text.len(),
        font: Font {
            family: layout.font_family.clone(),
            features: terminal_font_features(),
            fallbacks: None,
            weight: if cell.is_some_and(vt100::Cell::bold) {
                FontWeight::BOLD
            } else {
                layout.font_weight
            },
            style: if cell.is_some_and(vt100::Cell::italic) {
                FontStyle::Italic
            } else {
                FontStyle::Normal
            },
        },
        color,
        background_color: None,
        underline,
        strikethrough: None,
    };
    let force_width = (!wide && text.is_ascii()).then_some(layout.cell_width);
    // A row draws its ASCII characters as runs, a cell width apart from where the run starts,
    // which is not always the pixel the cell starts on. The character stays where it was.
    let x = if force_width.is_some() {
        let start = (0..col)
            .rev()
            .find_map(|before| {
                let cell = screen.cell(row, before)?;
                (cell.is_wide() || !cell.contents().is_ascii())
                    .then(|| before + if cell.is_wide() { 2 } else { 1 })
            })
            .unwrap_or(0);
        col_x(origin_x, layout.cell_width, start) + layout.cell_width * f32::from(col - start)
    } else {
        x
    };
    let line = window.text_system().shape_line(
        text.to_string().into(),
        layout.font_size,
        &[run],
        force_width,
    );
    let y_shift = baseline_y_shift(layout.baseline_delta, line.ascent, line.descent);
    glyph.text = Some((Rc::new(line), point(x, cursor.origin.y + y_shift)));
    glyph
}

fn baseline_y_shift(baseline_delta: Pixels, span_ascent: Pixels, span_descent: Pixels) -> Pixels {
    // GPUI's `ShapedLine::paint` centers `(ascent + descent)` within `row_h`, placing the baseline
    // at `row_h / 2 + (ascent - descent) / 2`. Single-cell spans that fall back to another font
    // have different ascent/descent metrics, which shifts their baseline unless compensated here.
    let span_delta = (f32::from(span_ascent) - f32::from(span_descent)) * 0.5;
    px(f32::from(baseline_delta) - span_delta)
}

fn paint_text_span(
    span: &ShapedSpan,
    origin_x: Pixels,
    y0: Pixels,
    row_h: Pixels,
    layout: &GridLayoutState,
    window: &mut Window,
    cx: &mut App,
) {
    let x = col_x(origin_x, layout.cell_width, span.start_col);
    let y_shift = baseline_y_shift(
        layout.baseline_delta,
        span.shaped.ascent,
        span.shaped.descent,
    );
    diag::best_effort(
        "paint terminal line",
        span.shaped.paint(
            point(x, y0 + y_shift),
            row_h,
            TextAlign::Left,
            None,
            window,
            cx,
        ),
    );
}

fn push_text_span(
    line_text: &mut String,
    runs: &mut Vec<TextRun>,
    span_start_col: u16,
    font_size: Pixels,
    force_width: Option<Pixels>,
    window: &mut Window,
    out: &mut Vec<ShapedSpan>,
) {
    // A row of only underlined spaces still shapes, the way `glyph_under_cursor` draws an
    // underlined blank: the underline is the only thing worth painting.
    if !runs.is_empty()
        && (!line_text.trim().is_empty() || runs.iter().any(|r| r.underline.is_some()))
    {
        let text = std::mem::take(line_text);
        let span_runs = std::mem::take(runs);
        let shaped = Rc::new(window.text_system().shape_line(
            text.into(),
            font_size,
            &span_runs,
            force_width,
        ));
        out.push(ShapedSpan {
            start_col: span_start_col,
            shaped,
        });
    } else {
        line_text.clear();
        runs.clear();
    }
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
        #[cfg(test)]
        GRID_LAYOUTS.with(|layouts| layouts.set(layouts.get() + 1));
        let theme = OxideTheme::read(cx);
        let style_spec = theme
            .appearance
            .font_style(oxide_ui::theme::FontRole::Terminal);
        let font_family: SharedString = theme
            .appearance
            .font_family(oxide_ui::theme::FontRole::Terminal)
            .to_string()
            .into();
        let font_size = px(f32::from(style_spec.size));
        let font_weight = weight_from_u16(style_spec.weight);
        let line_height = px(terminal_cell_line_height(f32::from(style_spec.size)));

        type CellMetricsKey = (SharedString, u32, FontWeight);
        thread_local! {
            static CELL_METRICS_CACHE: RefCell<HashMap<CellMetricsKey, CellMetrics>> =
                RefCell::new(HashMap::new());
        }
        let size_bits = f32::from(font_size).to_bits();
        let cached_metrics = CELL_METRICS_CACHE.with(|cache| {
            cache
                .borrow()
                .get(&(font_family.clone(), size_bits, font_weight))
                .copied()
        });
        let CellMetrics {
            width: cell_width,
            baseline_delta,
        } = if let Some(metrics) = cached_metrics {
            metrics
        } else {
            let metrics = measure_cell_metrics(
                window,
                &font_family,
                font_size,
                font_weight,
                theme.palette.terminal_fg,
            );
            CELL_METRICS_CACHE.with(|cache| {
                let mut map = cache.borrow_mut();
                if map.len() > 32 {
                    map.clear();
                }
                map.insert((font_family.clone(), size_bits, font_weight), metrics);
            });
            metrics
        };

        let start_row = if self.fill_height { 0 } else { self.start_row };
        let content_rows = if self.fill_height {
            0
        } else {
            self.content_rows.unwrap_or_else(|| {
                self.screen
                    .with_screen(|screen| total_content_rows(screen, self.show_cursor))
                    .saturating_sub(start_row)
                    .max(1)
            })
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
            Style {
                size: Size {
                    width: gpui_kit::relative(1.0).into(),
                    height: (line_height * (content_rows as f32)).into(),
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
                baseline_delta,
                font_family,
                font_size,
                font_weight,
                start_row,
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
            let (cur_rows, cur_cols) = self.screen.with_screen(|screen| screen.size());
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
        global_id: Option<&GlobalElementId>,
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
        #[cfg(test)]
        GRID_PAINTS.with(|paints| paints.set(paints.get() + 1));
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
        let colors = GridColors {
            fg_default,
            bg_default,
            ansi: palette.terminal_ansi,
            selection_bg: palette.terminal_selection_bg,
        };

        let visible = window.content_mask().bounds;
        let (revision, frozen) = self.screen.revision();
        let erases = self.screen.erases();
        let now = cx.background_executor().now();
        let movement = if cx.reduce_motion() {
            CursorMovement::Instant
        } else {
            cursor_movement(cx)
        };
        // Kept only while the grid is drawn every frame, so a Terminal switched back to starts
        // over.
        let track = global_id
            .filter(|_| self.cursor_link.is_some() && movement != CursorMovement::Instant)
            .map(|id| {
                window.with_element_state(id, |track: Option<Rc<RefCell<CursorTrack>>>, _| {
                    let track = track.unwrap_or_default();
                    (Rc::clone(&track), track)
                })
            });
        let (scrollback_len, start_row, visible_rows, row_origin_y, cols, max_pty_row, mouse_mode) =
            self.screen.with_screen_mut(|screen| {
                let (screen_rows, screen_cols) = screen.size();
                let (scrollback_len, start_row, visible_rows, subpixel_shift) = if self.fill_height
                {
                    fullscreen_scroll_window(
                        screen.scrollback_len(),
                        screen_rows.get(),
                        f32::from(bounds.size.height),
                        f32::from(layout.line_height),
                        self.scroll_offset_px,
                        screen.alternate_screen(),
                    )
                } else {
                    let sb = u32::try_from(screen.scrollback_len()).unwrap_or(u32::MAX);
                    let total = sb.saturating_add(u32::from(screen_rows.get()));
                    let vis = layout
                        .content_rows
                        .min(total.saturating_sub(layout.start_row));
                    (sb, layout.start_row, vis, 0.0)
                };
                let row_origin_y = bounds.origin.y + px(subpixel_shift);
                let cols = screen_cols.get();
                let mouse_mode = screen.mouse_protocol_mode();

                let screen_layout = (
                    scrollback_len,
                    screen_rows.get(),
                    cols,
                    screen.alternate_screen(),
                    revision,
                    frozen,
                );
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
                        || guard.screen_layout != screen_layout
                    {
                        guard.rows.clear();
                        guard.font_key = Some(font_key);
                        guard.selection = self.selection;
                        guard.failed = self.failed;
                        guard.soften_default_fg = self.soften_default_fg;
                        guard.is_dark = palette.is_dark;
                        guard.screen_layout = screen_layout;
                    }
                }

                window.with_content_mask(Some(ContentMask { bounds }), |window| {
                    let clip_top = bounds.top().max(visible.top());
                    let first_visual_row = if clip_top > row_origin_y {
                        let lh = f32::from(layout.line_height).max(1.0);
                        let approx =
                            (f32::from(clip_top - row_origin_y) / lh).floor().max(0.0) as u32;
                        approx.saturating_sub(1).min(visible_rows)
                    } else {
                        0
                    };
                    for visual_row in first_visual_row..visible_rows {
                        let row = start_row + visual_row;
                        let y0 = row_y(row_origin_y, layout.line_height, visual_row);
                        let y1 = row_y(row_origin_y, layout.line_height, visual_row + 1);
                        if y0 >= bounds.bottom() || y0 >= visible.bottom() {
                            break;
                        }
                        if y1 <= bounds.top() || y1 <= visible.top() {
                            continue;
                        }
                        let row_h = (y1 - y0).max(px(1.));

                        if let Some(cache) = &self.line_cache
                            && let Some(cached) = cache.borrow().rows.get(&row)
                        {
                            for &(start_col, end_col, bg) in &cached.bg_runs {
                                let x0 = col_x(bounds.origin.x, layout.cell_width, start_col);
                                let x1 = col_x(bounds.origin.x, layout.cell_width, end_col);
                                window.paint_quad(fill(
                                    Bounds::new(point(x0, y0), size(x1 - x0, row_h)),
                                    bg,
                                ));
                            }
                            for &(col, ch, fg) in &cached.custom_cells {
                                let x0 = col_x(bounds.origin.x, layout.cell_width, col);
                                let x1 = col_x(bounds.origin.x, layout.cell_width, col + 1);
                                let cell_bounds = Bounds::new(point(x0, y0), size(x1 - x0, row_h));
                                if let Some(quads) = custom_cell_quads(ch, cell_bounds, fg) {
                                    for (q_bounds, q_color) in quads {
                                        window.paint_quad(fill(q_bounds, q_color));
                                    }
                                }
                            }
                            for span in &cached.text_spans {
                                paint_text_span(
                                    span,
                                    bounds.origin.x,
                                    y0,
                                    row_h,
                                    layout,
                                    window,
                                    cx,
                                );
                            }
                            continue;
                        }

                        let mut bg_runs: Vec<(u16, u16, Hsla)> = Vec::new();
                        let mut custom_cells: Vec<(u16, char, Hsla)> = Vec::new();
                        let mut text_spans: Vec<ShapedSpan> = Vec::new();

                        let mut line_text = String::new();
                        let mut runs: Vec<TextRun> = Vec::new();
                        let mut span_start_col: u16 = 0;

                        let grid_row = if row < scrollback_len {
                            let offset =
                                usize::try_from(scrollback_len - row).unwrap_or(usize::MAX);
                            screen.set_scrollback(offset);
                            0
                        } else {
                            screen.set_scrollback(0);
                            u16::try_from(row - scrollback_len).unwrap_or(u16::MAX)
                        };

                        for col in 0..cols {
                            let selected = cell_in_selection(row, col, self.selection);

                            let cell = screen.cell(grid_row, col);
                            let mut ch_str_override = None;
                            let (
                                ch_str,
                                mut fg,
                                mut bg,
                                bold,
                                dim,
                                italic,
                                underline,
                                inverse,
                                wide,
                                wide_cont,
                            ) = match cell {
                                Some(c) => (
                                    if c.has_contents() { c.contents() } else { " " },
                                    resolve_vt_color(
                                        c.fgcolor(),
                                        fg_default,
                                        &palette.terminal_ansi,
                                    ),
                                    resolve_vt_color(
                                        c.bgcolor(),
                                        bg_default,
                                        &palette.terminal_ansi,
                                    ),
                                    c.bold(),
                                    c.dim(),
                                    c.italic(),
                                    c.underline(),
                                    c.inverse(),
                                    c.is_wide(),
                                    c.is_wide_continuation(),
                                ),
                                None => (
                                    " ", fg_default, bg_default, false, false, false, false, false,
                                    false, false,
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
                                if let Some((_, end_col, last_bg)) = bg_runs.last_mut()
                                    && *end_col == col
                                    && *last_bg == bg
                                {
                                    *end_col = col + 1;
                                } else {
                                    bg_runs.push((col, col + 1, bg));
                                }
                            }

                            if wide_cont {
                                let follows_wide = col > 0
                                    && screen
                                        .cell(grid_row, col.saturating_sub(1))
                                        .is_some_and(|previous| previous.is_wide());
                                if follows_wide {
                                    continue;
                                }
                                // An orphan continuation still occupies its terminal cell. Render
                                // one styled blank rather than hiding it or advancing twice.
                                ch_str_override = Some(" ");
                            }

                            let ch_str = ch_str_override.unwrap_or(ch_str);
                            let non_printable_ascii = !ch_str.is_empty()
                                && ch_str.chars().all(|ch| ch.is_ascii_control());
                            if non_printable_ascii {
                                // Keep the cell in the text span even when the terminal supplied a
                                // control glyph instead of a printable character.
                                ch_str_override = Some(" ");
                            }
                            let ch_str = ch_str_override.unwrap_or(ch_str);
                            let mut single_char = None;
                            {
                                let mut chars = ch_str.chars();
                                if let Some(first) = chars.next()
                                    && chars.next().is_none()
                                {
                                    single_char = Some(first);
                                }
                            }

                            if let Some(ch) = single_char
                                && !wide
                                && is_custom_cell_char(ch)
                            {
                                custom_cells.push((col, ch, fg));
                                // Keep column alignment in the text span by emitting a space. An
                                // underlined run must not extend over the placeholder: the
                                // underline would leak onto the geometrically drawn cell.
                                let byte_len = 1;
                                line_text.push(' ');
                                if let Some(last) =
                                    runs.last_mut().filter(|r| r.underline.is_none())
                                {
                                    last.len += byte_len;
                                } else {
                                    runs.push(TextRun {
                                        len: byte_len,
                                        font: Font {
                                            family: layout.font_family.clone(),
                                            features: terminal_font_features(),
                                            fallbacks: None,
                                            weight: layout.font_weight,
                                            style: FontStyle::Normal,
                                        },
                                        color: fg,
                                        background_color: None,
                                        underline: None,
                                        strikethrough: None,
                                    });
                                }
                                continue;
                            }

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

                            // Isolate wide and non-ASCII cells into their own single-cell spans so fallback
                            // glyphs with narrow or non-monospace advances (<= 0.5 * cell_width, e.g. `⬝` or
                            // `■`) are never misclassified as combining marks by GPUI's `force_width` layout
                            // and cannot shift subsequent columns in the row.
                            if wide || !ch_str.is_ascii() {
                                push_text_span(
                                    &mut line_text,
                                    &mut runs,
                                    span_start_col,
                                    layout.font_size,
                                    Some(layout.cell_width),
                                    window,
                                    &mut text_spans,
                                );
                                let mut cell_text = ch_str.to_string();
                                let mut cell_runs = vec![TextRun {
                                    len: ch_str.len(),
                                    font: Font {
                                        family: layout.font_family.clone(),
                                        features: terminal_font_features(),
                                        fallbacks: None,
                                        weight,
                                        style,
                                    },
                                    color: fg,
                                    background_color: None,
                                    underline: underline_style,
                                    strikethrough: None,
                                }];
                                push_text_span(
                                    &mut cell_text,
                                    &mut cell_runs,
                                    col,
                                    layout.font_size,
                                    None,
                                    window,
                                    &mut text_spans,
                                );
                                span_start_col = col.saturating_add(if wide { 2 } else { 1 });
                                continue;
                            }

                            let byte_len = ch_str.len();
                            line_text.push_str(ch_str);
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
                                        features: terminal_font_features(),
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

                        push_text_span(
                            &mut line_text,
                            &mut runs,
                            span_start_col,
                            layout.font_size,
                            Some(layout.cell_width),
                            window,
                            &mut text_spans,
                        );

                        for &(start_col, end_col, bg) in &bg_runs {
                            let x0 = col_x(bounds.origin.x, layout.cell_width, start_col);
                            let x1 = col_x(bounds.origin.x, layout.cell_width, end_col);
                            window.paint_quad(fill(
                                Bounds::new(point(x0, y0), size(x1 - x0, row_h)),
                                bg,
                            ));
                        }
                        for &(col, ch, fg) in &custom_cells {
                            let x0 = col_x(bounds.origin.x, layout.cell_width, col);
                            let x1 = col_x(bounds.origin.x, layout.cell_width, col + 1);
                            let cell_bounds = Bounds::new(point(x0, y0), size(x1 - x0, row_h));
                            if let Some(quads) = custom_cell_quads(ch, cell_bounds, fg) {
                                for (q_bounds, q_color) in quads {
                                    window.paint_quad(fill(q_bounds, q_color));
                                }
                            }
                        }
                        for span in &text_spans {
                            paint_text_span(span, bounds.origin.x, y0, row_h, layout, window, cx);
                        }
                        if let Some(cache) = &self.line_cache {
                            cache.borrow_mut().rows.insert(
                                row,
                                CachedTerminalRow {
                                    bg_runs,
                                    custom_cells,
                                    text_spans,
                                },
                            );
                        }
                    }
                });
                screen.set_scrollback(0);
                if let Some(link) = &self.cursor_link {
                    let rows = start_row..start_row.saturating_add(visible_rows);
                    let shown = bounds.intersect(&visible);
                    let (cursor_row, col) = screen.cursor_position();
                    let row = scrollback_len.saturating_add(u32::from(cursor_row));
                    let seen = (col < cols && rows.contains(&row))
                        .then(|| {
                            let y0 = row_y(row_origin_y, layout.line_height, row - start_row);
                            let y1 = row_y(row_origin_y, layout.line_height, row - start_row + 1);
                            if y0 >= shown.bottom() || y1 <= shown.top() {
                                return None;
                            }
                            let x0 = col_x(bounds.origin.x, layout.cell_width, col);
                            let x1 = col_x(bounds.origin.x, layout.cell_width, col + 1);
                            let wide_at = |col: u16| {
                                screen
                                    .cell(cursor_row, col)
                                    .is_some_and(vt100::Cell::is_wide)
                            };
                            Some(CursorSeen {
                                wide_here: wide_at(col),
                                wide_before: col.checked_sub(2).is_some_and(wide_at),
                                cell: (row, col),
                                bounds: Bounds::new(
                                    point(x0, y0),
                                    size(x1 - x0, (y1 - y0).max(px(1.))),
                                ),
                                style: screen.cursor_style(),
                            })
                        })
                        .flatten();
                    let hidden = screen.hide_cursor();
                    let drawn = if !self.show_cursor {
                        None
                    } else if let Some(track) = &track {
                        let context = GridContext {
                            origin: point(
                                bounds.origin.x,
                                row_origin_y - layout.line_height * (start_row as f32),
                            ),
                            width: bounds.size.width,
                            cell: (layout.cell_width, layout.line_height),
                            font: (
                                layout.font_family.clone(),
                                layout.font_size,
                                layout.font_weight,
                            ),
                            size: (screen.size().0.get(), cols),
                            alternate_screen: screen.alternate_screen(),
                            erases,
                        };
                        track
                            .borrow_mut()
                            .follow(context, seen, hidden, movement, link, now)
                    } else {
                        seen.filter(|_| !hidden)
                            .map(|seen| (seen.bounds, seen.style, None))
                    };
                    let frame = drawn.and_then(|(cell, style, hidden_at)| {
                        // A cursor the program has just hidden stays where it was.
                        let (cell_row, cell_col) = (
                            ((cell.origin.y - row_origin_y) / layout.line_height).round() as u32
                                + start_row,
                            ((cell.origin.x - bounds.origin.x) / layout.cell_width).round() as u16,
                        );
                        // Output can have pushed the row of a held cursor into the
                        // scrollback: its character is no longer on the live screen.
                        let Some(cursor_screen_row) = cell_row.checked_sub(scrollback_len) else {
                            if let Some(track) = &track {
                                track.borrow_mut().forget();
                            }
                            return None;
                        };
                        let block = is_block_cursor(style);
                        let mut glyph = |screen_row: u32, col: u16, at: Bounds<Pixels>| {
                            let row = scrollback_len.saturating_add(screen_row);
                            let selected = cell_in_selection(row, col, self.selection);
                            glyph_under_cursor(
                                screen,
                                u16::try_from(screen_row).unwrap_or(u16::MAX),
                                col,
                                at,
                                bounds.origin.x,
                                selected,
                                &colors,
                                layout,
                                window,
                            )
                        };
                        let under = block.then(|| glyph(cursor_screen_row, cell_col, cell));
                        // Whatever the cursor's style: a stretched bar is as wide as a block.
                        let transit = track
                            .as_ref()
                            .and_then(|track| track.borrow().transit(hidden_at.is_some(), now))
                            .map(|(from, to)| {
                                // The cursor stands on the live screen at both ends.
                                let live_row = i64::from(scrollback_len) - i64::from(start_row);
                                let live_y = row_origin_y + layout.line_height * (live_row as f32);
                                let cells = swept_cells(
                                    &from,
                                    &to,
                                    Corner {
                                        x: f32::from(bounds.origin.x),
                                        y: f32::from(live_y),
                                    },
                                    (f32::from(layout.cell_width), f32::from(layout.line_height)),
                                    u32::from(screen_rows.get()),
                                    cols,
                                );
                                transit_glyphs(screen, &cells)
                                    .into_iter()
                                    .map(|(screen_row, col)| {
                                        let y = |row: u32| row_y(live_y, layout.line_height, row);
                                        let x = |col: u16| {
                                            col_x(bounds.origin.x, layout.cell_width, col)
                                        };
                                        let at = Bounds::new(
                                            point(x(col), y(screen_row)),
                                            size(
                                                x(col + 1) - x(col),
                                                y(screen_row + 1) - y(screen_row),
                                            ),
                                        );
                                        glyph(screen_row, col, at)
                                    })
                                    .collect()
                            })
                            .unwrap_or_default();
                        Some(CursorFrame {
                            cell,
                            style,
                            under,
                            track: track.clone(),
                            transit,
                            hidden_at,
                        })
                    });
                    link.publish(frame);
                }
                (
                    scrollback_len,
                    start_row,
                    visible_rows,
                    row_origin_y,
                    cols,
                    screen_rows.get().saturating_sub(1),
                    mouse_mode,
                )
            });

        let viewport_row_offset = scrollback_len;
        let max_col = cols.saturating_sub(1);
        let max_logical_row = start_row.saturating_add(visible_rows).saturating_sub(1);

        let mouse_reporting =
            mouse_mode != vt100::MouseProtocolMode::None && self.on_mouse.is_some();
        let alternate_screen = self.screen.with_screen(|screen| screen.alternate_screen());
        let probe = LinkProbe {
            check_url: self.on_open_url.is_some(),
            check_file: self.on_open_file.is_some(),
            local_path_check: self.local_path_check.clone(),
        };
        let has_link_handlers = probe.check_url || probe.check_file;
        let cell_at = |pos: gpui_kit::Point<Pixels>| -> (u32, u16) {
            let col = (((pos.x - bounds.origin.x) / layout.cell_width)
                .floor()
                .max(0.0) as u16)
                .min(max_col);
            let visual_row = ((pos.y - row_origin_y) / layout.line_height)
                .floor()
                .max(0.0) as u32;
            let row = visual_row.saturating_add(start_row).min(max_logical_row);
            (row, col)
        };
        let link_hovered = has_link_handlers
            && bounds
                .intersect(&visible)
                .contains(&window.mouse_position())
            && {
                let (row, col) = cell_at(window.mouse_position());
                link_target_at_cell(&self.screen, self.osc8_links.as_deref(), row, col, &probe)
                    .is_some()
            };
        window.set_cursor_style(
            if link_hovered {
                CursorStyle::PointingHand
            } else if mouse_reporting {
                CursorStyle::Arrow
            } else {
                CursorStyle::IBeam
            },
            &paint_state.hitbox,
        );

        if let Some(on_scroll) = &self.on_scroll {
            let hitbox = paint_state.hitbox.clone();
            let cell_w = layout.cell_width;
            let line_h = layout.line_height;
            let origin_x = bounds.origin.x;
            let on_scroll = Rc::clone(on_scroll);
            window.on_mouse_event(move |event: &ScrollEvent, phase, window, cx| {
                if phase.bubble() && hitbox.is_hovered(window) {
                    if (alternate_screen || mouse_reporting)
                        && oxide_ui::widgets::smooth_scroll::is_synthetic_momentum_scroll(event)
                    {
                        return;
                    }
                    let is_pixels = matches!(event.delta, ScrollDelta::Pixels(_));
                    let delta_px = f32::from(event.delta.pixel_delta(line_h).y);
                    let col = (((event.position.x - origin_x) / cell_w).floor().max(0.0) as u16)
                        .min(max_col);
                    let visual_row = ((event.position.y - row_origin_y) / line_h)
                        .floor()
                        .max(0.0) as u32;
                    let logical_row = visual_row.saturating_add(start_row).min(max_logical_row);
                    let pty_row = u16::try_from(logical_row.saturating_sub(viewport_row_offset))
                        .unwrap_or(max_pty_row)
                        .min(max_pty_row);
                    on_scroll(
                        TerminalGridScroll {
                            delta_px,
                            line_height: f32::from(line_h),
                            is_pixels,
                            row: pty_row,
                            col,
                        },
                        cx,
                    );
                    cx.stop_propagation();
                }
            });
        }

        let pending_hint = self
            .link_hint_anchor
            .clone()
            .unwrap_or_else(|| Rc::new(Cell::new(None)));

        if let Some(on_mouse) = &self.on_mouse
            && mouse_reporting
        {
            let hitbox = paint_state.hitbox.clone();
            let cell_w = layout.cell_width;
            let line_h = layout.line_height;
            let origin_x = bounds.origin.x;
            let track = self
                .mouse_track
                .clone()
                .unwrap_or_else(|| Rc::new(RefCell::new(TerminalMouseTrack::default())));
            let cell_at = move |pos: gpui_kit::Point<Pixels>| -> (u16, u16) {
                let col = (((pos.x - origin_x) / cell_w).floor().max(0.0) as u16).min(max_col);
                let visual_row = ((pos.y - row_origin_y) / line_h).floor().max(0.0) as u32;
                let logical_row = visual_row.saturating_add(start_row).min(max_logical_row);
                let pty_row = u16::try_from(logical_row.saturating_sub(viewport_row_offset))
                    .unwrap_or(max_pty_row)
                    .min(max_pty_row);
                (pty_row, col)
            };

            let on_down = Rc::clone(on_mouse);
            let hitbox_down = hitbox.clone();
            let track_down = Rc::clone(&track);
            let pending_mouse_down = Rc::clone(&pending_hint);
            window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
                if phase.bubble()
                    && !event.modifiers.shift
                    && !is_link_modifier(event.modifiers)
                    && pending_mouse_down.get().is_none()
                    && matches!(
                        event.button,
                        MouseButton::Left | MouseButton::Middle | MouseButton::Right
                    )
                    && hitbox_down.is_hovered(window)
                {
                    let (row, col) = cell_at(event.position);
                    {
                        let mut guard = track_down.borrow_mut();
                        guard.pressed = Some(event.button);
                        guard.last_cell = Some((row, col));
                    }
                    on_down(
                        TerminalMouseKind::Down(event.button),
                        row,
                        col,
                        event.modifiers,
                        window,
                        cx,
                    );
                    cx.stop_propagation();
                }
            });

            let on_up = Rc::clone(on_mouse);
            let track_up = Rc::clone(&track);
            window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
                if !phase.bubble() {
                    return;
                }
                let was_pressed = {
                    let mut guard = track_up.borrow_mut();
                    if guard.pressed == Some(event.button) {
                        guard.pressed = None;
                        guard.last_cell = None;
                        true
                    } else {
                        false
                    }
                };
                if was_pressed {
                    let (row, col) = cell_at(event.position);
                    on_up(
                        TerminalMouseKind::Up(event.button),
                        row,
                        col,
                        event.modifiers,
                        window,
                        cx,
                    );
                    cx.stop_propagation();
                }
            });

            let on_move = Rc::clone(on_mouse);
            let hitbox_move = hitbox;
            let track_move = track;
            window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                if !phase.bubble() || event.modifiers.shift {
                    return;
                }
                let pressed = track_move.borrow().pressed;
                let should_send = match mouse_mode {
                    vt100::MouseProtocolMode::ButtonMotion => pressed.is_some(),
                    vt100::MouseProtocolMode::AnyMotion => {
                        pressed.is_some() || hitbox_move.is_hovered(window)
                    }
                    _ => false,
                };
                if !should_send {
                    return;
                }
                let (row, col) = cell_at(event.position);
                let changed = {
                    let mut guard = track_move.borrow_mut();
                    if guard.last_cell == Some((row, col)) {
                        false
                    } else {
                        guard.last_cell = Some((row, col));
                        true
                    }
                };
                if changed {
                    on_move(
                        TerminalMouseKind::Move(pressed),
                        row,
                        col,
                        event.modifiers,
                        window,
                        cx,
                    );
                }
            });
        }

        if has_link_handlers {
            let hitbox = paint_state.hitbox.clone();
            let screen = self.screen.clone();
            let osc8_links = self.osc8_links.clone();
            let cell_w = layout.cell_width;
            let line_h = layout.line_height;
            let origin_x = bounds.origin.x;
            let on_open_url = self.on_open_url.clone();
            let on_open_file = self.on_open_file.clone();
            let on_hint_link = self.on_hint_link.clone();
            let on_link_hover = self.on_link_hover.clone();
            let hover_state = self
                .link_hover_state
                .clone()
                .unwrap_or_else(|| Rc::new(Cell::new(link_hovered)));
            let pending_hint = Rc::clone(&pending_hint);

            let cell_at_event = move |pos: gpui_kit::Point<Pixels>| -> (u32, u16) {
                let col = (((pos.x - origin_x) / cell_w).floor().max(0.0) as u16).min(max_col);
                let visual_row = ((pos.y - row_origin_y) / line_h).floor().max(0.0) as u32;
                let row = visual_row.saturating_add(start_row).min(max_logical_row);
                (row, col)
            };

            let hitbox_down = hitbox.clone();
            let screen_down = screen.clone();
            let osc8_down = osc8_links.clone();
            let probe_down = probe.clone();
            let pending_down = Rc::clone(&pending_hint);
            let has_hint = on_hint_link.is_some();
            window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
                if event.button != MouseButton::Left || !phase.bubble() {
                    return;
                }
                if !hitbox_down.is_hovered(window) {
                    pending_down.set(None);
                    return;
                }
                let (row, col) = cell_at_event(event.position);
                if is_link_modifier(event.modifiers) {
                    pending_down.set(None);
                    if let Some(target) = link_target_at_cell(
                        &screen_down,
                        osc8_down.as_deref(),
                        row,
                        col,
                        &probe_down,
                    ) {
                        match target {
                            TerminalLinkTarget::Url(url) => {
                                if let Some(cb) = &on_open_url {
                                    cb(url, window, cx);
                                    cx.stop_propagation();
                                }
                            }
                            TerminalLinkTarget::File(path) => {
                                if let Some(cb) = &on_open_file {
                                    cb(path, window, cx);
                                    cx.stop_propagation();
                                }
                            }
                        }
                    }
                } else if has_hint
                    && !event.modifiers.shift
                    && !event.modifiers.alt
                    && event.click_count == 1
                    && link_target_at_cell(
                        &screen_down,
                        osc8_down.as_deref(),
                        row,
                        col,
                        &probe_down,
                    )
                    .is_some()
                {
                    pending_down.set(Some((row, col)));
                } else {
                    pending_down.set(None);
                }
            });

            let hitbox_move = hitbox.clone();
            let screen_move = screen.clone();
            let osc8_move = osc8_links.clone();
            let probe_move = probe.clone();
            let pending_move = Rc::clone(&pending_hint);
            window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                if !phase.bubble() {
                    return;
                }
                let hovered = hitbox_move.is_hovered(window);
                let (row, col) = cell_at_event(event.position);
                if let Some(down_cell) = pending_move.get()
                    && (!hovered || (row, col) != down_cell)
                {
                    pending_move.set(None);
                }
                let now_hovered = hovered
                    && link_target_at_cell(
                        &screen_move,
                        osc8_move.as_deref(),
                        row,
                        col,
                        &probe_move,
                    )
                    .is_some();
                if now_hovered != hover_state.get() {
                    hover_state.set(now_hovered);
                    if let Some(on_link_hover) = &on_link_hover {
                        on_link_hover(now_hovered, window, cx);
                    }
                    window.refresh();
                }
            });

            if let Some(on_hint_link) = on_hint_link {
                window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
                    if event.button != MouseButton::Left || !phase.bubble() {
                        return;
                    }
                    let Some(down_cell) = pending_hint.take() else {
                        return;
                    };
                    if !hitbox.is_hovered(window)
                        || is_link_modifier(event.modifiers)
                        || event.modifiers.shift
                        || event.modifiers.alt
                    {
                        return;
                    }
                    let (row, col) = cell_at_event(event.position);
                    if (row, col) != down_cell {
                        return;
                    }
                    if let Some(target) =
                        link_target_at_cell(&screen, osc8_links.as_deref(), row, col, &probe)
                    {
                        on_hint_link(target, event.position, window, cx);
                    }
                });
            }
        }

        if let Some(on_middle_click) = &self.on_middle_click
            && !mouse_reporting
        {
            let hitbox = paint_state.hitbox.clone();
            let on_middle = Rc::clone(on_middle_click);
            window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
                if phase.bubble()
                    && event.button == MouseButton::Middle
                    && hitbox.is_hovered(window)
                {
                    on_middle(window, cx);
                    cx.stop_propagation();
                }
            });
        }

        if let Some(on_selection) = &self.on_selection {
            let hitbox = paint_state.hitbox.clone();
            let screen_sel = self.screen.clone();
            let viewport = if visible.size.height > px(0.) {
                visible
            } else {
                bounds
            };
            let drag_geom = DragViewportGeometry {
                origin_x: f32::from(bounds.origin.x),
                row_origin_y: f32::from(row_origin_y),
                cell_width: f32::from(layout.cell_width),
                line_height: f32::from(layout.line_height),
                start_row,
                max_col,
                max_logical_row,
                viewport_top: f32::from(viewport.top()),
                viewport_bottom: f32::from(viewport.bottom()),
            };
            let on_sel_down = Rc::clone(on_selection);
            let drag_anchor = self
                .drag_anchor
                .clone()
                .unwrap_or_else(|| Rc::new(Cell::new(None)));
            if let Some(geom_cell) = &self.drag_geometry
                && drag_anchor.get().is_some()
            {
                geom_cell.set(Some(drag_geom));
            }
            let drag_mouse_pos = self.drag_mouse_pos.clone();
            let drag_down_pos = self.drag_down_pos.clone();
            let drag_geometry = self.drag_geometry.clone();

            let anchor_down = Rc::clone(&drag_anchor);
            let mouse_pos_down = drag_mouse_pos.clone();
            let down_pos_down = drag_down_pos.clone();
            let geom_down = drag_geometry.clone();
            window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
                if event.button == MouseButton::Left
                    && !is_link_modifier(event.modifiers)
                    && (!mouse_reporting || event.modifiers.shift)
                    && hitbox.is_hovered(window)
                    && phase.bubble()
                {
                    let (row, col) = drag_geom
                        .cell_at_clamped(f32::from(event.position.x), f32::from(event.position.y));
                    if event.click_count >= 3 {
                        anchor_down.set(None);
                        if let Some(p) = &mouse_pos_down {
                            p.set(None);
                        }
                        if let Some(p) = &down_pos_down {
                            p.set(None);
                        }
                        if let Some(g) = &geom_down {
                            g.set(None);
                        }
                        let sel = screen_sel
                            .with_screen_mut(|guard| logical_line_selection_at(guard, row));
                        on_sel_down(sel, cx);
                    } else if event.click_count == 2 {
                        anchor_down.set(None);
                        if let Some(p) = &mouse_pos_down {
                            p.set(None);
                        }
                        if let Some(p) = &down_pos_down {
                            p.set(None);
                        }
                        if let Some(g) = &geom_down {
                            g.set(None);
                        }
                        let sel =
                            screen_sel.with_screen_mut(|guard| word_selection_at(guard, row, col));
                        on_sel_down(sel, cx);
                    } else {
                        anchor_down.set(Some((row, col)));
                        if let Some(p) = &down_pos_down {
                            p.set(Some(event.position));
                        }
                        if let Some(p) = &mouse_pos_down {
                            p.set(Some(event.position));
                        }
                        if let Some(g) = &geom_down {
                            g.set(Some(drag_geom));
                        }
                        on_sel_down(None, cx);
                    }
                }
            });

            let on_sel_move = Rc::clone(on_selection);
            let anchor_move = Rc::clone(&drag_anchor);
            let mouse_pos_move = drag_mouse_pos.clone();
            let on_autoscroll_move = self.on_drag_autoscroll.clone();
            window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                if phase.bubble()
                    && let Some(start) = anchor_move.get()
                {
                    if let Some(p) = &mouse_pos_move {
                        p.set(Some(event.position));
                    }
                    let (row, col) = drag_geom
                        .cell_at_clamped(f32::from(event.position.x), f32::from(event.position.y));
                    if (row, col) != start {
                        on_sel_move(Some((start, (row, col))), cx);
                    }
                    if let Some(on_auto) = &on_autoscroll_move {
                        on_auto(window, cx);
                    }
                }
            });

            let anchor_up = drag_anchor;
            window.on_mouse_event(move |event: &MouseUpEvent, phase, _, _| {
                if phase.bubble() && event.button == MouseButton::Left && anchor_up.take().is_some()
                {
                    if let Some(p) = &drag_mouse_pos {
                        p.set(None);
                    }
                    if let Some(p) = &drag_down_pos {
                        p.set(None);
                    }
                    if let Some(g) = &drag_geometry {
                        g.set(None);
                    }
                }
            });
        }
    }
}

/// Extracts selected text from a `vt100::Screen` (including scrollback rows) for clipboard copy.
pub fn selected_text(screen: &mut vt100::Screen, selection: ((u32, u16), (u32, u16))) -> String {
    let (a, b) = selection;
    let (start, end) = if a <= b { (a, b) } else { (b, a) };
    let (_, cols) = screen.size();
    let max_col = cols.get().saturating_sub(1);
    let scrollback_len = u32::try_from(screen.scrollback_len()).unwrap_or(u32::MAX);
    let mut out = Vec::new();
    for r in start.0..=end.0 {
        let grid_row = if r < scrollback_len {
            let offset = usize::try_from(scrollback_len - r).unwrap_or(usize::MAX);
            screen.set_scrollback(offset);
            0
        } else {
            screen.set_scrollback(0);
            u16::try_from(r - scrollback_len).unwrap_or(u16::MAX)
        };
        let c_start = if r == start.0 { start.1 } else { 0 };
        let c_end = if r == end.0 { end.1 } else { max_col };
        let mut line = String::new();
        for c in c_start..=c_end {
            if let Some(cell) = screen.cell(grid_row, c) {
                line.push_str(if cell.has_contents() {
                    cell.contents()
                } else {
                    " "
                });
            }
        }
        out.push(line.trim_end().to_string());
    }
    screen.set_scrollback(0);
    out.join("\n")
}

fn is_link_modifier(modifiers: Modifiers) -> bool {
    if cfg!(target_os = "macos") {
        modifiers.platform && !modifiers.control && !modifiers.alt
    } else {
        modifiers.control && !modifiers.platform && !modifiers.alt
    }
}

#[cfg(test)]
pub(super) fn link_modifiers() -> Modifiers {
    if cfg!(target_os = "macos") {
        Modifiers::command()
    } else {
        Modifiers::control()
    }
}

fn logical_row_grid_index(screen: &mut vt100::Screen, row: u32, scrollback_len: u32) -> u16 {
    if row < scrollback_len {
        let offset = usize::try_from(scrollback_len - row).unwrap_or(usize::MAX);
        screen.set_scrollback(offset);
        0
    } else {
        screen.set_scrollback(0);
        u16::try_from(row - scrollback_len).unwrap_or(u16::MAX)
    }
}

fn is_box_drawing_char(ch: char) -> bool {
    ('\u{2500}'..='\u{257F}').contains(&ch)
}

fn is_vertical_pane_border(ch: char) -> bool {
    matches!(
        ch,
        '│' | '┃'
            | '║'
            | '┆'
            | '┇'
            | '┊'
            | '┋'
            | '╎'
            | '╏'
            | '├'
            | '┤'
            | '┼'
            | '┠'
            | '┨'
            | '╂'
            | '╞'
            | '╡'
            | '╪'
            | '╟'
            | '╢'
            | '╫'
            | '╠'
            | '╣'
            | '╬'
    )
}

fn cell_is_vertical_pane_border(screen: &vt100::Screen, grid_row: u16, col: u16) -> bool {
    screen
        .cell(grid_row, col)
        .filter(|cell| cell.has_contents())
        .and_then(|cell| cell.contents().chars().next())
        .is_some_and(is_vertical_pane_border)
}

fn pane_column_bounds(
    screen: &mut vt100::Screen,
    row: u32,
    col: u16,
    scrollback_len: u32,
    cols: u16,
) -> Option<(u16, u16)> {
    let grid_row = logical_row_grid_index(screen, row, scrollback_len);
    if cell_is_vertical_pane_border(screen, grid_row, col) {
        return None;
    }
    let mut seg_start = 0;
    let mut c = col;
    while c > 0 {
        c -= 1;
        if cell_is_vertical_pane_border(screen, grid_row, c) {
            seg_start = c + 1;
            break;
        }
    }
    let mut seg_end = cols;
    for c in (col + 1)..cols {
        if cell_is_vertical_pane_border(screen, grid_row, c) {
            seg_end = c;
            break;
        }
    }
    (seg_start < seg_end).then_some((seg_start, seg_end))
}

struct TerminalRowSegment {
    text: String,
    col_offsets: Vec<usize>,
    edge_wrapped: bool,
}

fn read_terminal_row_segment(
    screen: &mut vt100::Screen,
    row: u32,
    scrollback_len: u32,
    seg_start: u16,
    seg_end: u16,
    cols: u16,
) -> Option<TerminalRowSegment> {
    let grid_row = logical_row_grid_index(screen, row, scrollback_len);
    if seg_start > 0 && !cell_is_vertical_pane_border(screen, grid_row, seg_start - 1) {
        return None;
    }
    if seg_end < cols && !cell_is_vertical_pane_border(screen, grid_row, seg_end) {
        return None;
    }

    let vt_wrapped = seg_start == 0 && seg_end == cols && screen.row_wrapped(grid_row);
    let mut text = String::new();
    let mut col_offsets = Vec::with_capacity(usize::from(seg_end - seg_start) + 1);
    let mut last_non_empty = false;
    for c in seg_start..seg_end {
        col_offsets.push(text.len());
        if let Some(cell) = screen.cell(grid_row, c) {
            if cell.has_contents()
                && cell
                    .contents()
                    .chars()
                    .next()
                    .is_some_and(is_vertical_pane_border)
            {
                return None;
            }
            if !cell.is_wide_continuation() {
                if cell.has_contents() {
                    text.push_str(cell.contents());
                } else {
                    text.push(' ');
                }
            }
            if c + 1 == seg_end {
                let has_non_space = cell.has_contents() && cell.contents() != " ";
                let wide_cont_non_empty = cell.is_wide_continuation()
                    && c > seg_start
                    && screen
                        .cell(grid_row, c - 1)
                        .is_some_and(|prev| prev.has_contents());
                last_non_empty = has_non_space || wide_cont_non_empty;
            }
        } else {
            text.push(' ');
        }
    }
    col_offsets.push(text.len());
    Some(TerminalRowSegment {
        text,
        col_offsets,
        edge_wrapped: vt_wrapped || last_non_empty,
    })
}

fn read_terminal_row(
    screen: &mut vt100::Screen,
    row: u32,
    scrollback_len: u32,
    cols: u16,
) -> (String, Vec<usize>, bool) {
    let seg = read_terminal_row_segment(screen, row, scrollback_len, 0, cols, cols).unwrap_or_else(
        || {
            let grid_row = logical_row_grid_index(screen, row, scrollback_len);
            let mut text = String::new();
            let mut col_offsets = Vec::with_capacity(usize::from(cols) + 1);
            let mut last_non_empty = false;
            for c in 0..cols {
                col_offsets.push(text.len());
                if let Some(cell) = screen.cell(grid_row, c) {
                    if !cell.is_wide_continuation() {
                        if cell.has_contents() {
                            text.push_str(cell.contents());
                        } else {
                            text.push(' ');
                        }
                    }
                    if c + 1 == cols {
                        last_non_empty = cell.has_contents();
                    }
                } else {
                    text.push(' ');
                }
            }
            col_offsets.push(text.len());
            TerminalRowSegment {
                text,
                col_offsets,
                edge_wrapped: screen.row_wrapped(grid_row) || last_non_empty,
            }
        },
    );
    (seg.text, seg.col_offsets, seg.edge_wrapped)
}

fn trim_trailing_url_punctuation(mut url: &str) -> &str {
    while let Some(last) = url.chars().next_back() {
        let strip = match last {
            '.' | ',' | ';' | ':' | '!' | '?' => true,
            ')' => url.matches(')').count() > url.matches('(').count(),
            ']' => url.matches(']').count() > url.matches('[').count(),
            '}' => url.matches('}').count() > url.matches('{').count(),
            _ => false,
        };
        if strip {
            url = &url[..url.len() - last.len_utf8()];
        } else {
            break;
        }
    }
    url
}

fn url_end_offset(s: &str) -> usize {
    let mut end = 0;
    for (idx, ch) in s.char_indices() {
        if ch.is_whitespace()
            || ch.is_control()
            || matches!(ch, '<' | '>' | '"' | '\'' | '`' | '\\')
            || is_box_drawing_char(ch)
        {
            break;
        }
        end = idx + ch.len_utf8();
    }
    end
}

fn is_terminal_word_char(ch: char) -> bool {
    ch.is_alphanumeric() || matches!(ch, '_' | '-' | '.' | '/' | '~' | ':' | '@' | '+')
}

fn logical_line_row_range(
    screen: &mut vt100::Screen,
    row: u32,
    scrollback_len: u32,
    total_rows: u32,
    cols: u16,
) -> (u32, u32) {
    let mut first_row = row;
    while first_row > 0 {
        let (_, _, wrapped) = read_terminal_row(screen, first_row - 1, scrollback_len, cols);
        if !wrapped {
            break;
        }
        first_row -= 1;
    }

    let mut last_row = row;
    while last_row + 1 < total_rows {
        let (_, _, wrapped) = read_terminal_row(screen, last_row, scrollback_len, cols);
        if !wrapped {
            break;
        }
        last_row += 1;
    }

    (first_row, last_row)
}

/// Selects the full logical line (joining soft-wrapped rows) at `row`.
pub fn logical_line_selection_at(
    screen: &mut vt100::Screen,
    row: u32,
) -> Option<((u32, u16), (u32, u16))> {
    let (screen_rows, screen_cols) = screen.size();
    let cols = screen_cols.get();
    let scrollback_len = u32::try_from(screen.scrollback_len()).unwrap_or(u32::MAX);
    let total_rows = scrollback_len.saturating_add(u32::from(screen_rows.get()));
    if row >= total_rows || cols == 0 {
        return None;
    }
    let (first_row, last_row) =
        logical_line_row_range(screen, row, scrollback_len, total_rows, cols);
    screen.set_scrollback(0);
    Some(((first_row, 0), (last_row, cols.saturating_sub(1))))
}

/// Selects the word (identifier, commit SHA, path, IP) under `(row, col)`.
pub fn word_selection_at(
    screen: &mut vt100::Screen,
    row: u32,
    col: u16,
) -> Option<((u32, u16), (u32, u16))> {
    let (screen_rows, screen_cols) = screen.size();
    let cols = screen_cols.get();
    let scrollback_len = u32::try_from(screen.scrollback_len()).unwrap_or(u32::MAX);
    let total_rows = scrollback_len.saturating_add(u32::from(screen_rows.get()));
    if row >= total_rows || col >= cols {
        return None;
    }
    let (first_row, last_row) =
        logical_line_row_range(screen, row, scrollback_len, total_rows, cols);

    let mut cells: Vec<(u32, u16, char)> = Vec::new();
    let mut target_idx = None;
    for r in first_row..=last_row {
        let grid_row = logical_row_grid_index(screen, r, scrollback_len);
        for c in 0..cols {
            let ch = screen
                .cell(grid_row, c)
                .and_then(|cell| {
                    if cell.has_contents() {
                        cell.contents().chars().next()
                    } else {
                        Some(' ')
                    }
                })
                .unwrap_or(' ');
            if r == row && c == col {
                target_idx = Some(cells.len());
            }
            cells.push((r, c, ch));
        }
    }
    screen.set_scrollback(0);

    let idx = target_idx?;
    let target_ch = cells[idx].2;
    if !is_terminal_word_char(target_ch) {
        return Some(((row, col), (row, col)));
    }
    let mut start_idx = idx;
    while start_idx > 0 && is_terminal_word_char(cells[start_idx - 1].2) {
        start_idx -= 1;
    }
    let mut end_idx = idx;
    while end_idx + 1 < cells.len() && is_terminal_word_char(cells[end_idx + 1].2) {
        end_idx += 1;
    }
    Some((
        (cells[start_idx].0, cells[start_idx].1),
        (cells[end_idx].0, cells[end_idx].1),
    ))
}

fn joined_logical_line_at(
    screen: &mut vt100::Screen,
    row: u32,
    col: u16,
) -> Option<(String, usize)> {
    let (screen_rows, screen_cols) = screen.size();
    let cols = screen_cols.get();
    let scrollback_len = u32::try_from(screen.scrollback_len()).unwrap_or(u32::MAX);
    let total_rows = scrollback_len.saturating_add(u32::from(screen_rows.get()));
    if row >= total_rows || col >= cols {
        return None;
    }
    let (seg_start, seg_end) = pane_column_bounds(screen, row, col, scrollback_len, cols)?;

    // Walk backward across rows whose final column is non-empty (wrapped lines).
    let mut first_row = row;
    while first_row > 0 {
        let Some(prev) = read_terminal_row_segment(
            screen,
            first_row - 1,
            scrollback_len,
            seg_start,
            seg_end,
            cols,
        ) else {
            break;
        };
        if !prev.edge_wrapped {
            break;
        }
        first_row -= 1;
    }

    let mut joined = String::new();
    let mut target_offset = None;
    let mut r = first_row;
    while r < total_rows {
        let Some(seg) =
            read_terminal_row_segment(screen, r, scrollback_len, seg_start, seg_end, cols)
        else {
            break;
        };
        let row_base = joined.len();
        if r == row {
            let rel = seg
                .col_offsets
                .get(usize::from(col - seg_start))
                .copied()
                .unwrap_or(seg.text.len());
            target_offset = Some(row_base + rel);
        }
        if seg.edge_wrapped {
            joined.push_str(&seg.text);
            r += 1;
        } else {
            joined.push_str(seg.text.trim_end());
            break;
        }
    }
    screen.set_scrollback(0);
    target_offset.map(|offset| (joined, offset))
}

fn can_continue_url(prev_trimmed: &str, next_trimmed: &str, seg_len: usize) -> bool {
    if prev_trimmed.is_empty() || next_trimmed.is_empty() {
        return false;
    }
    if next_trimmed.starts_with("https://") || next_trimmed.starts_with("http://") {
        return false;
    }
    let Some(first_next_char) = next_trimmed.chars().next() else {
        return false;
    };
    if matches!(
        first_next_char,
        '<' | '>' | '"' | '\'' | '`' | '\\' | '[' | '(' | '$' | '•' | '●' | '❯'
    ) || is_box_drawing_char(first_next_char)
    {
        return false;
    }
    let next_token_len = url_end_offset(next_trimmed);
    if next_token_len == 0 {
        return false;
    }

    let last_prev_token = prev_trimmed
        .rsplit(char::is_whitespace)
        .next()
        .unwrap_or("");
    if last_prev_token.is_empty() {
        return false;
    }
    let Some(last_prev_char) = prev_trimmed.chars().next_back() else {
        return false;
    };
    if matches!(last_prev_char, ')' | ']' | '}' | '"' | '\'' | '>' | '`') {
        return false;
    }
    let prev_looks_url_like = last_prev_token.contains("://")
        || last_prev_token.contains('/')
        || last_prev_token.contains('=')
        || last_prev_token.contains('&')
        || last_prev_token.contains('?')
        || last_prev_token.contains('%')
        || last_prev_token.contains('_')
        || last_prev_token.contains('-')
        || last_prev_token.contains('.')
        || last_prev_token.len() >= 40;
    if !prev_looks_url_like {
        return false;
    }

    let explicit_url_break = matches!(
        last_prev_char,
        '&' | '?' | '=' | '/' | '-' | '_' | '%' | '+' | '#' | '~'
    ) || (last_prev_char == ':' && last_prev_token.contains("://"))
        || matches!(first_next_char, '&' | '?' | '=' | '/' | '%' | '#');
    if explicit_url_break {
        return true;
    }

    let next_token = &next_trimmed[..next_token_len];
    let next_is_single_token = next_trimmed[next_token_len..].trim().is_empty();
    let prev_cols = prev_trimmed.chars().count();
    let near_edge = prev_cols + 12 >= seg_len || prev_cols >= 50;
    let next_has_url_syntax = next_token.contains('/')
        || next_token.contains('=')
        || next_token.contains('&')
        || next_token.contains('?')
        || next_token.contains('#')
        || next_token.contains('%')
        || next_token.contains('_')
        || next_token.contains('-')
        || next_token.contains('.')
        || next_token.bytes().any(|b| b.is_ascii_digit());

    near_edge && (next_is_single_token || next_has_url_syntax)
}

fn joined_url_logical_line_at(
    screen: &mut vt100::Screen,
    row: u32,
    col: u16,
    reach: u32,
) -> Option<(String, usize)> {
    let (screen_rows, screen_cols) = screen.size();
    let cols = screen_cols.get();
    let scrollback_len = u32::try_from(screen.scrollback_len()).unwrap_or(u32::MAX);
    let total_rows = scrollback_len.saturating_add(u32::from(screen_rows.get()));
    if row >= total_rows || col >= cols {
        return None;
    }
    let (seg_start, seg_end) = pane_column_bounds(screen, row, col, scrollback_len, cols)?;
    let seg_len = usize::from(seg_end - seg_start);

    let mut curr_seg =
        read_terminal_row_segment(screen, row, scrollback_len, seg_start, seg_end, cols)?;
    let mut first_row = row;
    while first_row > 0 && row - first_row < reach {
        let Some(prev) = read_terminal_row_segment(
            screen,
            first_row - 1,
            scrollback_len,
            seg_start,
            seg_end,
            cols,
        ) else {
            break;
        };
        if prev.edge_wrapped
            || can_continue_url(prev.text.trim_end(), curr_seg.text.trim_start(), seg_len)
        {
            curr_seg = prev;
            first_row -= 1;
        } else {
            break;
        }
    }

    let mut joined = String::new();
    let mut target_offset = None;
    let mut prev_was_url_cont = false;
    let mut prev_edge_with_indent = false;
    let mut r = first_row;
    while r < total_rows && r <= row.saturating_add(reach) {
        let Some(seg) =
            read_terminal_row_segment(screen, r, scrollback_len, seg_start, seg_end, cols)
        else {
            break;
        };
        let next_seg = if r + 1 < total_rows {
            read_terminal_row_segment(screen, r + 1, scrollback_len, seg_start, seg_end, cols)
        } else {
            None
        };
        let continues_via_edge = seg.edge_wrapped && next_seg.is_some();
        let continues_via_url = !continues_via_edge
            && next_seg.as_ref().is_some_and(|next| {
                can_continue_url(seg.text.trim_end(), next.text.trim_start(), seg_len)
            });

        let has_leading_ws = seg.text.starts_with(char::is_whitespace);
        let leading_ws = if prev_was_url_cont || (prev_edge_with_indent && has_leading_ws) {
            seg.text.len() - seg.text.trim_start().len()
        } else {
            0
        };
        let slice = if continues_via_edge {
            &seg.text[leading_ws..]
        } else {
            seg.text[leading_ws..].trim_end()
        };

        if r == row {
            let rel = seg
                .col_offsets
                .get(usize::from(col - seg_start))
                .copied()
                .unwrap_or(seg.text.len());
            if rel < leading_ws {
                screen.set_scrollback(0);
                return None;
            }
            let adj_rel = rel - leading_ws;
            if adj_rel > slice.len() {
                screen.set_scrollback(0);
                return None;
            }
            target_offset = Some(joined.len() + adj_rel);
        }

        joined.push_str(slice);
        if continues_via_edge || continues_via_url {
            prev_was_url_cont = continues_via_url;
            prev_edge_with_indent = continues_via_edge && has_leading_ws;
            r += 1;
        } else {
            break;
        }
    }
    screen.set_scrollback(0);
    target_offset.map(|offset| (joined, offset))
}

/// Which link kinds the grid's handlers can act on, and the check a path token has to pass before
/// it counts as a link. A file token with no check counts for nothing: the grid would be offering
/// a link it cannot verify.
#[derive(Clone)]
struct LinkProbe {
    check_url: bool,
    check_file: bool,
    local_path_check: Option<TerminalLocalPathCheck>,
}

/// Resolves an OSC 8 / plain HTTP(S) URL or local file path under `(row, col)`.
fn link_target_at_cell(
    screen: &TerminalScreenSource,
    osc8_links: Option<&Osc8Snapshot>,
    row: u32,
    col: u16,
    probe: &LinkProbe,
) -> Option<TerminalLinkTarget> {
    if probe.check_url
        && let Some(url) = screen.with_screen_mut(|guard| {
            osc8_links
                .and_then(|links| links.url_at_cell_on_screen(guard, row, col))
                .or_else(|| url_at_cell(guard, row, col))
        })
    {
        return Some(TerminalLinkTarget::Url(url));
    }
    if probe.check_file
        && let Some(path) = screen.with_screen_mut(|guard| file_path_at_cell(guard, row, col))
        // Fail closed: with no check the grid cannot tell a path that exists from a token that
        // only reads like one, so the token stays ordinary text.
        && probe.local_path_check.as_ref().is_some_and(|check| check(&path))
    {
        return Some(TerminalLinkTarget::File(path));
    }
    None
}

/// Returns the `http://` or `https://` URL under `(row, col)`, joining soft-wrapped terminal rows.
pub fn url_at_cell(screen: &mut vt100::Screen, row: u32, col: u16) -> Option<String> {
    url_within(screen, row, col, u32::MAX)
}

/// [`url_at_cell`], following a wrapped URL at most `reach` rows up and down.
fn url_within(screen: &mut vt100::Screen, row: u32, col: u16, reach: u32) -> Option<String> {
    let (joined, target) = joined_url_logical_line_at(screen, row, col, reach)?;
    let mut search_from = 0;
    while search_from < joined.len() {
        let rest = &joined[search_from..];
        let rel_start = match (rest.find("https://"), rest.find("http://")) {
            (Some(a), Some(b)) => a.min(b),
            (Some(a), None) => a,
            (None, Some(b)) => b,
            (None, None) => break,
        };
        let start = search_from + rel_start;
        let raw_end = start + url_end_offset(&joined[start..]);
        let candidate = trim_trailing_url_punctuation(&joined[start..raw_end]);
        let end = start + candidate.len();
        if target >= start && target < end && oxide_core::validate_terminal_url(candidate).is_ok() {
            return Some(candidate.to_string());
        }
        search_from = raw_end.max(start + 1);
    }
    None
}

/// How far a link scan follows a wrapped URL, which bounds its work on very long lines.
const SCAN_URL_REACH: u32 = 32;

/// Every `http` or `https` URL from the absolute row `from` down, scrollback included, in reading
/// order. A URL that may run onto the next row is listed both as its row shows it and joined,
/// since only whoever asks GitHub can tell which one is real.
pub fn urls_from_row(screen: &mut vt100::Screen, from: u32) -> Vec<String> {
    let (rows, cols) = screen.size();
    let cols = cols.get();
    let scrollback_len = u32::try_from(screen.scrollback_len()).unwrap_or(u32::MAX);
    let total_rows = scrollback_len.saturating_add(u32::from(rows.get()));
    let mut urls: Vec<String> = Vec::new();
    for row in from..total_rows {
        let Some(segment) = read_terminal_row_segment(screen, row, scrollback_len, 0, cols, cols)
        else {
            continue;
        };
        let cut = segment
            .edge_wrapped
            .then(|| cut_scheme_at(&segment.text))
            .flatten();
        let mut matches = segment
            .text
            .match_indices("http")
            .map(|(at, _)| at)
            .chain(cut)
            .peekable();
        while let Some(at) = matches.next() {
            // Only the last of a row can run onto the next one.
            let is_last = matches.peek().is_none();
            let Some(col) = segment.col_offsets.iter().position(|offset| *offset == at) else {
                continue;
            };
            let Ok(col) = u16::try_from(col) else {
                continue;
            };
            let as_shown = (!segment.edge_wrapped || !is_last).then(|| {
                let rest = &segment.text[at..];
                trim_trailing_url_punctuation(&rest[..url_end_offset(rest)]).to_string()
            });
            let joined = is_last
                .then(|| url_within(screen, row, col, SCAN_URL_REACH))
                .flatten();
            for url in as_shown.into_iter().chain(joined) {
                if oxide_core::validate_terminal_url(&url).is_ok() && !urls.contains(&url) {
                    urls.push(url);
                }
            }
        }
    }
    screen.set_scrollback(0);
    urls
}

/// Whether a wrapped row ends part way through `http`, so its URL only reads once joined.
fn cut_scheme_at(text: &str) -> Option<usize> {
    ["htt", "ht", "h"]
        .iter()
        .find(|start| text.ends_with(*start))
        .map(|start| text.len() - start.len())
}

/// Returns a local file path token under `(row, col)` (stripping optional `:line` / `:line:col`
/// suffixes and surrounding quotes/punctuation), joining soft-wrapped terminal rows.
pub fn file_path_at_cell(screen: &mut vt100::Screen, row: u32, col: u16) -> Option<String> {
    let (joined, target) = joined_logical_line_at(screen, row, col)?;
    if target >= joined.len() {
        return None;
    }
    let bytes = joined.as_bytes();
    if bytes[target].is_ascii_whitespace() {
        return None;
    }
    let mut start = target;
    while start > 0 && !bytes[start - 1].is_ascii_whitespace() {
        start -= 1;
    }
    let mut end = target;
    while end < bytes.len() && !bytes[end].is_ascii_whitespace() {
        end += 1;
    }
    let raw = &joined[start..end];
    let trimmed = raw
        .trim_end_matches([',', ';', '.', ':'])
        .trim_matches(['"', '\'', '`', '(', ')', '[', ']', '<', '>']);
    if trimmed.is_empty() || trimmed.contains("://") {
        return None;
    }
    let stripped = strip_line_col_suffix(trimmed);
    if looks_like_file_path(stripped) {
        Some(stripped.to_string())
    } else {
        None
    }
}

fn strip_line_col_suffix(token: &str) -> &str {
    let mut s = token;
    for _ in 0..2 {
        let Some((prefix, tail)) = s.rsplit_once(':') else {
            break;
        };
        if !tail.is_empty() && tail.bytes().all(|b| b.is_ascii_digit()) && !prefix.is_empty() {
            // Preserve Windows drive letters like `C:`.
            if prefix.len() == 1 && prefix.as_bytes()[0].is_ascii_alphabetic() {
                break;
            }
            s = prefix;
        } else {
            break;
        }
    }
    s
}

fn looks_like_file_path(token: &str) -> bool {
    if token.is_empty() || token.chars().any(char::is_control) {
        return false;
    }
    // Only digits, dots and slashes is a number, a ratio or a date (`10/20`, `1.5`), never a path.
    if token
        .bytes()
        .all(|b| b.is_ascii_digit() || b == b'.' || b == b'/')
    {
        return false;
    }
    if token.starts_with('/')
        || token.starts_with("./")
        || token.starts_with("../")
        || token.starts_with("~/")
        || token.starts_with("\\\\")
        || (token.len() >= 3
            && token.as_bytes()[0].is_ascii_alphabetic()
            && token.as_bytes()[1] == b':'
            && (token.as_bytes()[2] == b'\\' || token.as_bytes()[2] == b'/'))
    {
        return true;
    }
    if token.contains('/') || token.contains('\\') {
        return true;
    }
    // Plain filename with extension like `Cargo.toml` or `main.rs`.
    if let Some((stem, ext)) = token.rsplit_once('.') {
        return !stem.is_empty()
            && !ext.is_empty()
            && ext.len() <= 12
            && ext.bytes().all(|b| b.is_ascii_alphanumeric());
    }
    false
}

/// Maximum byte length accepted for an OSC 8 hyperlink URL payload (ADR-0016).
pub const MAX_OSC8_URL_BYTES: usize = 4096;
const MAX_OSC8_SPANS: usize = 512;

/// Validates an OSC 8 hyperlink URL payload: UTF-8, bounded length, and `http://` or `https://`
/// with no whitespace, control characters, or embedded credentials.
pub fn validate_osc8_url(raw: &[u8]) -> Option<String> {
    if raw.is_empty() || raw.len() > MAX_OSC8_URL_BYTES {
        return None;
    }
    let s = std::str::from_utf8(raw).ok()?;
    oxide_core::validate_terminal_url(s)
        .ok()
        .map(str::to_string)
}

/// Maximum number of terminal rows a single OSC 8 span may cover.
const MAX_OSC8_SPAN_ROWS: u64 = 16;

fn append_osc8_row_slice(
    screen: &vt100::Screen,
    grid_row: u16,
    col_start: u16,
    col_end: u16,
    out: &mut String,
) {
    for c in col_start..col_end {
        if let Some(cell) = screen.cell(grid_row, c) {
            if !cell.is_wide_continuation() {
                if cell.has_contents() {
                    out.push_str(cell.contents());
                } else {
                    out.push(' ');
                }
            }
        } else {
            out.push(' ');
        }
    }
}

fn read_osc8_span_text_visible(
    screen: &vt100::Screen,
    scrolled_off: u64,
    start_abs_row: u64,
    start_col: u16,
    end_abs_row: u64,
    end_col: u16,
) -> Option<String> {
    if end_abs_row.saturating_sub(start_abs_row) > MAX_OSC8_SPAN_ROWS {
        return None;
    }
    let scrollback_len = u64::try_from(screen.scrollback_len()).unwrap_or(0);
    let (screen_rows, screen_cols) = screen.size();
    let cols = screen_cols.get();
    let visible_start = scrolled_off.saturating_add(scrollback_len);
    let visible_end = visible_start.saturating_add(u64::from(screen_rows.get()));
    if start_abs_row < visible_start || end_abs_row >= visible_end {
        return None;
    }

    let mut out = String::new();
    for abs_r in start_abs_row..=end_abs_row {
        if abs_r > start_abs_row {
            out.push('\n');
        }
        let grid_row = u16::try_from(abs_r - visible_start).ok()?;
        let col_start = if abs_r == start_abs_row { start_col } else { 0 };
        let col_end = if abs_r == end_abs_row {
            end_col.min(cols)
        } else {
            cols
        };
        append_osc8_row_slice(screen, grid_row, col_start, col_end, &mut out);
    }
    Some(out)
}

fn read_osc8_span_text_mut(
    screen: &mut vt100::Screen,
    scrolled_off: u64,
    start_abs_row: u64,
    start_col: u16,
    end_abs_row: u64,
    end_col: u16,
) -> Option<String> {
    if end_abs_row.saturating_sub(start_abs_row) > MAX_OSC8_SPAN_ROWS {
        return None;
    }
    let start_row = u32::try_from(start_abs_row.checked_sub(scrolled_off)?).ok()?;
    let end_row = u32::try_from(end_abs_row.checked_sub(scrolled_off)?).ok()?;
    let scrollback_len = u32::try_from(screen.scrollback_len()).unwrap_or(u32::MAX);
    let (screen_rows, screen_cols) = screen.size();
    let cols = screen_cols.get();
    let total_rows = scrollback_len.saturating_add(u32::from(screen_rows.get()));
    if end_row >= total_rows {
        return None;
    }

    let mut out = String::new();
    for r in start_row..=end_row {
        if r > start_row {
            out.push('\n');
        }
        let grid_row = logical_row_grid_index(screen, r, scrollback_len);
        let col_start = if r == start_row { start_col } else { 0 };
        let col_end = if r == end_row {
            end_col.min(cols)
        } else {
            cols
        };
        append_osc8_row_slice(screen, grid_row, col_start, col_end, &mut out);
    }
    screen.set_scrollback(0);
    Some(out)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Osc8Span {
    pub url: String,
    pub alt_screen: bool,
    pub start_abs_row: u64,
    pub start_col: u16,
    pub end_abs_row: u64,
    pub end_col: u16,
    pub expected_text: Option<String>,
}

impl Osc8Span {
    pub fn contains(&self, alt_screen: bool, abs_row: u64, col: u16) -> bool {
        if self.alt_screen != alt_screen
            || abs_row < self.start_abs_row
            || abs_row > self.end_abs_row
        {
            return false;
        }
        if self.start_abs_row == self.end_abs_row {
            col >= self.start_col && col < self.end_col
        } else if abs_row == self.start_abs_row {
            col >= self.start_col
        } else if abs_row == self.end_abs_row {
            col < self.end_col
        } else {
            true
        }
    }
}

#[derive(Debug, Clone)]
struct OpenOsc8 {
    url: String,
    alt_screen: bool,
    start_abs_row: u64,
    start_col: u16,
}

/// Snapshot of OSC 8 hyperlinks for a `vt100::Screen` at render/click time.
#[derive(Debug, Clone, Default)]
pub struct Osc8Snapshot {
    alt_screen: bool,
    scrolled_off: u64,
    spans: Vec<Osc8Span>,
}

impl Osc8Snapshot {
    /// Returns the validated OSC 8 URL at logical `(row, col)`, ignoring spans whose underlying
    /// screen cells have been overwritten, cleared, or scrolled by a TUI sub-region.
    pub fn url_at_cell_on_screen(
        &self,
        screen: &mut vt100::Screen,
        row: u32,
        col: u16,
    ) -> Option<String> {
        let abs_row = self.scrolled_off.saturating_add(u64::from(row));
        for span in self.spans.iter().rev() {
            if !span.contains(self.alt_screen, abs_row, col) {
                continue;
            }
            if let Some(expected) = &span.expected_text {
                if expected.trim().is_empty() {
                    continue;
                }
                let current = read_osc8_span_text_mut(
                    screen,
                    self.scrolled_off,
                    span.start_abs_row,
                    span.start_col,
                    span.end_abs_row,
                    span.end_col,
                );
                if current.as_deref() != Some(expected.as_str()) {
                    continue;
                }
            }
            return Some(span.url.clone());
        }
        None
    }
}

/// Tracks OSC 8 hyperlink spans across primary/alternate screens and scrollback eviction.
#[derive(Debug, Default)]
pub struct Osc8Tracker {
    scrolled_off_primary: u64,
    scrolled_off_alt: u64,
    open: Option<OpenOsc8>,
    spans: VecDeque<Osc8Span>,
}

impl Osc8Tracker {
    fn scrolled_off_for(&self, alt_screen: bool) -> u64 {
        if alt_screen {
            self.scrolled_off_alt
        } else {
            self.scrolled_off_primary
        }
    }

    fn current_abs_row(&self, screen: &vt100::Screen) -> u64 {
        let scrolled_off = self.scrolled_off_for(screen.alternate_screen());
        let scrollback = u64::try_from(screen.scrollback_len()).unwrap_or(0);
        let cursor_row = u64::from(screen.cursor_position().0);
        scrolled_off
            .saturating_add(scrollback)
            .saturating_add(cursor_row)
    }

    /// Processes an OSC 8 sequence (`\x1b]8;params;url\x07` or `\x1b]8;;\x07`).
    pub fn handle_osc8(&mut self, screen: &mut vt100::Screen, params: &[&[u8]]) {
        let alt_screen = screen.alternate_screen();
        let end_abs_row = self.current_abs_row(screen);
        let end_col = screen.cursor_position().1;

        if let Some(open) = self.open.take()
            && open.alt_screen == alt_screen
            && (end_abs_row, end_col) > (open.start_abs_row, open.start_col)
        {
            let scrolled_off = self.scrolled_off_for(alt_screen);
            let expected_text = read_osc8_span_text_mut(
                screen,
                scrolled_off,
                open.start_abs_row,
                open.start_col,
                end_abs_row,
                end_col,
            );
            if expected_text
                .as_deref()
                .is_some_and(|text| !text.trim().is_empty())
            {
                if self.spans.len() >= MAX_OSC8_SPANS {
                    self.spans.pop_front();
                }
                self.spans.push_back(Osc8Span {
                    url: open.url,
                    alt_screen: open.alt_screen,
                    start_abs_row: open.start_abs_row,
                    start_col: open.start_col,
                    end_abs_row,
                    end_col,
                    expected_text,
                });
            }
        }

        let [_tag, _link_params, url_parts @ ..] = params else {
            return;
        };
        let raw_url = url_parts.join(&b';');
        if let Some(url) = validate_osc8_url(&raw_url) {
            self.open = Some(OpenOsc8 {
                url,
                alt_screen,
                start_abs_row: end_abs_row,
                start_col: end_col,
            });
        }
    }

    /// Records a row evicted from the top of scrollback so logical row coordinates stay exact.
    pub fn on_scroll(&mut self, alternate_screen: bool) {
        if alternate_screen {
            self.scrolled_off_alt = self.scrolled_off_alt.saturating_add(1);
        } else {
            self.scrolled_off_primary = self.scrolled_off_primary.saturating_add(1);
        }
    }

    /// Captures a lightweight snapshot for `TerminalGridElement` hit-testing.
    pub fn snapshot(&self, screen: &vt100::Screen) -> Osc8Snapshot {
        let alt_screen = screen.alternate_screen();
        let scrolled_off = self.scrolled_off_for(alt_screen);
        let mut spans: Vec<Osc8Span> = self
            .spans
            .iter()
            .filter(|s| s.alt_screen == alt_screen)
            .cloned()
            .collect();
        if let Some(open) = &self.open
            && open.alt_screen == alt_screen
        {
            let end_abs_row = self.current_abs_row(screen);
            let end_col = screen.cursor_position().1;
            if (end_abs_row, end_col) > (open.start_abs_row, open.start_col)
                && let Some(expected_text) = read_osc8_span_text_visible(
                    screen,
                    scrolled_off,
                    open.start_abs_row,
                    open.start_col,
                    end_abs_row,
                    end_col,
                )
                && !expected_text.trim().is_empty()
            {
                spans.push(Osc8Span {
                    url: open.url.clone(),
                    alt_screen,
                    start_abs_row: open.start_abs_row,
                    start_col: open.start_col,
                    end_abs_row,
                    end_col,
                    expected_text: Some(expected_text),
                });
            }
        }
        Osc8Snapshot {
            alt_screen,
            scrolled_off,
            spans,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cursor_view::{TerminalCursor, painted_cursor};
    use std::num::NonZeroU16;

    fn nz(v: u16) -> NonZeroU16 {
        NonZeroU16::new(v.max(1)).unwrap()
    }

    #[test]
    fn encodes_sgr_and_legacy_mouse_events() {
        let no_mods = Modifiers::default();
        assert_eq!(
            encode_mouse_event(
                vt100::MouseProtocolMode::None,
                vt100::MouseProtocolEncoding::Sgr,
                TerminalMouseKind::Down(MouseButton::Left),
                4,
                9,
                no_mods,
            ),
            None
        );

        assert_eq!(
            encode_mouse_event(
                vt100::MouseProtocolMode::PressRelease,
                vt100::MouseProtocolEncoding::Sgr,
                TerminalMouseKind::Down(MouseButton::Left),
                4,
                9,
                no_mods,
            ),
            Some(b"\x1b[<0;10;5M".to_vec())
        );

        assert_eq!(
            encode_mouse_event(
                vt100::MouseProtocolMode::PressRelease,
                vt100::MouseProtocolEncoding::Sgr,
                TerminalMouseKind::Up(MouseButton::Left),
                4,
                9,
                no_mods,
            ),
            Some(b"\x1b[<0;10;5m".to_vec())
        );

        assert_eq!(
            encode_mouse_event(
                vt100::MouseProtocolMode::ButtonMotion,
                vt100::MouseProtocolEncoding::Sgr,
                TerminalMouseKind::Move(Some(MouseButton::Left)),
                1,
                2,
                no_mods,
            ),
            Some(b"\x1b[<32;3;2M".to_vec())
        );

        assert_eq!(
            encode_mouse_event(
                vt100::MouseProtocolMode::Press,
                vt100::MouseProtocolEncoding::Default,
                TerminalMouseKind::Down(MouseButton::Right),
                0,
                0,
                no_mods,
            ),
            Some(vec![0x1b, b'[', b'M', 2 + 32, 33, 33])
        );

        let shift_mods = Modifiers {
            shift: true,
            ..Default::default()
        };
        assert_eq!(
            encode_mouse_event(
                vt100::MouseProtocolMode::AnyMotion,
                vt100::MouseProtocolEncoding::Sgr,
                TerminalMouseKind::Down(MouseButton::Left),
                0,
                0,
                shift_mods,
            ),
            None
        );
    }

    #[test]
    fn content_metrics_cover_empty_positioned_and_cursor_extended_screens() {
        let mut parser = vt100::Parser::new(nz(20), nz(40), 100);
        let empty = terminal_content_metrics(parser.screen(), false);
        assert!(!empty.has_visible);
        assert_eq!(empty.first_row, 0);
        assert_eq!(empty.total_rows, 1);
        assert_eq!(empty.has_visible, has_visible_content(parser.screen()));
        assert_eq!(empty.first_row, first_content_row(parser.screen(), false));
        assert_eq!(empty.total_rows, total_content_rows(parser.screen(), false));

        parser.process(b"\x1b[2J\x1b[13;1HOpenCode");
        let positioned = terminal_content_metrics(parser.screen(), false);
        assert!(positioned.has_visible);
        assert_eq!(positioned.first_row, 12);
        assert_eq!(positioned.total_rows, 13);
        assert_eq!(positioned.has_visible, has_visible_content(parser.screen()));
        assert_eq!(
            positioned.first_row,
            first_content_row(parser.screen(), false)
        );
        assert_eq!(
            positioned.total_rows,
            total_content_rows(parser.screen(), false)
        );

        parser.process(b"\x1b[2J\x1b[5;1Hfoo\x1b[10;1H");
        let with_cursor = terminal_content_metrics(parser.screen(), true);
        assert!(with_cursor.has_visible);
        assert_eq!(with_cursor.first_row, 4);
        assert_eq!(with_cursor.total_rows, 10);
        assert_eq!(
            with_cursor.has_visible,
            has_visible_content(parser.screen())
        );
        assert_eq!(
            with_cursor.first_row,
            first_content_row(parser.screen(), true)
        );
        assert_eq!(
            with_cursor.total_rows,
            total_content_rows(parser.screen(), true)
        );
    }

    #[test]
    fn counts_scrollback_and_visible_content_accurately() {
        let mut parser = vt100::Parser::new(nz(4), nz(20), 100);
        assert!(!has_visible_content(parser.screen()));
        assert_eq!(total_content_rows(parser.screen(), false), 1);

        for i in 0..10 {
            parser.process(format!("line {i}\r\n").as_bytes());
        }
        assert!(has_visible_content(parser.screen()));
        assert!(parser.screen().scrollback_len() > 0);
        let total = total_content_rows(parser.screen(), false);
        assert!(total >= 10, "expected >= 10 total rows, got {total}");

        let mut screen = parser.screen().clone();
        let text = selected_text(&mut screen, ((0, 0), (0, 6)));
        assert_eq!(text, "line 0");
        assert_eq!(screen.scrollback(), 0);
    }

    #[test]
    fn first_content_row_trims_leading_blank_rows_and_preserves_selection() {
        let mut parser = vt100::Parser::new(nz(20), nz(40), 100);
        assert_eq!(first_content_row(parser.screen(), false), 0);

        // Program clears screen and positions output at row 13 (1-based) -> 0-based row 12.
        parser.process(b"\x1b[2J\x1b[13;1HOpenCode");
        assert_eq!(first_content_row(parser.screen(), false), 12);
        assert_eq!(total_content_rows(parser.screen(), false), 13);

        let mut screen = parser.screen().clone();
        assert_eq!(selected_text(&mut screen, ((12, 0), (12, 7))), "OpenCode");

        // With scrollback, first_content_row stays 0.
        let mut scroll_parser = vt100::Parser::new(nz(4), nz(20), 100);
        for i in 0..8 {
            scroll_parser.process(format!("line {i}\r\n").as_bytes());
        }
        assert!(scroll_parser.screen().scrollback_len() > 0);
        assert_eq!(first_content_row(scroll_parser.screen(), false), 0);
    }

    #[test]
    fn urls_from_row_reads_wrapped_links_and_several_on_a_row() {
        let (first, second) = (
            "https://github.com/o/r/pull/1",
            "https://github.com/octo/repo/pull/234",
        );
        // The second starts two columns before the edge, so the wrap cuts its scheme.
        for cols in [32, 40, 80] {
            let mut parser = vt100::Parser::new(nz(10), nz(cols), 100);
            parser.process(format!("{first} {second}\r\n").as_bytes());
            let found = urls_from_row(parser.screen_mut(), 0);
            assert!(found.iter().any(|url| url == first), "{cols}: {found:?}");
            assert!(found.iter().any(|url| url == second), "{cols}: {found:?}");
        }
    }

    #[test]
    fn url_at_cell_extracts_single_and_wrapped_urls() {
        let mut parser = vt100::Parser::new(nz(10), nz(40), 100);
        let long_url = "https://accounts.google.com/o/oauth2/auth?response_type=code&client_id=32555940559&scope=openid+email";
        parser.process(format!("Open: {long_url}\\n\\nOnce finished, enter code").as_bytes());
        let screen = parser.screen_mut();

        // Click on the first line of the wrapped URL (col 10) and on the wrapped continuation (row 1, col 5).
        assert_eq!(url_at_cell(screen, 0, 10).as_deref(), Some(long_url));
        assert_eq!(url_at_cell(screen, 1, 5).as_deref(), Some(long_url));
        // Click outside the URL ("Open:" at col 1, or "enter" on row 3).
        assert_eq!(url_at_cell(screen, 0, 1), None);
        assert_eq!(url_at_cell(screen, 3, 5), None);
    }

    #[test]
    fn url_at_cell_handles_tmux_split_panes_and_box_borders() {
        // 80-col screen with a vertical `│` pane divider at col 40.
        let mut parser = vt100::Parser::new(nz(10), nz(80), 0);
        // Left pane URL touches `│` on row 0 and continues on row 1.
        // Right pane URL starts after `│ ` on row 0 and wraps at col 79 onto row 1.
        let left_part1 = "https://example.com/left-pane/very-long-";
        let left_part2 = "path/continuation?foo=bar";
        let right_part1 = "https://example.com/right-pane/very-lo";
        let right_part2 = "ng/continuation?baz=qux";
        assert_eq!(left_part1.len(), 40);
        assert_eq!(right_part1.len(), 38);

        parser.process(
            format!(
                "\x1b[1;1H{left_part1}│ {right_part1}\
                 \x1b[2;1H{left_part2:<40}│ {right_part2}"
            )
            .as_bytes(),
        );
        let screen = parser.screen_mut();

        let expected_left = format!("{left_part1}{left_part2}");
        let expected_right = format!("{right_part1}{right_part2}");

        assert_eq!(
            url_at_cell(screen, 0, 5).as_deref(),
            Some(expected_left.as_str())
        );
        assert_eq!(
            url_at_cell(screen, 1, 5).as_deref(),
            Some(expected_left.as_str())
        );
        assert_eq!(
            url_at_cell(screen, 0, 45).as_deref(),
            Some(expected_right.as_str())
        );
        assert_eq!(
            url_at_cell(screen, 1, 45).as_deref(),
            Some(expected_right.as_str())
        );
        // Clicking the pane divider itself must not return a URL.
        assert_eq!(url_at_cell(screen, 0, 40), None);
    }

    #[test]
    fn url_at_cell_joins_indented_and_hard_wrapped_multiline_urls_without_joining_prose() {
        let mut parser = vt100::Parser::new(nz(12), nz(100), 0);
        parser.process(
            concat!(
                "│ https://github.com/getoxide/oxide/compare/main...fix/                 │\r\n",
                "│ multi-line-links?expand=1&tab=files&                                  │\r\n",
                "│ continuation=part3                                                    │\r\n",
                "\r\n",
                "Open https://example.com\r\n",
                "Then run cargo test\r\n",
                "https://example.com/first\r\n",
                "https://example.com/second\r\n",
            )
            .as_bytes(),
        );
        let screen = parser.screen_mut();

        let expected_box_url = "https://github.com/getoxide/oxide/compare/main...fix/multi-line-links?expand=1&tab=files&continuation=part3";
        assert_eq!(
            url_at_cell(screen, 0, 10).as_deref(),
            Some(expected_box_url)
        );
        assert_eq!(
            url_at_cell(screen, 1, 10).as_deref(),
            Some(expected_box_url)
        );
        assert_eq!(
            url_at_cell(screen, 2, 10).as_deref(),
            Some(expected_box_url)
        );
        // Clicking inside leading space before continuation on row 1 returns None.
        assert_eq!(url_at_cell(screen, 1, 1), None);

        // Prose on the next line must not be joined onto a short URL.
        assert_eq!(
            url_at_cell(screen, 4, 10).as_deref(),
            Some("https://example.com")
        );
        assert_eq!(url_at_cell(screen, 5, 2), None);

        // Consecutive separate URLs must not be joined.
        assert_eq!(
            url_at_cell(screen, 6, 10).as_deref(),
            Some("https://example.com/first")
        );
        assert_eq!(
            url_at_cell(screen, 7, 10).as_deref(),
            Some("https://example.com/second")
        );
    }

    #[gpui_kit::test]
    async fn non_ascii_spinner_cells_do_not_shift_following_columns(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        use gpui_kit::{IntoElement, Render};

        cx.update(|cx| {
            gpui_kit::init(cx);
            oxide_ui::theme::apply_theme(oxide_ui::theme::Appearance::default(), cx);
        });

        struct GridHarness {
            screen: Rc<RefCell<vt100::Screen>>,
            line_cache: LineShapeCache,
        }

        impl Render for GridHarness {
            fn render(
                &mut self,
                _: &mut Window,
                _: &mut gpui_kit::Context<Self>,
            ) -> impl IntoElement {
                TerminalGridElement::new("test-grid", Rc::clone(&self.screen))
                    .fill_height(true)
                    .line_cache(Rc::clone(&self.line_cache))
            }
        }

        let mut parser = vt100::Parser::new(nz(4), nz(40), 0);
        parser.process("⬝⬝■■■■■  esc interrupt".as_bytes());
        let screen = Rc::new(RefCell::new(parser.screen().clone()));
        let line_cache: LineShapeCache = Rc::new(RefCell::new(TerminalLineCache::default()));

        let (view, window) = cx.add_window_view(|_, _| GridHarness {
            screen: Rc::clone(&screen),
            line_cache: Rc::clone(&line_cache),
        });
        window.run_until_parked();

        let cols_frame1: Vec<u16> = {
            let cache = line_cache.borrow();
            cache
                .rows
                .get(&0)
                .expect("row 0 should be cached")
                .text_spans
                .iter()
                .map(|span| span.start_col)
                .collect()
        };
        assert_eq!(cols_frame1, vec![0, 1, 2, 3, 4, 5, 6, 7]);

        // Advance the animation frame so the number of `⬝` cells before `esc interrupt` changes.
        parser.process(b"\r");
        parser.process("■■■■■⬝⬝  esc interrupt".as_bytes());
        *screen.borrow_mut() = parser.screen().clone();
        line_cache.borrow_mut().clear();
        view.update(window, |_, cx| cx.notify());
        window.run_until_parked();

        let cols_frame2: Vec<u16> = {
            let cache = line_cache.borrow();
            cache
                .rows
                .get(&0)
                .expect("row 0 should be cached")
                .text_spans
                .iter()
                .map(|span| span.start_col)
                .collect()
        };
        assert_eq!(cols_frame2, vec![0, 1, 2, 3, 4, 5, 6, 7]);
    }

    /// A grid with its line cache, for tests that inspect shaped spans and painted output.
    struct UnderlineGridHarness {
        screen: Rc<RefCell<vt100::Screen>>,
        line_cache: LineShapeCache,
    }

    impl gpui_kit::Render for UnderlineGridHarness {
        fn render(
            &mut self,
            _: &mut Window,
            _: &mut gpui_kit::Context<Self>,
        ) -> impl gpui_kit::IntoElement {
            TerminalGridElement::new("underline-grid", Rc::clone(&self.screen))
                .fill_height(true)
                .line_cache(Rc::clone(&self.line_cache))
        }
    }

    /// Widths in terminal cells of every underline painted in the last frame.
    fn painted_underline_widths_in_cells(
        window: &mut gpui_kit::VisualTestContext,
        cell_width: Pixels,
    ) -> Vec<f32> {
        window.update(|window, _| {
            let scale = window.scale_factor();
            window
                .painted_underlines()
                .iter()
                .map(|underline| {
                    underline.bounds.size.width.as_f32() / scale / f32::from(cell_width)
                })
                .collect()
        })
    }

    #[gpui_kit::test]
    async fn underlined_spaces_still_shape_a_span_and_keep_their_underline(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            oxide_ui::assets::register_bundled_fonts(cx);
            oxide_ui::theme::apply_theme(oxide_ui::theme::Appearance::default(), cx);
        });

        let mut parser = vt100::Parser::new(nz(2), nz(20), 0);
        parser.process(b"\x1b[4m    \x1b[0m");
        let screen = Rc::new(RefCell::new(parser.screen().clone()));
        let line_cache: LineShapeCache = Rc::new(RefCell::new(TerminalLineCache::default()));

        let (_view, window) = cx.add_window_view(|_, _| UnderlineGridHarness {
            screen: Rc::clone(&screen),
            line_cache: Rc::clone(&line_cache),
        });
        window.run_until_parked();

        assert!(
            line_cache.borrow().first_shaped_span(0).is_some(),
            "a row of only underlined spaces must still shape a span, the way the cursor's glyph draws one",
        );
        let cell_width = window.update(|window, cx| terminal_cell_width(window, cx));
        let widths = painted_underline_widths_in_cells(window, cell_width);
        assert_eq!(widths.len(), 1, "{widths:?}");
        assert!(
            (widths[0] - 4.0).abs() < 0.25,
            "the underline covers all four spaces, got {:.2} cells",
            widths[0],
        );
    }

    #[gpui_kit::test]
    async fn an_underline_does_not_leak_onto_the_placeholder_of_a_custom_cell(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            oxide_ui::assets::register_bundled_fonts(cx);
            oxide_ui::theme::apply_theme(oxide_ui::theme::Appearance::default(), cx);
        });

        let mut parser = vt100::Parser::new(nz(2), nz(20), 0);
        parser.process("\x1b[4mhi\x1b[0m─x".as_bytes());
        let screen = Rc::new(RefCell::new(parser.screen().clone()));
        let line_cache: LineShapeCache = Rc::new(RefCell::new(TerminalLineCache::default()));

        let (_view, window) = cx.add_window_view(|_, _| UnderlineGridHarness {
            screen: Rc::clone(&screen),
            line_cache: Rc::clone(&line_cache),
        });
        window.run_until_parked();

        let cell_width = window.update(|window, cx| terminal_cell_width(window, cx));
        let widths = painted_underline_widths_in_cells(window, cell_width);
        assert_eq!(widths.len(), 1, "{widths:?}");
        assert!(
            (widths[0] - 2.0).abs() < 0.25,
            "the underline stops at `hi` and never reaches the `─` cell, got {:.2} cells",
            widths[0],
        );
    }

    /// The text of every shaped span in a cached row, in paint order.
    fn cached_row_texts(cache: &LineShapeCache, row: u32) -> Vec<String> {
        cache
            .borrow()
            .rows
            .get(&row)
            .unwrap_or_else(|| panic!("row {row} should be cached"))
            .text_spans
            .iter()
            .map(|span| (*span.shaped.text).to_string())
            .collect()
    }

    /// The cell width the grid measures for the terminal font, the unit every glyph is locked to.
    fn terminal_cell_width(window: &Window, cx: &App) -> Pixels {
        let theme = OxideTheme::read(cx);
        let style_spec = theme
            .appearance
            .font_style(oxide_ui::theme::FontRole::Terminal);
        let font_family: SharedString = theme
            .appearance
            .font_family(oxide_ui::theme::FontRole::Terminal)
            .to_string()
            .into();
        measure_cell_metrics(
            window,
            &font_family,
            px(f32::from(style_spec.size)),
            weight_from_u16(style_spec.weight),
            theme.palette.terminal_fg,
        )
        .width
    }

    /// Every glyph of a shaped span must sit on its own cell: GPUI places glyph `n` at
    /// `n * cell_width`, so a glyph left of that is drawn in the column before its character.
    fn assert_glyphs_on_the_cell_grid(cache: &LineShapeCache, rows: u32, cell_width: Pixels) {
        let cache = cache.borrow();
        let step = f32::from(cell_width);
        for row in 0..rows {
            let cached = cache
                .rows
                .get(&row)
                .unwrap_or_else(|| panic!("row {row} should be cached"));
            for span in &cached.text_spans {
                for (glyph_ix, glyph) in span
                    .shaped
                    .runs
                    .iter()
                    .flat_map(|run| run.glyphs.iter())
                    .enumerate()
                {
                    // GPUI's own force-width pass only corrects a glyph that drifts past a pixel.
                    let drift = f32::from(glyph.position.x) - step * glyph_ix as f32;
                    assert!(
                        drift.abs() <= 1.0,
                        "row {row}, span at column {}: glyph {glyph_ix} sits {drift:.2} px off its cell",
                        span.start_col,
                    );
                }
            }
        }
    }

    /// Every character of a shaped span must shape to a glyph of its own. A ligature
    /// merges several characters into one glyph, and GPUI places glyph `n` at
    /// `n * cell_width`, so every character past the merge lands left of its column.
    fn assert_one_glyph_per_character(cache: &LineShapeCache, rows: u32) {
        let cache = cache.borrow();
        for row in 0..rows {
            let cached = cache
                .rows
                .get(&row)
                .unwrap_or_else(|| panic!("row {row} should be cached"));
            for span in &cached.text_spans {
                let glyphs: usize = span.shaped.runs.iter().map(|run| run.glyphs.len()).sum();
                let text: &str = &span.shaped.text;
                let col = span.start_col;
                assert_eq!(
                    glyphs,
                    text.chars().count(),
                    "row {row}, span at column {col}: {text:?} merged glyphs",
                );
            }
        }
    }

    #[gpui_kit::test]
    async fn orphan_wide_continuations_and_zero_width_ascii_keep_the_cell_grid(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        use gpui_kit::{IntoElement, Render};

        cx.update(|cx| {
            gpui_kit::init(cx);
            oxide_ui::assets::register_bundled_fonts(cx);
            oxide_ui::theme::apply_theme(oxide_ui::theme::Appearance::default(), cx);
        });

        struct GridHarness {
            parser: Arc<Mutex<vt100::Parser<crate::model::TerminalQueryHandler>>>,
            line_cache: LineShapeCache,
        }

        impl Render for GridHarness {
            fn render(
                &mut self,
                _: &mut Window,
                _: &mut gpui_kit::Context<Self>,
            ) -> impl IntoElement {
                TerminalGridElement::new(
                    "alignment-grid",
                    TerminalScreenSource::Live(Arc::clone(&self.parser)),
                )
                .start_row(0)
                .content_rows(2)
                .line_cache(Rc::clone(&self.line_cache))
            }
        }

        let parser = Arc::new(Mutex::new(vt100::Parser::new_with_callbacks(
            nz(2),
            nz(40),
            0,
            crate::model::TerminalQueryHandler::default(),
        )));
        oxide_core::LockExt::lock_recover(&*parser)
            .process("A\x1b[4mB\x1b[24mC\x1b[1m中\x1b[22mD\x1b[6D".as_bytes());
        let line_cache: LineShapeCache = Rc::new(RefCell::new(TerminalLineCache::default()));
        let (_view, window) = cx.add_window_view(|_, _| GridHarness {
            parser: Arc::clone(&parser),
            line_cache: Rc::clone(&line_cache),
        });
        window.run_until_parked();
        let cell_width = window.update(|window, cx| terminal_cell_width(window, cx));
        assert_glyphs_on_the_cell_grid(&line_cache, 2, cell_width);
        assert_one_glyph_per_character(&line_cache, 2);
    }

    #[test]
    fn terminal_font_features_turn_off_every_ligature_feature() {
        let features = terminal_font_features();
        assert_eq!(features.is_calt_enabled(), Some(false));
        for tag in [b"calt", b"liga", b"clig", b"dlig"] {
            let tag = FontFeatureTag::expect_valid(*tag);
            assert_eq!(
                features
                    .tag_value_list()
                    .iter()
                    .find(|(candidate, _)| *candidate == tag)
                    .map(|(_, value)| *value),
                Some(0),
                "{tag} must be off, or a ligature font merges cells",
            );
        }
    }

    #[gpui_kit::test]
    async fn consecutive_dots_and_colour_runs_keep_one_glyph_per_cell(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        use gpui_kit::{IntoElement, Render};

        cx.update(|cx| {
            gpui_kit::init(cx);
            oxide_ui::assets::register_bundled_fonts(cx);
            oxide_ui::theme::apply_theme(oxide_ui::theme::Appearance::default(), cx);
        });

        struct GridHarness {
            screen: Rc<RefCell<vt100::Screen>>,
            line_cache: LineShapeCache,
        }

        impl Render for GridHarness {
            fn render(
                &mut self,
                _: &mut Window,
                _: &mut gpui_kit::Context<Self>,
            ) -> impl IntoElement {
                TerminalGridElement::new("dots-grid", Rc::clone(&self.screen))
                    .start_row(0)
                    .content_rows(4)
                    .line_cache(Rc::clone(&self.line_cache))
            }
        }

        let mut parser = vt100::Parser::new(nz(4), nz(40), 0);
        // The dots of `Generating...` carry their own colour, the way a highlight
        // animating across them splits the row into several runs. The last row mixes
        // the punctuation runs a programming font ligates, so a merge shows up here.
        parser.process(b"Generating\x1b[38;5;9m...\x1b[39m\r\n..\r\n...\r\na=>b!=c->d::e||f");
        let screen = Rc::new(RefCell::new(parser.screen().clone()));
        let line_cache: LineShapeCache = Rc::new(RefCell::new(TerminalLineCache::default()));

        let (_view, window) = cx.add_window_view(|_, _| GridHarness {
            screen: Rc::clone(&screen),
            line_cache: Rc::clone(&line_cache),
        });
        window.run_until_parked();

        assert_one_glyph_per_character(&line_cache, 4);
        let cell_width = window.update(|window, cx| terminal_cell_width(window, cx));
        assert_glyphs_on_the_cell_grid(&line_cache, 4, cell_width);
    }

    #[gpui_kit::test]
    async fn line_cache_is_dropped_when_the_screen_switches_under_a_stationary_cursor(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        use gpui_kit::{IntoElement, Render};

        cx.update(|cx| {
            gpui_kit::init(cx);
            oxide_ui::theme::apply_theme(oxide_ui::theme::Appearance::default(), cx);
        });

        struct GridHarness {
            screen: Rc<RefCell<vt100::Screen>>,
            line_cache: LineShapeCache,
        }

        impl Render for GridHarness {
            fn render(
                &mut self,
                _: &mut Window,
                _: &mut gpui_kit::Context<Self>,
            ) -> impl IntoElement {
                TerminalGridElement::new("alt-grid", Rc::clone(&self.screen))
                    .start_row(0)
                    .content_rows(1)
                    .show_cursor(true)
                    .line_cache(Rc::clone(&self.line_cache))
            }
        }

        let mut parser = vt100::Parser::new(nz(3), nz(20), 0);
        parser.process(b"abc");
        let screen = Rc::new(RefCell::new(parser.screen().clone()));
        let line_cache: LineShapeCache = Rc::new(RefCell::new(TerminalLineCache::default()));

        let (view, window) = cx.add_window_view(|_, _| GridHarness {
            screen: Rc::clone(&screen),
            line_cache: Rc::clone(&line_cache),
        });
        window.run_until_parked();

        let before = cached_row_texts(&line_cache, 0);
        assert_eq!(before.len(), 1, "{before:?}");
        assert!(before[0].starts_with("abc"), "{before:?}");

        // A TUI takes the alternate screen while the cursor stays where it was, so
        // nothing about the render changes between the two frames but the screen.
        // `\x1b[4G` puts the cursor back on the column it occupied before the switch.
        parser.process(b"\x1b[?1049h\x1b[4G");
        *screen.borrow_mut() = parser.screen().clone();
        view.update(window, |_, cx| cx.notify());
        window.run_until_parked();

        assert!(
            cached_row_texts(&line_cache, 0).is_empty(),
            "the alternate screen is blank, so the cached row must not survive it",
        );
    }

    #[gpui_kit::test]
    async fn moving_the_cursor_moves_the_block_without_reshaping_the_row(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            oxide_ui::theme::apply_theme(oxide_ui::theme::Appearance::default(), cx);
        });
        let (grid, window) = cx.add_window_view(|_, cx| CursorGrid::new(b"abc", cx));
        window.run_until_parked();

        let cell_width = window.update(|window, cx| terminal_cell_width(window, cx));
        let columns = |window: &mut gpui_kit::VisualTestContext| {
            painted_cursor(window)
                .iter()
                .map(|cursor| (f32::from(cursor.origin.x) / f32::from(cell_width)).round())
                .collect::<Vec<_>>()
        };
        assert_eq!(columns(window), [3.0]);
        let shaped = first_shaped_span(&grid.read_with(window, |grid, _| grid.line_cache.clone()));

        // Ctrl+arrow style word moves land the cursor elsewhere on the same row.
        grid.update(window, |grid, cx| grid.output(b"\x1b[6G", cx));
        window.run_until_parked();

        assert_eq!(columns(window), [5.0]);
        let line_cache = grid.read_with(window, |grid, _| grid.line_cache.clone());
        assert!(
            Rc::ptr_eq(&shaped, &first_shaped_span(&line_cache)),
            "moving the cursor must not shape the row again"
        );
    }

    /// The cursor's painted quad, in cells from the grid's origin: x, y, width, height.
    fn cursor_cells(window: &mut gpui_kit::VisualTestContext) -> Vec<[f32; 4]> {
        let cell_width = window.update(|window, cx| terminal_cell_width(window, cx));
        let line_height = px(terminal_cell_line_height(13.));
        painted_cursor(window)
            .iter()
            .map(|quad| {
                let cells = |value: Pixels, unit: Pixels| {
                    (f32::from(value) / f32::from(unit) * 10.).round() / 10.
                };
                [
                    cells(quad.origin.x, cell_width),
                    cells(quad.origin.y, line_height),
                    cells(quad.size.width, cell_width),
                    cells(quad.size.height, line_height),
                ]
            })
            .collect()
    }

    #[gpui_kit::test]
    async fn a_cursor_at_rest_has_its_shape_in_both_themes(cx: &mut gpui_kit::TestAppContext) {
        for theme_name in [
            oxide_ui::theme::THEME_OXIDE_DARK,
            oxide_ui::theme::THEME_OXIDE_LIGHT,
        ] {
            cx.update(|cx| {
                gpui_kit::init(cx);
                let appearance = oxide_ui::theme::Appearance {
                    theme_name: theme_name.to_string(),
                    ..Default::default()
                };
                oxide_ui::theme::apply_theme(appearance, cx);
            });
            let (grid, window) = cx.add_window_view(|_, cx| CursorGrid::new(b"abc", cx));
            window.run_until_parked();
            // Block, underline and bar, one column in from the start of the second row.
            for (style, expected) in [
                ("\x1b[2 q", [1., 1., 1., 1.]),
                ("\x1b[4 q", [1., 1.9, 1., 0.1]),
                ("\x1b[6 q", [1., 1., 0.3, 1.]),
            ] {
                grid.update(window, |grid, cx| {
                    grid.output(format!("{style}\x1b[2;2H").as_bytes(), cx)
                });
                window.run_until_parked();
                assert_eq!(cursor_cells(window), [expected], "{theme_name} {style:?}");
            }
        }
    }

    /// What a block cursor draws again above itself.
    #[derive(Debug, PartialEq)]
    struct Under {
        text: Option<String>,
        custom: Option<char>,
        inverse: bool,
        cells_wide: f32,
    }

    #[gpui_kit::test]
    async fn a_block_cursor_draws_the_character_under_it_in_the_inverse_colour(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            oxide_ui::theme::apply_theme(oxide_ui::theme::Appearance::default(), cx);
        });
        let inverse = cx.update(|cx| OxideTheme::read(cx).palette.terminal_bg);
        let under = |text: Option<&str>, custom, cells_wide| Under {
            text: text.map(str::to_string),
            custom,
            inverse: true,
            cells_wide,
        };
        let letter = || under(Some("a"), None, 1.);
        let cases = [
            ("an empty cell", "", under(None, None, 1.)),
            ("a letter", "a\x1b[1G", letter()),
            ("a wide character", "中\x1b[1G", under(Some("中"), None, 2.)),
            ("box drawing", "─\x1b[1G", under(None, Some('─'), 1.)),
            ("dim text", "\x1b[2ma\x1b[1G", letter()),
            ("inverse text", "\x1b[7ma\x1b[1G", letter()),
            ("underlined text", "\x1b[4ma\x1b[1G", letter()),
            (
                "an underlined space",
                "\x1b[4m \x1b[1G",
                under(Some(" "), None, 1.),
            ),
            (
                "the second half of a wide character",
                "中\x1b[2G",
                Under {
                    inverse: false,
                    ..under(Some("中"), None, 1.)
                },
            ),
        ];
        for (name, bytes, expected) in cases {
            let (grid, window) = cx.add_window_view(|_, cx| CursorGrid::new(bytes.as_bytes(), cx));
            window.run_until_parked();
            let frame = grid
                .read_with(window, |grid, _| grid.cursor.frame())
                .unwrap_or_else(|| panic!("{name}: no cursor"));
            let glyph = frame.under.expect("a block cursor draws what is under it");
            let drawn = Under {
                text: glyph.text.as_ref().map(|(line, _)| line.text.to_string()),
                custom: glyph.custom,
                inverse: glyph.color == inverse,
                cells_wide: (glyph.extent.size.width / frame.cell.size.width).round(),
            };
            assert_eq!(drawn, expected, "{name}");
            // The cursor itself is one cell, on a wide character too.
            assert_eq!(cursor_cells(window)[0][2], 1., "{name}");
        }
    }

    #[gpui_kit::test]
    async fn selected_text_keeps_the_cursor_colour_under_a_block_cursor(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            oxide_ui::theme::apply_theme(oxide_ui::theme::Appearance::default(), cx);
        });
        let (grid, window) = cx.add_window_view(|_, cx| CursorGrid::new(b"abc\x1b[1G", cx));
        grid.update(window, |grid, cx| {
            grid.selection = Some(((0, 0), (0, 2)));
            cx.notify();
        });
        window.run_until_parked();
        assert_eq!(cursor_cells(window), [[0., 0., 1., 1.]]);
    }

    #[gpui_kit::test]
    async fn no_cursor_is_drawn_past_the_last_column(cx: &mut gpui_kit::TestAppContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            oxide_ui::theme::apply_theme(oxide_ui::theme::Appearance::default(), cx);
        });
        // Twenty characters on a twenty column row leave the cursor waiting to wrap.
        let (_, window) = cx.add_window_view(|_, cx| CursorGrid::new(&[b'a'; 20], cx));
        window.run_until_parked();
        assert_eq!(painted_cursor(window), []);
    }

    #[gpui_kit::test]
    async fn the_character_under_the_cursor_stays_where_its_row_drew_it(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            oxide_ui::theme::apply_theme(oxide_ui::theme::Appearance::default(), cx);
        });
        // The fourth letter of a run, and a letter of the run that follows a wide character.
        for (bytes, run_start, along) in [("abcd\x1b[4G", 0, 3.), ("中abc\x1b[5G", 2, 2.)] {
            let (grid, window) = cx.add_window_view(|_, cx| CursorGrid::new(bytes.as_bytes(), cx));
            window.run_until_parked();
            let cell_width = window.update(|window, cx| terminal_cell_width(window, cx));
            let frame = grid
                .read_with(window, |grid, _| grid.cursor.frame())
                .expect("a cursor");
            let (_, origin) = frame.under.and_then(|under| under.text).expect("a letter");
            assert_eq!(
                origin.x,
                col_x(px(0.), cell_width, run_start) + cell_width * along,
                "{bytes:?}"
            );
        }
    }

    fn first_shaped_span(cache: &LineShapeCache) -> Rc<ShapedLine> {
        Rc::clone(&cache.borrow().rows[&0].text_spans[0].shaped)
    }

    /// A one-row grid with its cursor view, as the Terminal lays them out.
    struct CursorGrid {
        parser: vt100::Parser,
        screen: Rc<RefCell<vt100::Screen>>,
        line_cache: LineShapeCache,
        cursor: TerminalCursor,
        selection: Option<((u32, u16), (u32, u16))>,
    }

    impl CursorGrid {
        fn new(bytes: &[u8], cx: &mut gpui_kit::Context<Self>) -> Self {
            let mut parser = vt100::Parser::new(nz(3), nz(20), 0);
            parser.process(bytes);
            let cursor = TerminalCursor::new(cx);
            Self {
                screen: Rc::new(RefCell::new(parser.screen().clone())),
                parser,
                line_cache: Rc::default(),
                selection: None,
                cursor,
            }
        }

        fn output(&mut self, bytes: &[u8], cx: &mut gpui_kit::Context<Self>) {
            self.parser.process(bytes);
            *self.screen.borrow_mut() = self.parser.screen().clone();
            cx.notify();
        }
    }

    impl gpui_kit::Render for CursorGrid {
        fn render(
            &mut self,
            _: &mut Window,
            _: &mut gpui_kit::Context<Self>,
        ) -> impl gpui_kit::IntoElement {
            self.cursor.layer(
                TerminalGridElement::new("cursor-grid", Rc::clone(&self.screen))
                    .start_row(0)
                    .content_rows(3)
                    .show_cursor(true)
                    .selection(self.selection)
                    .line_cache(Rc::clone(&self.line_cache)),
            )
        }
    }

    #[test]
    fn baseline_y_shift_aligns_fallback_span_baseline_to_primary_font() {
        let row_h = 16.0_f32;
        let primary_ascent = px(13.0);
        let primary_descent = px(3.0);
        let baseline_delta = px((f32::from(primary_ascent) - f32::from(primary_descent)) * 0.5);

        // Matching metrics need no shift.
        assert_eq!(
            baseline_y_shift(baseline_delta, primary_ascent, primary_descent),
            px(0.0)
        );

        // Fallback font with smaller ascent/larger descent would otherwise paint higher.
        let fallback_ascent = px(10.0);
        let fallback_descent = px(4.0);
        let shift = baseline_y_shift(baseline_delta, fallback_ascent, fallback_descent);
        let primary_baseline = row_h * 0.5 + (13.0 - 3.0) * 0.5;
        let shifted_fallback_baseline = f32::from(shift) + row_h * 0.5 + (10.0 - 4.0) * 0.5;
        assert!((shifted_fallback_baseline - primary_baseline).abs() < 1e-5);
    }

    #[test]
    fn osc8_tracker_records_single_and_wrapped_http_links_and_scrollback() {
        struct TrackerCallbacks(Osc8Tracker);
        impl vt100::Callbacks for TrackerCallbacks {
            fn unhandled_osc(&mut self, screen: &mut vt100::Screen, params: &[&[u8]]) {
                if params.first().copied() == Some(b"8") {
                    self.0.handle_osc8(screen, params);
                }
            }
            fn on_scroll(&mut self, _: vt100::capture::RowContents<'_>, alternate_screen: bool) {
                self.0.on_scroll(alternate_screen);
            }
        }

        let mut parser = vt100::Parser::new_with_callbacks(
            nz(4),
            nz(20),
            2,
            TrackerCallbacks(Osc8Tracker::default()),
        );

        // Link with ';' in URL and wrapped across row 0 -> row 1.
        parser.process(
            b"See \x1b]8;id=1;https://example.com/a;b\x07click here to open link\x1b]8;;\x07!\r\n",
        );
        let snap = parser.callbacks().0.snapshot(parser.screen());
        assert_eq!(
            snap.url_at_cell_on_screen(parser.screen_mut(), 0, 4)
                .as_deref(),
            Some("https://example.com/a;b")
        );
        assert_eq!(
            snap.url_at_cell_on_screen(parser.screen_mut(), 1, 3)
                .as_deref(),
            Some("https://example.com/a;b")
        );
        assert_eq!(snap.url_at_cell_on_screen(parser.screen_mut(), 0, 2), None);
        assert_eq!(snap.url_at_cell_on_screen(parser.screen_mut(), 1, 7), None);

        // Scroll past scrollback capacity (2): logical row coordinates remain accurate.
        for i in 0..6 {
            parser.process(format!("line {i}\r\n").as_bytes());
        }
        // Row 0/1 have been evicted from the 2-row scrollback, so let's add a new link after scrolling.
        parser.process(b"\x1b]8;;http://localhost:8080/ok\x07docs\x1b]8;;\x07\r\n");
        let snap2 = parser.callbacks().0.snapshot(parser.screen());
        // Scrollback has 2 rows, cursor is on row 3 (scrolled up by \r\n), so link is at logical row 2 + 2 = 4.
        assert_eq!(
            snap2
                .url_at_cell_on_screen(parser.screen_mut(), 4, 1)
                .as_deref(),
            Some("http://localhost:8080/ok")
        );
        assert_eq!(snap2.url_at_cell_on_screen(parser.screen_mut(), 4, 5), None);
    }

    #[test]
    fn osc8_snapshot_ignores_stale_spans_after_clear_or_tui_redraw() {
        struct TrackerCallbacks(Osc8Tracker);
        impl vt100::Callbacks for TrackerCallbacks {
            fn unhandled_osc(&mut self, screen: &mut vt100::Screen, params: &[&[u8]]) {
                if params.first().copied() == Some(b"8") {
                    self.0.handle_osc8(screen, params);
                }
            }
            fn on_scroll(&mut self, _: vt100::capture::RowContents<'_>, alternate_screen: bool) {
                self.0.on_scroll(alternate_screen);
            }
        }

        let mut parser = vt100::Parser::new_with_callbacks(
            nz(6),
            nz(40),
            10,
            TrackerCallbacks(Osc8Tracker::default()),
        );

        // Emit an OSC 8 link on row 2 in alternate screen (like a TUI).
        parser.process(
            b"\x1b[?1049h\x1b[3;1H\x1b]8;;https://example.com/pr/1\x07Open PR #1\x1b]8;;\x07",
        );
        let snap = parser.callbacks().0.snapshot(parser.screen());
        assert_eq!(
            snap.url_at_cell_on_screen(parser.screen_mut(), 2, 3)
                .as_deref(),
            Some("https://example.com/pr/1")
        );

        // TUI scrolls a sub-region or redraws plain text on row 2 while moving the link elsewhere.
        parser.process(b"\x1b[3;1Hplain text here");
        let snap_after = parser.callbacks().0.snapshot(parser.screen());
        assert_eq!(
            snap_after.url_at_cell_on_screen(parser.screen_mut(), 2, 3),
            None
        );

        // Clearing the screen also invalidates stale OSC 8 spans.
        parser.process(b"\x1b[1;1H\x1b]8;;https://example.com/docs\x07docs\x1b]8;;\x07");
        let snap_docs = parser.callbacks().0.snapshot(parser.screen());
        assert_eq!(
            snap_docs
                .url_at_cell_on_screen(parser.screen_mut(), 0, 1)
                .as_deref(),
            Some("https://example.com/docs")
        );
        parser.process(b"\x1b[2J\x1b[1;1Hunrelated");
        let snap_cleared = parser.callbacks().0.snapshot(parser.screen());
        assert_eq!(
            snap_cleared.url_at_cell_on_screen(parser.screen_mut(), 0, 1),
            None
        );
    }

    #[test]
    fn osc8_validate_rejects_non_http_schemes_and_oversized_or_malformed_payloads() {
        assert_eq!(
            validate_osc8_url(b"https://oxide.dev/docs?a=1;b=2").as_deref(),
            Some("https://oxide.dev/docs?a=1;b=2")
        );
        assert_eq!(
            validate_osc8_url(b"http://127.0.0.1:3000").as_deref(),
            Some("http://127.0.0.1:3000")
        );
        assert_eq!(validate_osc8_url(b"file:///etc/passwd"), None);
        assert_eq!(validate_osc8_url(b"ssh://user@host"), None);
        assert_eq!(validate_osc8_url(b"javascript:alert(1)"), None);
        assert_eq!(validate_osc8_url(b"https://user:pass@example.com"), None);
        assert_eq!(validate_osc8_url(b"https://example.com/\n"), None);
        assert_eq!(validate_osc8_url(b""), None);
        assert_eq!(validate_osc8_url(&[b'a'; MAX_OSC8_URL_BYTES + 1]), None);
        assert_eq!(validate_osc8_url(&[0xff, 0xfe]), None);
    }

    #[test]
    fn synthetic_momentum_is_guarded_only_for_alternate_screen_or_mouse_reporting() {
        use gpui_kit::{ScrollSource, TouchPhase, point, px};

        let synthetic = ScrollEvent {
            position: point(px(100.), px(100.)),
            delta: ScrollDelta::Pixels(point(px(40.), px(0.))),
            modifiers: Modifiers::default(),
            touch_phase: TouchPhase::Cancelled,
            source: ScrollSource::Touch,
        };
        let guarded = |alternate_screen: bool, mouse_reporting: bool| {
            (alternate_screen || mouse_reporting)
                && oxide_ui::widgets::smooth_scroll::is_synthetic_momentum_scroll(&synthetic)
        };
        assert!(guarded(true, false));
        assert!(guarded(false, true));
        assert!(!guarded(false, false));

        let real_cancel = ScrollEvent {
            source: ScrollSource::Pointer,
            ..synthetic.clone()
        };
        assert!(!oxide_ui::widgets::smooth_scroll::is_synthetic_momentum_scroll(&real_cancel));
    }

    #[test]
    fn fullscreen_scroll_window_computes_subpixel_offsets_and_ignores_alt_screen() {
        // 100 lines of scrollback, 10-row screen, 16px line height, 160px viewport.
        assert_eq!(
            fullscreen_scroll_window(100, 10, 160.0, 16.0, 0.0, false),
            (100, 100, 10, 0.0)
        );
        // Half-row sub-pixel scroll up (8px): starts at row 99, shifts up by -8px, needs 11 rows.
        assert_eq!(
            fullscreen_scroll_window(100, 10, 160.0, 16.0, 8.0, false),
            (100, 99, 11, -8.0)
        );
        // Clamps above max scrollback (100 * 16 = 1600px).
        assert_eq!(
            fullscreen_scroll_window(100, 10, 160.0, 16.0, 5000.0, false),
            (100, 0, 10, 0.0)
        );
        // Alternate screen ignores scrollback and scroll_offset_px completely.
        assert_eq!(
            fullscreen_scroll_window(100, 10, 160.0, 16.0, 80.0, true),
            (0, 0, 10, 0.0)
        );
    }

    #[gpui_kit::test]
    async fn fullscreen_grid_renders_subpixel_primary_scrollback_and_clips_cleanly(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        use gpui_kit::{ParentElement as _, Styled as _};

        let temp = tempfile::tempdir().expect("tempdir");
        let core = Arc::new(oxide_core::Core::open(temp.path()).expect("open core"));
        let storage = oxide_ui::storage::UiStorage::in_memory();
        cx.update(|cx| {
            crate::init_app(&core, storage, cx);
        });

        struct ScrollGridHarness {
            screen: Rc<RefCell<vt100::Screen>>,
            line_cache: LineShapeCache,
            scroll_offset_px: f32,
        }

        impl gpui_kit::Render for ScrollGridHarness {
            fn render(
                &mut self,
                _: &mut Window,
                _: &mut gpui_kit::Context<Self>,
            ) -> impl gpui_kit::IntoElement {
                gpui_kit::div().size_full().child(
                    TerminalGridElement::new("scroll-test-grid", Rc::clone(&self.screen))
                        .fill_height(true)
                        .scroll_offset_px(self.scroll_offset_px)
                        .line_cache(Rc::clone(&self.line_cache)),
                )
            }
        }

        let mut parser = vt100::Parser::new(nz(4), nz(40), 100);
        for i in 0..20 {
            parser.process(format!("line-{i:02}\r\n").as_bytes());
        }
        let screen = Rc::new(RefCell::new(parser.screen().clone()));
        let line_cache: LineShapeCache = Rc::new(RefCell::new(TerminalLineCache::default()));

        // Scroll up by 1.5 lines (~24px) so a scrollback row and partial boundary rows are cached.
        let (view, window) = cx.add_window_view(|_, _| ScrollGridHarness {
            screen: Rc::clone(&screen),
            line_cache: Rc::clone(&line_cache),
            scroll_offset_px: 24.0,
        });
        window.run_until_parked();

        let sb_len = u32::try_from(screen.borrow().scrollback_len()).expect("scrollback len");
        assert!(sb_len >= 16);
        assert!(
            line_cache.borrow().rows.keys().any(|&row| row < sb_len),
            "expected scrollback rows to be painted when scrolled up"
        );

        // Switching to alternate screen ignores scroll_offset_px and paints only alt rows [0..4).
        parser.process(b"\x1b[?1049halt-line\r\n");
        *screen.borrow_mut() = parser.screen().clone();
        line_cache.borrow_mut().clear();
        view.update(window, |_, cx| cx.notify());
        window.run_until_parked();

        assert!(
            line_cache.borrow().rows.keys().all(|&row| row < 4),
            "expected only alternate-screen rows when alt screen is active"
        );
    }

    #[gpui_kit::test]
    async fn terminal_grid_element_repaints_on_link_hover_and_stays_retained_when_idle(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        use gpui_kit::{ParentElement as _, Styled as _};

        cx.update(|cx| {
            gpui_kit::init(cx);
            oxide_ui::theme::apply_theme(oxide_ui::theme::Appearance::default(), cx);
        });

        struct RetainedGridHarness {
            screen: Rc<RefCell<vt100::Screen>>,
            renders: Rc<Cell<usize>>,
        }

        impl gpui_kit::Render for RetainedGridHarness {
            fn render(
                &mut self,
                _: &mut Window,
                _: &mut gpui_kit::Context<Self>,
            ) -> impl gpui_kit::IntoElement {
                self.renders.set(self.renders.get() + 1);
                gpui_kit::div().size_full().child(
                    TerminalGridElement::new("retained-test-grid", Rc::clone(&self.screen))
                        .fill_height(true)
                        .on_open_url(|_, _, _| {}),
                )
            }
        }

        let mut parser = vt100::Parser::new(nz(4), nz(40), 0);
        parser.process(b"https://example.com\r\nplain text\r\n");
        let screen = Rc::new(RefCell::new(parser.screen().clone()));
        let renders = Rc::new(Cell::new(0));

        let (_, window) = cx.add_window_view(|_, _| RetainedGridHarness {
            screen: Rc::clone(&screen),
            renders: Rc::clone(&renders),
        });
        window.run_until_parked();
        assert_eq!(renders.get(), 1);
        let retained = window.update(|window, _| window.view_retention());

        // Move into the grid over empty cells, then verify subsequent idle moves stay retained.
        window.simulate_mouse_move(point(px(400.), px(80.)), None, Modifiers::default());
        window.run_until_parked();
        let after_enter = renders.get();
        window.simulate_mouse_move(point(px(410.), px(80.)), None, Modifiers::default());
        window.run_until_parked();
        if retained {
            assert_eq!(
                renders.get(),
                after_enter,
                "idle mouse moves over non-link cells must not trigger redundant repaints"
            );
        }

        // Hovering the URL on row 0 triggers link-hover state change and window.refresh().
        let before_hover = renders.get();
        window.simulate_mouse_move(point(px(20.), px(8.)), None, Modifiers::default());
        window.run_until_parked();
        assert!(
            renders.get() > before_hover,
            "hovering a terminal URL must repaint"
        );

        // Moving off the URL clears hover, then subsequent idle moves stay retained.
        window.simulate_mouse_move(point(px(400.), px(80.)), None, Modifiers::default());
        window.run_until_parked();
        let after_exit = renders.get();

        window.simulate_mouse_move(point(px(420.), px(80.)), None, Modifiers::default());
        window.run_until_parked();
        if retained {
            assert_eq!(
                renders.get(),
                after_exit,
                "idle mouse moves over non-link cells must not trigger redundant repaints"
            );
        }
    }

    #[test]
    fn word_and_logical_line_selection_handle_identifiers_shas_paths_ips_and_wrapping() {
        let mut parser = vt100::Parser::new(nz(6), nz(40), 50);
        // Line 0: identifier + commit SHA
        parser.process(b"git show my_var a1b2c3d\r\n");
        // Line 1: path + IP (fits within 40 cols without wrapping)
        parser.process(b"cat /var/log/syslog 192.168.1.10\r\n");
        // Line 2-3: soft-wrapped logical line (>40 cols)
        parser.process(b"prefix /usr/local/bin/oxide-command-line-tool suffix\r\n");

        let mut screen = parser.screen().clone();

        // Double-click identifier `my_var`
        let sel_ident = word_selection_at(&mut screen, 0, 10).expect("ident sel");
        assert_eq!(selected_text(&mut screen, sel_ident), "my_var");

        // Double-click commit SHA `a1b2c3d`
        let sel_sha = word_selection_at(&mut screen, 0, 18).expect("sha sel");
        assert_eq!(selected_text(&mut screen, sel_sha), "a1b2c3d");

        // Double-click path `/var/log/syslog`
        let sel_path = word_selection_at(&mut screen, 1, 8).expect("path sel");
        assert_eq!(selected_text(&mut screen, sel_path), "/var/log/syslog");

        // Double-click IP `192.168.1.10`
        let sel_ip = word_selection_at(&mut screen, 1, 22).expect("ip sel");
        assert_eq!(selected_text(&mut screen, sel_ip), "192.168.1.10");

        // Triple-click soft-wrapped logical line spans rows 2..=3
        let sel_line = logical_line_selection_at(&mut screen, 2).expect("line sel");
        assert_eq!(sel_line, ((2, 0), (3, 39)));
    }

    #[test]
    fn file_path_at_cell_extracts_paths_with_line_col_and_ignores_urls_or_words() {
        let mut parser = vt100::Parser::new(nz(6), nz(60), 0);
        parser.process(b"error at ./src/main.rs:42:10 in \"crates/app/lib.rs\",\r\n");
        parser.process(b"see https://oxide.dev or just hello\r\n");
        parser.process(b"empty https:// http:// file:// ftp://example.com\r\n");
        let mut screen = parser.screen().clone();

        assert_eq!(
            file_path_at_cell(&mut screen, 0, 12).as_deref(),
            Some("./src/main.rs")
        );
        assert_eq!(
            file_path_at_cell(&mut screen, 0, 35).as_deref(),
            Some("crates/app/lib.rs")
        );
        assert_eq!(file_path_at_cell(&mut screen, 1, 8), None);
        assert_eq!(file_path_at_cell(&mut screen, 1, 31), None);
        assert_eq!(file_path_at_cell(&mut screen, 2, 8), None);
        assert_eq!(file_path_at_cell(&mut screen, 2, 17), None);
        assert_eq!(file_path_at_cell(&mut screen, 2, 25), None);
        assert_eq!(file_path_at_cell(&mut screen, 2, 34), None);
        assert_eq!(url_at_cell(&mut screen, 2, 8), None);
        assert_eq!(url_at_cell(&mut screen, 2, 17), None);
        assert_eq!(url_at_cell(&mut screen, 2, 25), None);
    }

    #[test]
    fn looks_like_file_path_rejects_numbers_ratios_and_dates() {
        for token in ["10/20", "1.5", "2026/12/23", "/", "42"] {
            assert!(!looks_like_file_path(token), "{token} is not a path");
        }
        for token in [
            "notes.md",
            "./src/main.rs",
            "crates/app/lib.rs",
            "feat/branch",
        ] {
            assert!(looks_like_file_path(token), "{token} reads like a path");
        }
    }

    #[test]
    fn link_target_needs_an_openable_local_path_beside_a_valid_url() {
        let tmp = tempfile::tempdir().expect("tempdir");
        std::fs::write(tmp.path().join("notes.md"), "# hi").expect("write file");
        let cwd = tmp.path().to_path_buf();

        let mut parser = vt100::Parser::new(nz(4), nz(60), 0);
        parser.process(b"notes.md foo/bar 10/20 text/plain\r\nhttps://example.com\r\n");
        let screen = TerminalScreenSource::from(Rc::new(RefCell::new(parser.screen().clone())));

        // The check the session view passes: the token has to name a path that exists.
        let opens: Rc<dyn Fn(&str) -> bool> = Rc::new(move |token: &str| cwd.join(token).exists());
        let probe = LinkProbe {
            check_url: true,
            check_file: true,
            local_path_check: Some(opens),
        };
        // Without one the grid cannot verify the token, so no token reads as a path.
        let unfiltered = LinkProbe {
            check_url: true,
            check_file: true,
            local_path_check: None,
        };

        assert_eq!(
            link_target_at_cell(&screen, None, 0, 2, &probe),
            Some(TerminalLinkTarget::File("notes.md".to_string()))
        );
        assert_eq!(
            link_target_at_cell(&screen, None, 1, 5, &probe),
            Some(TerminalLinkTarget::Url("https://example.com".to_string()))
        );
        for col in [10, 18, 25] {
            assert_eq!(
                link_target_at_cell(&screen, None, 0, col, &probe),
                None,
                "column {col} names no openable path"
            );
        }
        // `10/20` is never a path; `foo/bar` and `text/plain` only read like one, and with no
        // check the grid offers neither. A URL needs no check, so it still reads.
        assert_eq!(link_target_at_cell(&screen, None, 0, 18, &unfiltered), None);
        assert_eq!(link_target_at_cell(&screen, None, 0, 10, &unfiltered), None);
        assert_eq!(
            link_target_at_cell(&screen, None, 1, 5, &unfiltered),
            Some(TerminalLinkTarget::Url("https://example.com".to_string()))
        );
    }

    #[test]
    fn selection_autoscroll_speed_respects_edges_overshoot_and_horizontal_drag() {
        let top = 100.0;
        let bottom = 500.0;
        let line_h = 18.0;

        // Center of viewport does not autoscroll.
        assert_eq!(
            selection_autoscroll_speed_px_per_sec(300.0, Some(300.0), top, bottom, line_h),
            0.0
        );

        // Dragging from center into top inner edge scrolls up (negative).
        let inner_up =
            selection_autoscroll_speed_px_per_sec(105.0, Some(300.0), top, bottom, line_h);
        assert!(inner_up < 0.0, "expected upward scroll, got {inner_up}");

        // Dragging above top edge scrolls up faster than inner edge.
        let outer_up =
            selection_autoscroll_speed_px_per_sec(40.0, Some(300.0), top, bottom, line_h);
        assert!(
            outer_up < inner_up,
            "expected faster upward scroll outside viewport: {outer_up} vs {inner_up}"
        );

        // Dragging from center into bottom inner edge scrolls down (positive).
        let inner_down =
            selection_autoscroll_speed_px_per_sec(495.0, Some(300.0), top, bottom, line_h);
        assert!(
            inner_down > 0.0,
            "expected downward scroll, got {inner_down}"
        );

        // Dragging below bottom edge scrolls down faster than inner edge.
        let outer_down =
            selection_autoscroll_speed_px_per_sec(560.0, Some(300.0), top, bottom, line_h);
        assert!(
            outer_down > inner_down,
            "expected faster downward scroll outside viewport: {outer_down} vs {inner_down}"
        );

        // Horizontal drag starting inside the top or bottom edge does not trigger autoscroll.
        assert_eq!(
            selection_autoscroll_speed_px_per_sec(108.0, Some(108.0), top, bottom, line_h),
            0.0
        );
        assert_eq!(
            selection_autoscroll_speed_px_per_sec(492.0, Some(492.0), top, bottom, line_h),
            0.0
        );

        // Moving further toward the edge after starting inside the edge triggers autoscroll.
        assert!(
            selection_autoscroll_speed_px_per_sec(101.0, Some(108.0), top, bottom, line_h) < 0.0
        );
        assert!(
            selection_autoscroll_speed_px_per_sec(498.0, Some(492.0), top, bottom, line_h) > 0.0
        );
    }
}
