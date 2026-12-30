//! The command line's cursor while it moves.
//!
//! At rest the cursor is the text field's own. A move the user makes is drawn here instead, over
//! the field, whose caret is then painted all but transparent, so there is always one cursor.
//! The field has no switch for that: its caret colour is part of the style its `Input` sets on
//! every render. So this overrides the style of this one field after the field was laid out and
//! before it is painted, and hands it back in the frame after the slide ends.
//!
//! A scroll of the field puts the cursor in place at once. The field only says how far down it
//! scrolled once it has been painted, after the slide was started and its own caret hidden: the
//! canvas's paint, which comes after, then draws the cursor at rest where it arrives.
//!
//! Entering a command empties the field and gives the keyboard to the command, so the field draws
//! no caret from then on. The cursor still slides to the start of the line, and stays there until
//! the field has the keyboard back or the command line leaves the screen.
//!
//! The cursor covers the text the field and the suggestion drew, so the letters under it are drawn
//! again over it, as in programs. They are shaped a word at a time from what was laid out, and kept
//! until it changes.

use std::cell::{Cell, RefCell};
use std::ops::Range;
use std::rc::Rc;

use gpui_kit::base::input::{DiagnosticColors, InputEditorStyle, Rope, RopeExt as _};
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::input::TextareaState;
use gpui_kit::{
    App, AppContext as _, Bounds, ContentMask, Context, Div, Entity, FocusHandle, Focusable as _,
    Font, Hsla, IntoElement, Pixels, Point, Render, SharedString, Styled as _, TextLayout, TextRun,
    Window, canvas, point, px, size,
};
use oxide_ui::preferences::{CursorMovement, cursor_movement};
use oxide_ui::theme::OxideTheme;

use crate::cursor_motion::{CursorMotion, CursorTarget, Quad, Rect};
use crate::cursor_view::{CursorGlyph, CursorLink, RepaintedLayer, paint_moving_cursor};

/// The caret colour's alpha while the field's caret is not to be seen. Not zero: the field takes
/// a transparent colour as unset and paints the caret in the text colour.
const HIDDEN_ALPHA: f32 = 0.001;

/// Everything about the field but the cursor's place in it and its scroll that decides where the
/// cursor is drawn: a change to any of it puts the cursor in place at once.
#[derive(Clone, PartialEq)]
struct FieldContext {
    width: Pixels,
    line_height: Pixels,
    font: (Font, Pixels),
}

/// The suggested command as the command line draws it under the field.
pub(crate) struct DrawnSuggestion {
    pub text: SharedString,
    /// The bytes of `text` that are the typed command, which the field draws itself.
    pub typed: usize,
    pub layout: TextLayout,
}

/// Everything that decides which letters are on the command line and where.
#[derive(PartialEq)]
struct LettersKey {
    /// Changes with every edit of the field's text, so that comparing keys copies none of it.
    text_version: usize,
    suggestion: Option<(SharedString, Bounds<Pixels>)>,
    input: Bounds<Pixels>,
    field: FieldContext,
    scroll: Point<Pixels>,
    color: Hsla,
}

struct CommandCursorState {
    composer: Entity<TextareaState>,
    link: Rc<CursorLink>,
    motion: RefCell<CursorMotion>,
    context: RefCell<Option<FieldContext>>,
    /// Where the field was, when last followed.
    place: Cell<Option<Bounds<Pixels>>>,
    /// How far the field was scrolled when last painted.
    scroll: Cell<Option<Point<Pixels>>>,
    /// The field's text and the cursor's byte in it, when last followed.
    text: RefCell<(Rope, usize)>,
    /// Whether the field's caret is hidden and the cursor is drawn here.
    hiding: Cell<bool>,
    /// What has the keyboard since a command was entered, until the field has it back.
    entered: RefCell<Option<FocusHandle>>,
    suggestion: RefCell<Option<DrawnSuggestion>>,
    /// The letters to draw over the cursor, kept while what they were made from does not change.
    letters: RefCell<Option<(LettersKey, Rc<[CursorGlyph]>)>>,
}

/// What the cursor's view paints while the cursor moves.
struct Moving {
    outline: Quad,
    /// Where the cursor is headed.
    target: CursorTarget,
    /// The field's bounds, which the cursor is counted from.
    input: Bounds<Pixels>,
    context: FieldContext,
}

/// The moving cursor of the command line. Its drawing is a view of its own, so a slide redraws
/// the cursor alone.
pub(crate) struct CommandCursor {
    view: Entity<CommandCursorView>,
    state: Rc<CommandCursorState>,
    layer: RepaintedLayer,
}

impl CommandCursor {
    /// The cursor of `composer`, which slides after the input `link` records.
    pub(crate) fn new(composer: Entity<TextareaState>, link: Rc<CursorLink>, cx: &mut App) -> Self {
        let state = Rc::new(CommandCursorState {
            composer,
            link,
            motion: RefCell::default(),
            context: RefCell::default(),
            place: Cell::new(None),
            scroll: Cell::new(None),
            text: RefCell::default(),
            hiding: Cell::new(false),
            entered: RefCell::default(),
            suggestion: RefCell::default(),
            letters: RefCell::default(),
        });
        let shared = Rc::clone(&state);
        Self {
            view: cx.new(|_| CommandCursorView { state: shared }),
            state,
            layer: RepaintedLayer::default(),
        }
    }

    /// The layer to put over the field, after it: it reads where the field has just put its caret.
    pub(crate) fn layer(&self, suggestion: Option<DrawnSuggestion>) -> Div {
        self.state.suggestion.replace(suggestion);
        self.layer.over(self.view.clone())
    }

    /// A command was entered, and `keyboard` has the keyboard while it runs: the cursor goes to
    /// the start of the emptied line all the same.
    pub(crate) fn command_entered(&self, keyboard: FocusHandle) {
        self.state.entered.replace(Some(keyboard));
    }

    /// The command line is not on screen: its cursor is next shown in place.
    pub(crate) fn reset(&self) {
        self.state.motion.borrow_mut().reset();
        self.state.leave_entered();
        self.state.hiding.set(false);
        self.state.letters.take();
    }
}

struct CommandCursorView {
    state: Rc<CommandCursorState>,
}

impl Render for CommandCursorView {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let follow = Rc::clone(&self.state);
        let paint = Rc::clone(&self.state);
        canvas(
            move |_, window, cx| follow.follow(window, cx),
            move |_, drawn, window, cx| {
                // The field is painted by now, so this is where it has just drawn its text.
                let scroll = paint.composer.read(cx).scroll_offset();
                let scrolled = paint
                    .scroll
                    .replace(Some(scroll))
                    .is_some_and(|before| before != scroll);
                let Some(mut moving) = drawn else {
                    return;
                };
                if scrolled {
                    paint.put_in_place(&mut moving, cx);
                }
                paint.paint(&moving, scroll, window, cx);
                window.request_animation_frame();
                let after = Rc::clone(&paint);
                window.on_next_frame(move |window, cx| after.hand_back_when_at_rest(window, cx));
            },
        )
        .size_full()
    }
}

impl CommandCursorState {
    /// Follows the field's caret and, while it is on its way, hides the field's own. Gives what
    /// to draw instead of it.
    fn follow(&self, window: &mut Window, cx: &mut App) -> Option<Moving> {
        let movement = if cx.reduce_motion() {
            CursorMovement::Instant
        } else {
            cursor_movement(cx)
        };
        // *Instant* never touches the field.
        if movement == CursorMovement::Instant && !self.hiding.get() {
            self.motion.borrow_mut().reset();
            self.leave_entered();
            return None;
        }
        let field = self.composer.read(cx);
        let focused = (field.focus_handle(cx).is_focused(window)
            || self.command_has_keyboard(window))
            && window.is_window_active();
        let Some(geometry) = field.prepaint_caret_geometry().filter(|_| focused) else {
            // The field draws no caret either.
            self.motion.borrow_mut().reset();
            self.hand_back(cx);
            return None;
        };
        let input = geometry.input_bounds();
        let style = window.text_style();
        let font = style.font();
        let font_size = style.font_size.to_pixels(window.rem_size());
        let context = FieldContext {
            width: input.size.width,
            line_height: geometry.line_height(),
            font: (font.clone(), font_size),
        };
        let mut motion = self.motion.borrow_mut();
        let before = self.place.replace(Some(input));
        let moved = before.is_some_and(|before| field_moved(before, input));
        if self.entered.borrow().is_some()
            && let Some(before) = before
        {
            // The emptied field loses its upper rows, and the cursor starts from where it is seen.
            motion.shift_down(f32::from(before.top() - input.top()).min(0.));
        }
        if moved || self.context.borrow().as_ref() != Some(&context) {
            motion.reset();
            self.context.replace(Some(context.clone()));
        }
        // Where the field paints its caret: on whole device pixels across.
        let caret = geometry.cursor_bounds();
        let scale = window.scale_factor();
        let snap = |value: Pixels| (f32::from(value) * scale).round() / scale;
        let font_id = window.text_system().resolve_font(&font);
        let column_width = window
            .text_system()
            .ch_advance(font_id, font_size)
            .map_or(f32::from(font_size) * 0.6, f32::from);
        // A rope clone shares its text: nothing is copied at any length of command.
        let text = (field.text().clone(), field.cursor());
        let shape_x = snap(caret.origin.x) - f32::from(input.origin.x);
        let (old, from) = self.text.replace(text.clone());
        // What *Snappy* counts as one column is one character, however wide it is drawn.
        let one_character = moved_one_character((&old, from), (&text.0, text.1));
        let column_width = match motion.path() {
            Some((_, at)) if one_character => column_width.max((shape_x - at.bounds().x).abs()),
            _ => column_width,
        };
        let target = CursorTarget {
            // Counted from the field, which grows upwards as the command wraps.
            shape: Rect {
                x: shape_x,
                y: f32::from(caret.origin.y - input.origin.y),
                width: (f32::from(caret.size.width) * scale).round().max(1.) / scale,
                height: f32::from(caret.size.height),
            },
            column_width,
        };
        let now = cx.background_executor().now();
        motion.move_to(target, movement, self.link.recent_input(now), now);
        let shape = motion.shape(now)?;
        if motion.is_moving(now) {
            self.hiding.set(true);
        }
        if !self.hiding.get() {
            self.leave_entered();
            return None;
        }
        drop(motion);
        self.link
            .keep_on_command_line(self.entered.borrow().is_some());
        // Again at every frame: the `Input` puts the caret back whenever it is rendered.
        self.set_caret(cx.theme().caret.opacity(HIDDEN_ALPHA), cx);
        Some(Moving {
            outline: from_field(shape, input),
            target,
            input,
            context,
        })
    }

    /// Ends the slide where it was headed.
    fn put_in_place(&self, moving: &mut Moving, cx: &App) {
        let now = cx.background_executor().now();
        let mut motion = self.motion.borrow_mut();
        motion.reset();
        motion.move_to(moving.target, CursorMovement::Instant, false, now);
        if let Some(shape) = motion.shape(now) {
            moving.outline = from_field(shape, moving.input);
        }
    }

    /// Draws the cursor, and over it the letters of the field, scrolled by `scroll`.
    fn paint(&self, moving: &Moving, scroll: Point<Pixels>, window: &mut Window, cx: &mut App) {
        let input = moving.input;
        let letters = self.letters(input, moving.context.clone(), scroll, window, cx);
        // The field keeps room for the caret right of its text.
        let clip = Bounds::new(
            point(input.origin.x - px(1.), input.origin.y),
            size(input.size.width + px(12.), input.size.height),
        );
        let color = cx.theme().caret;
        // The row a command was entered from may be above the emptied field.
        let clip = self
            .entered
            .borrow()
            .is_none()
            .then_some(ContentMask { bounds: clip });
        window.with_content_mask(clip, |window| {
            paint_moving_cursor(&moving.outline, &letters, color, window, cx);
        });
    }

    /// The letters on the command line, ready to draw over the cursor.
    fn letters(
        &self,
        input: Bounds<Pixels>,
        context: FieldContext,
        scroll: Point<Pixels>,
        window: &mut Window,
        cx: &App,
    ) -> Rc<[CursorGlyph]> {
        let field = self.composer.read(cx);
        let suggestion = self.suggestion.borrow();
        let key = LettersKey {
            text_version: field.display_map().version(),
            suggestion: suggestion
                .as_ref()
                .map(|drawn| (drawn.text.clone(), drawn.layout.bounds())),
            input,
            field: context,
            scroll,
            // What a program's block cursor draws the letter under it in.
            color: OxideTheme::read(cx).palette.terminal_bg,
        };
        if let Some((_, letters)) = self.letters.borrow().as_ref().filter(|(of, _)| *of == key) {
            return Rc::clone(letters);
        }
        let mut words = field_words(field, input);
        if let Some(drawn) = suggestion.as_ref() {
            words.extend(suggestion_words(drawn));
        }
        let (font, font_size) = &key.field.font;
        let line_height = key.field.line_height;
        let letters: Rc<[CursorGlyph]> = words
            .into_iter()
            .map(|(word, origin)| {
                let run = TextRun {
                    len: word.len(),
                    font: font.clone(),
                    color: key.color,
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                };
                let line = window
                    .text_system()
                    .shape_line(word, *font_size, &[run], None);
                let area = Bounds::new(origin, size(line.width, line_height));
                CursorGlyph {
                    cell: area,
                    extent: area,
                    beside: None,
                    text: Some((Rc::new(line), origin)),
                    custom: None,
                    color: key.color,
                }
            })
            .collect();
        self.letters.replace(Some((key, Rc::clone(&letters))));
        letters
    }

    /// Runs before a frame is drawn, so the field and this view change over in the same one.
    fn hand_back_when_at_rest(&self, window: &Window, cx: &mut App) {
        let now = cx.background_executor().now();
        // The field draws no caret while the command just entered has the keyboard.
        if !self.command_has_keyboard(window) && !self.motion.borrow().is_moving(now) {
            self.hand_back(cx);
        }
    }

    /// Whether the command just entered still has the keyboard.
    fn command_has_keyboard(&self, window: &Window) -> bool {
        let entered = self.entered.borrow();
        entered
            .as_ref()
            .is_some_and(|keyboard| keyboard.is_focused(window))
    }

    /// The cursor is no longer kept for a command just entered.
    fn leave_entered(&self) {
        self.entered.take();
        self.link.keep_on_command_line(false);
    }

    fn hand_back(&self, cx: &mut App) {
        self.letters.take();
        self.leave_entered();
        if self.hiding.replace(false) {
            self.set_caret(cx.theme().caret, cx);
            self.composer.update(cx, |_, cx| cx.notify());
        }
    }

    fn set_caret(&self, caret: Hsla, cx: &mut App) {
        let style = editor_style(caret, cx);
        self.composer
            .update(cx, |field, _| field.set_editor_style(style));
    }
}

/// Whether the command line itself moved. A field that only grows or shrinks keeps one of its
/// horizontal edges where it was.
fn field_moved(before: Bounds<Pixels>, after: Bounds<Pixels>) -> bool {
    let differ = |a: Pixels, b: Pixels| (a - b).abs() > px(1.);
    differ(before.left(), after.left())
        || (differ(before.top(), after.top()) && differ(before.bottom(), after.bottom()))
}

/// A shape counted from the field, in the window.
fn from_field(shape: Quad, input: Bounds<Pixels>) -> Quad {
    Quad {
        corners: shape.corners.map(|mut corner| {
            corner.x += f32::from(input.origin.x);
            corner.y += f32::from(input.origin.y);
            corner
        }),
    }
}

#[cfg(test)]
thread_local! {
    /// How many of the field's display rows were read for their letters.
    pub(crate) static ROWS_READ: Cell<usize> = const { Cell::new(0) };
}

/// Each word the field shows, row by row, and where the field paints it.
fn field_words(field: &TextareaState, input: Bounds<Pixels>) -> Vec<(SharedString, Point<Pixels>)> {
    let value = field.text();
    let map = field.display_map();
    let mut words = Vec::new();
    for row in rows_on_screen(field, input) {
        let start = map.display_row_column_to_offset(row, 0);
        let end = map.display_row_column_to_offset(row, value.len());
        let Ok(text) = value.try_slice(start..end) else {
            continue;
        };
        let text = text.to_string();
        let mut at = start;
        #[cfg(test)]
        ROWS_READ.with(|rows| rows.set(rows.get() + 1));
        for piece in text.split_inclusive(char::is_whitespace) {
            let word = piece.trim_end();
            // A row half scrolled out of view may have nothing to draw again.
            if !word.is_empty()
                && let Some(place) = field.range_to_bounds(&(at..at))
                && place.bottom() > input.top()
                && place.top() < input.bottom()
            {
                words.push((SharedString::from(word.to_owned()), place.origin));
            }
            at += piece.len();
        }
    }
    words
}

/// The field's display rows that can be seen in `input`, so that the work of a slide does not
/// grow with the command.
fn rows_on_screen(field: &TextareaState, input: Bounds<Pixels>) -> Range<usize> {
    // Counted from where the field painted the first line it laid out, which may start above.
    let (Some(lines), Some(line_height)) = (field.visible_row_range(), field.line_height()) else {
        return 0..0;
    };
    let start = field.text().line_start_offset(lines.start);
    let Some(place) = field.range_to_bounds(&(start..start)) else {
        return 0..0;
    };
    let map = field.display_map();
    let first = map.offset_to_display_row(start, false);
    let rows_above = |y: Pixels| ((y - place.top()) / line_height).max(0.);
    let from = first + rows_above(input.top()).floor() as usize;
    let to = first + rows_above(input.bottom()).ceil() as usize;
    from..to.min(map.display_row_count())
}

/// Each word of the suggested part of the command, and where it is drawn.
fn suggestion_words(drawn: &DrawnSuggestion) -> Vec<(SharedString, Point<Pixels>)> {
    let left = drawn.layout.bounds().left();
    let mut words: Vec<(String, Point<Pixels>)> = Vec::new();
    let mut open = false;
    let Some(rest) = drawn.text.get(drawn.typed..) else {
        return Vec::new();
    };
    for (at, letter) in rest.char_indices() {
        let at = drawn.typed + at;
        if letter.is_whitespace() {
            open = false;
            continue;
        }
        // Where the letter ends is on its own row; where it starts is, after a soft wrap, still
        // the end of the row above.
        let (Some(before), Some(after)) = (
            drawn.layout.position_for_index(at),
            drawn.layout.position_for_index(at + letter.len_utf8()),
        ) else {
            continue;
        };
        let start = if before.y == after.y {
            before
        } else {
            point(left, after.y)
        };
        match words
            .last_mut()
            .filter(|(_, from)| open && from.y == start.y)
        {
            Some((word, _)) => word.push(letter),
            None => words.push((letter.to_string(), start)),
        }
        open = true;
    }
    words
        .into_iter()
        .map(|(word, origin)| (word.into(), origin))
        .collect()
}

/// The style `Input` gives its field (`input/input.rs` in gpui-component), with `caret` for its
/// caret. A multi-line field folds nothing, so it needs no fold icons.
fn editor_style(caret: Hsla, cx: &App) -> InputEditorStyle {
    let theme = cx.theme();
    let highlight = &theme.highlight_theme;
    InputEditorStyle {
        foreground: theme.foreground,
        muted_foreground: theme.muted_foreground,
        // `Theme::editor_background`, which is private.
        background: highlight
            .style
            .editor_background
            .unwrap_or_else(|| theme.input_background()),
        border: theme.border,
        selection: theme.selection,
        caret,
        diagnostics: DiagnosticColors {
            error: highlight.style.status.error(cx),
            warning: highlight.style.status.warning(cx),
            info: highlight.style.status.info(cx),
            hint: highlight.style.status.hint(cx),
        },
        highlight_styles: highlight.clone(),
        editor_invisible: highlight.style.editor_invisible,
        editor_active_line: highlight.style.editor_active_line,
        editor_gutter_background: highlight.style.editor_gutter_background,
        fold_icon_renderer: None,
    }
}

/// Whether the cursor got from `before` to `after`, each a text and the cursor's byte in it, by one
/// character: over it, having typed it or having deleted it.
fn moved_one_character((old, from): (&Rope, usize), (new, to): (&Rope, usize)) -> bool {
    // A character that is gone is read in the text that had it.
    let text = if new.len() < old.len() { old } else { new };
    let passed = from.min(to)..from.max(to);
    // No character takes more than four bytes.
    passed.len() <= 4
        && text
            .try_slice(passed)
            .is_ok_and(|passed| passed.chars().count() == 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wide_character_typed_deleted_or_passed_is_one_character() {
        let moved_one_character = |(old, from): (&str, usize), (new, to): (&str, usize)| {
            moved_one_character((&Rope::from(old), from), (&Rope::from(new), to))
        };
        // Over it, either way.
        assert!(moved_one_character(("a\u{65e5}", 4), ("a\u{65e5}", 1)));
        assert!(moved_one_character(("a\u{65e5}", 1), ("a\u{65e5}", 4)));
        // Typed and deleted.
        assert!(moved_one_character(("a", 1), ("a\u{65e5}", 4)));
        assert!(moved_one_character(("a\u{65e5}", 4), ("a", 1)));
        // A word, a line and a change elsewhere are not.
        assert!(!moved_one_character(("echo abc", 8), ("echo abc", 5)));
        assert!(!moved_one_character(("echo abc", 8), ("echo ", 5)));
        assert!(!moved_one_character(("ab", 2), ("ab", 2)));
    }
}
