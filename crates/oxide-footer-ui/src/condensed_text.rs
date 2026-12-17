//! Single-line text element that compresses horizontally (`scale_x`) while keeping its
//! vertical font size unchanged.

use gpui_kit::{
    App, Bounds, Element, ElementId, Font, GlobalElementId, Hsla, InspectorElementId, LayoutId,
    Pixels, ShapedLine, SharedString, TextAlign, TextRun, Window, point, px, size,
};

pub(crate) struct CondensedText {
    text: SharedString,
    font: Font,
    font_size: Pixels,
    color: Hsla,
    scale_x: f32,
}

impl CondensedText {
    pub(crate) fn new(
        text: impl Into<SharedString>,
        font: Font,
        font_size: Pixels,
        color: Hsla,
        scale_x: f32,
    ) -> Self {
        Self {
            text: text.into(),
            font,
            font_size,
            color,
            scale_x: scale_x.clamp(0.65, 1.0),
        }
    }
}

pub(crate) struct CondensedTextState {
    line: ShapedLine,
    line_height: Pixels,
}

impl Element for CondensedText {
    type RequestLayoutState = CondensedTextState;
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let run = TextRun {
            len: self.text.len(),
            font: self.font.clone(),
            color: self.color,
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let line = window
            .text_system()
            .shape_line(self.text.clone(), self.font_size, &[run], None);
        let line_height = self.font_size * 1.35;
        let width = line.width * self.scale_x;

        let mut style = gpui_kit::Style::default();
        style.size = size(width.into(), line_height.into());
        style.flex_shrink = 0.0;
        let layout_id = window.request_layout(style, [], cx);
        (layout_id, CondensedTextState { line, line_height })
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        _window: &mut Window,
        _cx: &mut App,
    ) -> Self::PrepaintState {
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        state: &mut Self::RequestLayoutState,
        _prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        if (self.scale_x - 1.0).abs() < 0.005 {
            let _ = state.line.paint(
                bounds.origin,
                state.line_height,
                TextAlign::Left,
                None,
                window,
                cx,
            );
            return;
        }

        let line = &state.line;
        let half_leading = ((state.line_height - (line.ascent + line.descent)) / 2.0).max(px(0.0));
        let baseline = bounds.origin + point(px(0.0), half_leading + line.ascent);

        for run in &line.runs {
            for glyph in &run.glyphs {
                if glyph.is_emoji {
                    let _ = window.paint_emoji(
                        baseline + point(glyph.position.x * self.scale_x, glyph.position.y),
                        run.font_id,
                        glyph.id,
                        self.font_size,
                    );
                } else {
                    let _ = window.paint_glyph(
                        baseline + point(glyph.position.x * self.scale_x, glyph.position.y),
                        run.font_id,
                        glyph.id,
                        self.font_size,
                        self.color,
                    );
                }
            }
        }
    }
}
