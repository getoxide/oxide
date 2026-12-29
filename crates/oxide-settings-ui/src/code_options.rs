//! How each Code option reads and writes the editor's settings, as the switch or the choice Settings
//! show for it.

use oxide_ui::preferences::{
    AUTO_SAVE_DELAY_OPTIONS, AutoIndentOption, AutoSaveOption, CURSOR_SURROUNDING_LINES_OPTIONS,
    CodeEditorSettings, LINE_HEIGHT_OPTIONS, LineNumbersOption, MarkdownTablesOption,
    RenderWhitespaceOption, TAB_SIZE_OPTIONS, WordWrapOption,
};

use crate::catalogue::OptionId;

// The stored values, in the order the catalogue names the choices.
const LINE_NUMBERS: &[LineNumbersOption] = &[
    LineNumbersOption::On,
    LineNumbersOption::Off,
    LineNumbersOption::Relative,
];
const WORD_WRAP: &[WordWrapOption] = &[
    WordWrapOption::Off,
    WordWrapOption::On,
    WordWrapOption::WordWrapColumn,
    WordWrapOption::Bounded,
];
const AUTO_SAVE: &[AutoSaveOption] = &[
    AutoSaveOption::Off,
    AutoSaveOption::AfterDelay,
    AutoSaveOption::OnFocusChange,
];
const AUTO_INDENT: &[AutoIndentOption] = &[
    AutoIndentOption::None,
    AutoIndentOption::Keep,
    AutoIndentOption::Brackets,
    AutoIndentOption::Advanced,
    AutoIndentOption::Full,
];
const WHITESPACE: &[RenderWhitespaceOption] = &[
    RenderWhitespaceOption::None,
    RenderWhitespaceOption::Boundary,
    RenderWhitespaceOption::Selection,
    RenderWhitespaceOption::Trailing,
    RenderWhitespaceOption::All,
];
const MARKDOWN_TABLES: &[MarkdownTablesOption] =
    &[MarkdownTablesOption::Scroll, MarkdownTablesOption::Wrap];

/// The field a Code switch turns on and off; `None` for every other option.
fn switch_field(settings: &mut CodeEditorSettings, id: OptionId) -> Option<&mut bool> {
    Some(match id {
        OptionId::FormatOnSave => &mut settings.format_on_save,
        OptionId::TrimTrailing => &mut settings.trim_trailing_whitespace,
        OptionId::FinalNewline => &mut settings.insert_final_newline,
        OptionId::InsertSpaces => &mut settings.insert_spaces,
        OptionId::DetectIndentation => &mut settings.detect_indentation,
        OptionId::CloseBrackets => &mut settings.auto_closing_brackets,
        OptionId::CloseQuotes => &mut settings.auto_closing_quotes,
        OptionId::FormatOnPaste => &mut settings.format_on_paste,
        OptionId::GitMargin => &mut settings.git_gutter,
        OptionId::InlayHints => &mut settings.inlay_hints,
        OptionId::IndentGuides => &mut settings.indent_guides,
        OptionId::BracketColors => &mut settings.bracket_pair_colorization,
        OptionId::ScrollBeyond => &mut settings.scroll_beyond_last_line,
        _ => return None,
    })
}

/// Whether the Code switch `id` is on; `None` when it is not a Code switch.
pub fn code_switch(settings: &CodeEditorSettings, id: OptionId) -> Option<bool> {
    switch_field(&mut settings.clone(), id).map(|field| *field)
}

pub fn set_code_switch(settings: &mut CodeEditorSettings, id: OptionId, on: bool) {
    if let Some(field) = switch_field(settings, id) {
        *field = on;
    }
}

fn position<T: PartialEq>(values: &[T], value: &T) -> Option<usize> {
    values.iter().position(|candidate| candidate == value)
}

/// Which of the option's choices is stored; `None` when it is not a Code choice, or when the file
/// holds a value Settings do not offer.
pub fn code_choice(settings: &CodeEditorSettings, id: OptionId) -> Option<usize> {
    match id {
        OptionId::LineHeight => position(LINE_HEIGHT_OPTIONS, &settings.line_height),
        OptionId::LineNumbers => position(LINE_NUMBERS, &settings.line_numbers),
        OptionId::WordWrap => position(WORD_WRAP, &settings.word_wrap),
        OptionId::AutoSave => position(AUTO_SAVE, &settings.auto_save),
        OptionId::AutoSaveDelay => position(AUTO_SAVE_DELAY_OPTIONS, &settings.auto_save_delay_ms),
        OptionId::TabWidth => position(TAB_SIZE_OPTIONS, &settings.tab_size),
        OptionId::AutoIndent => position(AUTO_INDENT, &settings.auto_indent),
        OptionId::Whitespace => position(WHITESPACE, &settings.render_whitespace),
        OptionId::CursorLines => position(
            CURSOR_SURROUNDING_LINES_OPTIONS,
            &settings.cursor_surrounding_lines,
        ),
        OptionId::MarkdownTables => position(MARKDOWN_TABLES, &settings.markdown_tables),
        _ => None,
    }
}

/// Stores the choice at `index`; anything else leaves the settings as they are.
pub fn set_code_choice(settings: &mut CodeEditorSettings, id: OptionId, index: usize) {
    fn pick<T: Copy>(field: &mut T, values: &[T], index: usize) {
        if let Some(value) = values.get(index) {
            *field = *value;
        }
    }
    match id {
        OptionId::LineHeight => pick(&mut settings.line_height, LINE_HEIGHT_OPTIONS, index),
        OptionId::LineNumbers => pick(&mut settings.line_numbers, LINE_NUMBERS, index),
        OptionId::WordWrap => pick(&mut settings.word_wrap, WORD_WRAP, index),
        OptionId::AutoSave => pick(&mut settings.auto_save, AUTO_SAVE, index),
        OptionId::AutoSaveDelay => pick(
            &mut settings.auto_save_delay_ms,
            AUTO_SAVE_DELAY_OPTIONS,
            index,
        ),
        OptionId::TabWidth => pick(&mut settings.tab_size, TAB_SIZE_OPTIONS, index),
        OptionId::AutoIndent => pick(&mut settings.auto_indent, AUTO_INDENT, index),
        OptionId::Whitespace => pick(&mut settings.render_whitespace, WHITESPACE, index),
        OptionId::CursorLines => pick(
            &mut settings.cursor_surrounding_lines,
            CURSOR_SURROUNDING_LINES_OPTIONS,
            index,
        ),
        OptionId::MarkdownTables => pick(&mut settings.markdown_tables, MARKDOWN_TABLES, index),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalogue::{Control, OPTIONS, OptionSpec, SettingsPage};

    fn code_options() -> impl Iterator<Item = &'static OptionSpec> {
        OPTIONS
            .iter()
            .filter(|option| option.page == SettingsPage::Code)
    }

    #[test]
    fn every_code_option_reads_back_what_it_writes() {
        for option in code_options() {
            let id = option.id;
            match option.control {
                Control::Switch => {
                    for on in [true, false] {
                        let mut settings = CodeEditorSettings::default();
                        set_code_switch(&mut settings, id, on);
                        assert_eq!(code_switch(&settings, id), Some(on), "{id:?}");
                    }
                }
                Control::Choice(choices) => {
                    for index in 0..choices.len() {
                        let mut settings = CodeEditorSettings::default();
                        set_code_choice(&mut settings, id, index);
                        assert_eq!(code_choice(&settings, id), Some(index), "{id:?}");
                    }
                }
                Control::Font(_) => {}
                other => panic!("{id:?} has no Code setting for {other:?}"),
            }
        }
    }

    #[test]
    fn the_defaults_are_the_ones_the_editor_had() {
        let defaults = CodeEditorSettings::default();
        let shown: Vec<(&str, &str)> = code_options()
            .filter_map(|option| {
                let value = match option.control {
                    Control::Switch => {
                        if code_switch(&defaults, option.id)? {
                            "On"
                        } else {
                            "Off"
                        }
                    }
                    Control::Choice(choices) => choices[code_choice(&defaults, option.id)?],
                    _ => return None,
                };
                Some((option.label, value))
            })
            .collect();
        assert_eq!(
            shown,
            [
                ("Line height", "Automatic"),
                ("Line numbers", "On"),
                ("Wrap long lines", "Never"),
                ("Save automatically", "Off"),
                ("Pause before saving", "1 second"),
                ("Format on save", "Off"),
                ("Remove trailing spaces on save", "Off"),
                ("End files with a new line on save", "Off"),
                ("Tab width", "4"),
                ("Insert spaces when pressing Tab", "On"),
                ("Follow each file's own indentation", "On"),
                ("Indent new lines", "By language, and fix as I type"),
                ("Close brackets", "On"),
                ("Close quotes", "On"),
                ("Format on paste", "On"),
                ("Git changes in the margin", "On"),
                ("Type and parameter hints", "On"),
                ("Indentation guides", "On"),
                ("Colored bracket pairs", "On"),
                ("Show spaces and tabs", "In the selection"),
                ("Scroll past the last line", "Off"),
                ("Lines kept visible around the cursor", "3 lines"),
                ("Wide tables in Markdown preview", "Scroll sideways"),
            ]
        );
    }
}
