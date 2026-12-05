//! Persisted Code editor settings (`oxide:code-editor:v1` schema).

use serde::{Deserialize, Serialize};

use crate::storage::{UiStorage, keys};

pub const TAB_SIZE_OPTIONS: &[u16] = &[2, 4, 8];
pub const LINE_HEIGHT_OPTIONS: &[f32] = &[0.0, 1.2, 1.4, 1.5, 1.6, 1.8, 2.0];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WordWrapOption {
    Off,
    On,
    WordWrapColumn,
    Bounded,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum LineNumbersOption {
    On,
    Off,
    Relative,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RenderWhitespaceOption {
    None,
    Boundary,
    Selection,
    Trailing,
    All,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AutoIndentOption {
    None,
    Keep,
    Brackets,
    Advanced,
    Full,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CursorStyleOption {
    Line,
    Block,
    Underline,
    LineThin,
    BlockOutline,
    UnderlineThin,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CursorBlinkingOption {
    Blink,
    Smooth,
    Phase,
    Expand,
    Solid,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CodeEditorSettings {
    pub tab_size: u16,
    pub insert_spaces: bool,
    pub word_wrap: WordWrapOption,
    pub line_numbers: LineNumbersOption,
    pub minimap: bool,
    pub sticky_scroll: bool,
    pub render_whitespace: RenderWhitespaceOption,
    pub bracket_pair_colorization: bool,
    pub font_ligatures: bool,
    pub auto_indent: AutoIndentOption,
    #[serde(default = "default_true")]
    pub auto_closing_brackets: bool,
    #[serde(default = "default_true")]
    pub auto_closing_quotes: bool,
    pub format_on_paste: bool,
    pub smooth_scrolling: bool,
    pub scroll_beyond_last_line: bool,
    pub cursor_style: CursorStyleOption,
    pub cursor_blinking: CursorBlinkingOption,
    pub line_height: f32,
}

impl Default for CodeEditorSettings {
    fn default() -> Self {
        Self {
            tab_size: 4,
            insert_spaces: true,
            word_wrap: WordWrapOption::Off,
            line_numbers: LineNumbersOption::On,
            minimap: false,
            sticky_scroll: true,
            render_whitespace: RenderWhitespaceOption::Selection,
            bracket_pair_colorization: true,
            font_ligatures: false,
            auto_indent: AutoIndentOption::Full,
            auto_closing_brackets: true,
            auto_closing_quotes: true,
            format_on_paste: true,
            smooth_scrolling: true,
            scroll_beyond_last_line: false,
            cursor_style: CursorStyleOption::Line,
            cursor_blinking: CursorBlinkingOption::Blink,
            line_height: 0.0,
        }
    }
}

impl CodeEditorSettings {
    pub fn normalized(mut self) -> Self {
        if !TAB_SIZE_OPTIONS.contains(&self.tab_size) {
            self.tab_size = 4;
        }
        if self.line_height != 0.0
            && (!self.line_height.is_finite() || self.line_height < 1.0 || self.line_height > 4.0)
        {
            self.line_height = 0.0;
        }
        self
    }

    pub fn load(storage: &UiStorage) -> Self {
        storage
            .read::<Self>(keys::CODE_EDITOR)
            .map(Self::normalized)
            .unwrap_or_default()
    }

    pub fn save(&self, storage: &UiStorage) -> Self {
        let next = self.clone().normalized();
        storage.write(keys::CODE_EDITOR, &next);
        next
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_invalid_tab_size_and_line_height() {
        let settings = CodeEditorSettings {
            tab_size: 99,
            line_height: 12.0,
            ..Default::default()
        }
        .normalized();
        assert_eq!(settings.tab_size, 4);
        assert_eq!(settings.line_height, 0.0);
    }

    #[test]
    fn legacy_settings_json_defaults_auto_closing_flags_to_true() {
        let legacy_json = r#"{
            "tabSize": 4,
            "insertSpaces": true,
            "wordWrap": "off",
            "lineNumbers": "on",
            "minimap": false,
            "stickyScroll": true,
            "renderWhitespace": "selection",
            "bracketPairColorization": true,
            "fontLigatures": false,
            "autoIndent": "full",
            "formatOnPaste": true,
            "smoothScrolling": true,
            "scrollBeyondLastLine": false,
            "cursorStyle": "line",
            "cursorBlinking": "blink",
            "lineHeight": 0.0
        }"#;
        let parsed: CodeEditorSettings =
            serde_json::from_str(legacy_json).expect("deserialize legacy settings");
        assert!(parsed.auto_closing_brackets);
        assert!(parsed.auto_closing_quotes);
    }
}
