//! The Code editor's options (`oxide:code-editor:v1` schema).

use serde::{Deserialize, Serialize};

pub const TAB_SIZE_OPTIONS: &[u16] = &[2, 4, 8];
pub const LINE_HEIGHT_OPTIONS: &[f32] = &[0.0, 1.2, 1.4, 1.5, 1.6, 1.8, 2.0];
pub const AUTO_SAVE_DELAY_OPTIONS: &[u32] = &[500, 1000, 2000, 5000];
pub const CURSOR_SURROUNDING_LINES_OPTIONS: &[u16] = &[0, 1, 3, 5, 10];
pub const DEFAULT_AUTO_SAVE_DELAY_MS: u32 = 1000;
pub const DEFAULT_CURSOR_SURROUNDING_LINES: u16 = 3;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AutoSaveOption {
    #[default]
    Off,
    AfterDelay,
    OnFocusChange,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WordWrapOption {
    Off,
    On,
    WordWrapColumn,
    Bounded,
}

/// What a table wider than the Markdown preview does.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MarkdownTablesOption {
    /// Columns keep a readable width and the table scrolls sideways.
    #[default]
    Scroll,
    /// Columns shrink to fit the preview and their text wraps.
    Wrap,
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

fn default_true() -> bool {
    true
}

fn default_auto_save_delay_ms() -> u32 {
    DEFAULT_AUTO_SAVE_DELAY_MS
}

fn default_cursor_surrounding_lines() -> u16 {
    DEFAULT_CURSOR_SURROUNDING_LINES
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CodeEditorSettings {
    pub tab_size: u16,
    pub insert_spaces: bool,
    #[serde(default = "default_true")]
    pub detect_indentation: bool,
    pub word_wrap: WordWrapOption,
    pub line_numbers: LineNumbersOption,
    pub render_whitespace: RenderWhitespaceOption,
    pub bracket_pair_colorization: bool,
    #[serde(default = "default_true")]
    pub indent_guides: bool,
    #[serde(default = "default_true")]
    pub git_gutter: bool,
    #[serde(default = "default_true")]
    pub inlay_hints: bool,
    pub auto_indent: AutoIndentOption,
    #[serde(default = "default_true")]
    pub auto_closing_brackets: bool,
    #[serde(default = "default_true")]
    pub auto_closing_quotes: bool,
    pub format_on_paste: bool,
    #[serde(default)]
    pub format_on_save: bool,
    #[serde(default)]
    pub auto_save: AutoSaveOption,
    #[serde(default = "default_auto_save_delay_ms")]
    pub auto_save_delay_ms: u32,
    #[serde(default)]
    pub trim_trailing_whitespace: bool,
    #[serde(default)]
    pub insert_final_newline: bool,
    #[serde(default = "default_cursor_surrounding_lines")]
    pub cursor_surrounding_lines: u16,
    pub scroll_beyond_last_line: bool,
    pub line_height: f32,
    #[serde(default)]
    pub markdown_tables: MarkdownTablesOption,
}

impl Default for CodeEditorSettings {
    fn default() -> Self {
        Self {
            tab_size: 4,
            insert_spaces: true,
            detect_indentation: true,
            word_wrap: WordWrapOption::Off,
            line_numbers: LineNumbersOption::On,
            render_whitespace: RenderWhitespaceOption::Selection,
            bracket_pair_colorization: true,
            indent_guides: true,
            git_gutter: true,
            inlay_hints: true,
            auto_indent: AutoIndentOption::Full,
            auto_closing_brackets: true,
            auto_closing_quotes: true,
            format_on_paste: true,
            format_on_save: false,
            auto_save: AutoSaveOption::Off,
            auto_save_delay_ms: DEFAULT_AUTO_SAVE_DELAY_MS,
            trim_trailing_whitespace: false,
            insert_final_newline: false,
            cursor_surrounding_lines: DEFAULT_CURSOR_SURROUNDING_LINES,
            scroll_beyond_last_line: false,
            line_height: 0.0,
            markdown_tables: MarkdownTablesOption::Scroll,
        }
    }
}

impl CodeEditorSettings {
    pub fn normalized(mut self) -> Self {
        if !TAB_SIZE_OPTIONS.contains(&self.tab_size) {
            self.tab_size = 4;
        }
        if self.auto_save_delay_ms < 100 || self.auto_save_delay_ms > 60_000 {
            self.auto_save_delay_ms = DEFAULT_AUTO_SAVE_DELAY_MS;
        }
        if self.cursor_surrounding_lines > 20 {
            self.cursor_surrounding_lines = DEFAULT_CURSOR_SURROUNDING_LINES;
        }
        if self.line_height != 0.0
            && (!self.line_height.is_finite() || self.line_height < 1.0 || self.line_height > 4.0)
        {
            self.line_height = 0.0;
        }
        self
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
        assert!(parsed.indent_guides);
    }

    #[test]
    fn indent_guides_defaults_to_true() {
        assert!(CodeEditorSettings::default().indent_guides);
    }

    #[test]
    fn git_gutter_defaults_to_true_and_roundtrips() {
        assert!(CodeEditorSettings::default().git_gutter);
        let disabled = CodeEditorSettings {
            git_gutter: false,
            ..Default::default()
        };
        let roundtrip: CodeEditorSettings =
            serde_json::from_str(&serde_json::to_string(&disabled).expect("serialize"))
                .expect("roundtrip");
        assert!(!roundtrip.git_gutter);
    }

    #[test]
    fn inlay_hints_defaults_to_true_and_roundtrips() {
        assert!(CodeEditorSettings::default().inlay_hints);
        let disabled = CodeEditorSettings {
            inlay_hints: false,
            ..Default::default()
        };
        let roundtrip: CodeEditorSettings =
            serde_json::from_str(&serde_json::to_string(&disabled).expect("serialize"))
                .expect("roundtrip");
        assert!(!roundtrip.inlay_hints);
        let legacy_json = r#"{
            "tabSize": 4,
            "insertSpaces": true,
            "wordWrap": "off",
            "lineNumbers": "on",
            "renderWhitespace": "selection",
            "bracketPairColorization": true,
            "autoIndent": "full",
            "formatOnPaste": true,
            "scrollBeyondLastLine": false,
            "lineHeight": 0.0
        }"#;
        let parsed: CodeEditorSettings =
            serde_json::from_str(legacy_json).expect("deserialize legacy settings");
        assert!(parsed.inlay_hints);
    }

    #[test]
    fn format_on_save_defaults_to_false_and_deserializes_legacy_json() {
        assert!(!CodeEditorSettings::default().format_on_save);

        let legacy_json = r#"{
            "tabSize": 4,
            "insertSpaces": true,
            "wordWrap": "off",
            "lineNumbers": "on",
            "renderWhitespace": "selection",
            "bracketPairColorization": true,
            "autoIndent": "full",
            "formatOnPaste": true,
            "scrollBeyondLastLine": false,
            "lineHeight": 0.0
        }"#;
        let parsed: CodeEditorSettings =
            serde_json::from_str(legacy_json).expect("deserialize legacy settings");
        assert!(!parsed.format_on_save);

        let enabled = CodeEditorSettings {
            format_on_save: true,
            ..Default::default()
        };
        let roundtrip: CodeEditorSettings =
            serde_json::from_str(&serde_json::to_string(&enabled).expect("serialize"))
                .expect("roundtrip");
        assert!(roundtrip.format_on_save);
    }

    #[test]
    fn markdown_tables_default_to_scroll_and_roundtrip() {
        let mut stored =
            serde_json::to_value(CodeEditorSettings::default()).expect("serialize defaults");
        stored
            .as_object_mut()
            .expect("an object")
            .remove("markdownTables")
            .expect("the option is stored as markdownTables");
        let legacy: CodeEditorSettings =
            serde_json::from_value(stored).expect("deserialize legacy settings");
        assert_eq!(legacy.markdown_tables, MarkdownTablesOption::Scroll);

        let wrapped = CodeEditorSettings {
            markdown_tables: MarkdownTablesOption::Wrap,
            ..Default::default()
        };
        let json = serde_json::to_value(&wrapped).expect("serialize");
        assert_eq!(json["markdownTables"], "wrap");
        let roundtrip: CodeEditorSettings = serde_json::from_value(json).expect("roundtrip");
        assert_eq!(roundtrip, wrapped);
    }

    #[test]
    fn autosave_hygiene_and_surrounding_lines_defaults_and_roundtrip() {
        let legacy_json = r#"{
            "tabSize": 4,
            "insertSpaces": true,
            "wordWrap": "off",
            "lineNumbers": "on",
            "renderWhitespace": "selection",
            "bracketPairColorization": true,
            "autoIndent": "full",
            "formatOnPaste": true,
            "scrollBeyondLastLine": false,
            "lineHeight": 0.0
        }"#;
        let parsed: CodeEditorSettings =
            serde_json::from_str(legacy_json).expect("deserialize legacy settings");
        assert!(parsed.detect_indentation);
        assert_eq!(parsed.auto_save, AutoSaveOption::Off);
        assert_eq!(parsed.auto_save_delay_ms, 1000);
        assert!(!parsed.trim_trailing_whitespace);
        assert!(!parsed.insert_final_newline);
        assert_eq!(parsed.cursor_surrounding_lines, 3);

        let custom = CodeEditorSettings {
            detect_indentation: false,
            auto_save: AutoSaveOption::AfterDelay,
            auto_save_delay_ms: 2000,
            trim_trailing_whitespace: true,
            insert_final_newline: true,
            cursor_surrounding_lines: 5,
            ..Default::default()
        };
        let roundtrip: CodeEditorSettings =
            serde_json::from_str(&serde_json::to_string(&custom).expect("serialize"))
                .expect("roundtrip");
        assert_eq!(roundtrip, custom);

        let clamped = CodeEditorSettings {
            auto_save_delay_ms: 5,
            cursor_surrounding_lines: 99,
            ..Default::default()
        }
        .normalized();
        assert_eq!(clamped.auto_save_delay_ms, DEFAULT_AUTO_SAVE_DELAY_MS);
        assert_eq!(
            clamped.cursor_surrounding_lines,
            DEFAULT_CURSOR_SURROUNDING_LINES
        );
    }
}
