//! What Settings hold: the eight pages, every option with its page, group, plain label and choices,
//! and the search over them. Nothing here draws or stores anything, so each page, the search
//! results and the reset buttons are built from one list.

use std::ops::Range;

use oxide_ui::assets::LucideIcon;
use oxide_ui::preferences::CursorMovement;
use oxide_ui::theme::FontRole;

/// One page of Settings, in navigation order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SettingsPage {
    General,
    Appearance,
    Shortcuts,
    Terminal,
    Code,
    Languages,
    Projects,
    Github,
}

impl SettingsPage {
    pub const ALL: [Self; 8] = [
        Self::General,
        Self::Appearance,
        Self::Shortcuts,
        Self::Terminal,
        Self::Code,
        Self::Languages,
        Self::Projects,
        Self::Github,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::General => "General",
            Self::Appearance => "Appearance",
            Self::Shortcuts => "Shortcuts",
            Self::Terminal => "Terminal",
            Self::Code => "Code",
            Self::Languages => "Languages",
            Self::Projects => "Projects",
            Self::Github => "GitHub",
        }
    }

    /// The navigation group the page sits in; the first three have none.
    pub fn section(self) -> Option<&'static str> {
        match self {
            Self::General | Self::Appearance | Self::Shortcuts => None,
            Self::Terminal | Self::Code | Self::Languages => Some("Work"),
            Self::Projects | Self::Github => Some("Sources"),
        }
    }

    /// The line under the page title that says what the page is for.
    pub fn lead(self) -> &'static str {
        match self {
            Self::General => "How Oxide starts, updates and behaves in the background.",
            Self::Appearance => "Colors and text of the interface. Changes apply right away.",
            Self::Shortcuts => {
                "Click a shortcut, then press the new keys. Backspace removes it, Esc cancels."
            }
            Self::Terminal => {
                "Text, cursor and shell of your Terminals. Shell changes apply to Terminals you open from now on."
            }
            Self::Code => {
                "How the editor looks and types. Changes apply right away to every open file."
            }
            Self::Languages => {
                "Language servers give the editor completions, errors and type hints."
            }
            Self::Projects => "Where Oxide looks for Git repositories.",
            Self::Github => "Issues and pull requests come through Git and the GitHub CLI.",
        }
    }

    pub fn icon(self) -> LucideIcon {
        match self {
            Self::General => LucideIcon::SlidersHorizontal,
            Self::Appearance => LucideIcon::Palette,
            Self::Shortcuts => LucideIcon::Keyboard,
            Self::Terminal => LucideIcon::SquareTerminal,
            Self::Code => LucideIcon::Code,
            Self::Languages => LucideIcon::Braces,
            Self::Projects => LucideIcon::FolderGit2,
            Self::Github => LucideIcon::Github,
        }
    }

    /// The element id of the page's entry in the navigation.
    pub fn test_id(self) -> &'static str {
        match self {
            Self::General => "settings-tab-general",
            Self::Appearance => "settings-tab-appearance",
            Self::Shortcuts => "settings-tab-shortcuts",
            Self::Terminal => "settings-tab-terminal",
            Self::Code => "settings-tab-code",
            Self::Languages => "settings-tab-languages",
            Self::Projects => "settings-tab-projects",
            Self::Github => "settings-tab-github",
        }
    }

    /// The groups of the page, in the order they are drawn.
    pub fn groups(self) -> Vec<&'static str> {
        let mut groups: Vec<&'static str> = Vec::new();
        for option in OPTIONS.iter().filter(|option| option.page == self) {
            if groups.last() != Some(&option.group) {
                groups.push(option.group);
            }
        }
        groups
    }
}

/// One option, or one block of related controls such as the list of language servers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OptionId {
    RestoreSession,
    Oxygen,
    ShowFooter,
    HoverSidebar,
    HoverDock,
    ServersOutside,
    Updates,
    Theme,
    InterfaceFont,
    ReadingFont,
    OtherFonts,
    TerminalFont,
    CursorMovement,
    Shell,
    ShellConfig,
    ShowCondaEnv,
    SshUpload,
    EditorFont,
    LineHeight,
    LineNumbers,
    WordWrap,
    AutoSave,
    AutoSaveDelay,
    FormatOnSave,
    TrimTrailing,
    FinalNewline,
    TabWidth,
    InsertSpaces,
    DetectIndentation,
    AutoIndent,
    CloseBrackets,
    CloseQuotes,
    FormatOnPaste,
    GitMargin,
    InlayHints,
    IndentGuides,
    BracketColors,
    Whitespace,
    ScrollBeyond,
    CursorLines,
    MarkdownTables,
    LanguageServers,
    ScanFolders,
    GithubAccount,
    AutoOpenPullRequests,
    MergedLinger,
    CommandLineTools,
}

/// How an option is changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Control {
    Switch,
    /// Fixed choices, in the order they are offered.
    Choice(&'static [&'static str]),
    /// Fixed choices that each say what they do, one under the other whatever their number.
    DescribedChoice {
        labels: &'static [&'static str],
        explanations: &'static [&'static str],
    },
    Font(FontRole),
    /// The shells found on this computer.
    Shell,
    /// A whole number typed by hand.
    Number,
    /// A block that draws its own rows and has no default to go back to.
    Block,
}

/// Longest list of choices drawn side by side; longer ones use a menu.
pub const MAX_SIDE_BY_SIDE: usize = 3;

const CURSOR_MOVEMENTS: [&str; 4] = [
    CursorMovement::ALL[0].label(),
    CursorMovement::ALL[1].label(),
    CursorMovement::ALL[2].label(),
    CursorMovement::ALL[3].label(),
];
const CURSOR_MOVEMENT_EXPLANATIONS: [&str; 4] = [
    CursorMovement::ALL[0].description(),
    CursorMovement::ALL[1].description(),
    CursorMovement::ALL[2].description(),
    CursorMovement::ALL[3].description(),
];

pub struct OptionSpec {
    pub id: OptionId,
    pub page: SettingsPage,
    pub group: &'static str,
    pub label: &'static str,
    pub note: Option<&'static str>,
    pub control: Control,
    /// Names the option had before, technical terms and synonyms: searched, never shown.
    pub keywords: &'static str,
}

const fn option(
    id: OptionId,
    page: SettingsPage,
    group: &'static str,
    label: &'static str,
    note: Option<&'static str>,
    control: Control,
    keywords: &'static str,
) -> OptionSpec {
    OptionSpec {
        id,
        page,
        group,
        label,
        note,
        control,
        keywords,
    }
}

/// Every option of Settings, in the order the pages draw them.
pub static OPTIONS: &[OptionSpec] = &[
    option(
        OptionId::RestoreSession,
        SettingsPage::General,
        "Startup",
        "Reopen Terminals and files at launch",
        Some(
            "Each Terminal comes back with its folder and recent output, in a new shell. Turning this off forgets the saved session.",
        ),
        Control::Switch,
        "Session restore Terminals reopen previous last start",
    ),
    option(
        OptionId::Oxygen,
        SettingsPage::General,
        "Power",
        "Oxygen",
        Some("Keeps the computer from sleeping. The display can still sleep."),
        Control::Choice(&["Off", "While working", "Always"]),
        "awake keep caffeine insomnia power idle energy battery",
    ),
    option(
        OptionId::ShowFooter,
        SettingsPage::General,
        "Footer",
        "Show footer",
        Some("Memory, local servers and SSH hosts at the bottom of the sidebar."),
        Control::Switch,
        "status bar",
    ),
    option(
        OptionId::ServersOutside,
        SettingsPage::General,
        "Footer",
        "Show servers started outside Oxide",
        Some("Adds them to the list of local servers."),
        Control::Switch,
        "ports localhost listening other processes",
    ),
    option(
        OptionId::Updates,
        SettingsPage::General,
        "Updates",
        "Oxide version",
        None,
        Control::Block,
        "Updates upgrade release download install restart check for updates new",
    ),
    option(
        OptionId::HoverSidebar,
        SettingsPage::General,
        "Reveal panels on hover",
        "Left sidebar",
        Some("Move the pointer to the left edge to preview Terminals and Files."),
        Control::Switch,
        "preview panels reveal hover focus mode",
    ),
    option(
        OptionId::HoverDock,
        SettingsPage::General,
        "Reveal panels on hover",
        "Right dock",
        Some("Move the pointer to the right edge to preview Issues and Pull requests."),
        Control::Switch,
        "preview panels reveal hover focus mode",
    ),
    option(
        OptionId::Theme,
        SettingsPage::Appearance,
        "Theme",
        "Theme",
        None,
        Control::Choice(&["Oxide Dark", "Oxide Light", "System"]),
        "colour color scheme mode night day appearance",
    ),
    option(
        OptionId::InterfaceFont,
        SettingsPage::Appearance,
        "Text",
        "Interface font",
        Some("Sidebar, tabs, buttons and menus."),
        Control::Font(FontRole::Ui),
        "UI typeface family text size weight bold typography",
    ),
    option(
        OptionId::ReadingFont,
        SettingsPage::Appearance,
        "Text",
        "Issues and pull requests font",
        Some("The text you read in the right dock."),
        Control::Font(FontRole::Surfaces),
        "surfaces typeface family text size weight bold typography reading",
    ),
    option(
        OptionId::OtherFonts,
        SettingsPage::Appearance,
        "Text",
        "Terminal and editor fonts",
        Some("Each is on the page of what it changes."),
        Control::Block,
        "code monospace typeface",
    ),
    option(
        OptionId::TerminalFont,
        SettingsPage::Terminal,
        "Text",
        "Terminal font",
        None,
        Control::Font(FontRole::Terminal),
        "monospace typeface family text size weight bold typography",
    ),
    option(
        OptionId::CursorMovement,
        SettingsPage::Terminal,
        "Cursor",
        "Cursor movement",
        None,
        Control::DescribedChoice {
            labels: &CURSOR_MOVEMENTS,
            explanations: &CURSOR_MOVEMENT_EXPLANATIONS,
        },
        "animation animated smooth slide caret motion",
    ),
    option(
        OptionId::Shell,
        SettingsPage::Terminal,
        "Shell",
        "Shell",
        Some("The program each new Terminal starts."),
        Control::Shell,
        "zsh bash fish powershell pwsh command prompt cmd system default",
    ),
    option(
        OptionId::ShellConfig,
        SettingsPage::Terminal,
        "Shell",
        "Load my shell configuration",
        Some(
            "Runs your profile and rc files, so aliases and PATH work. Turn off to start with a clean shell.",
        ),
        Control::Switch,
        "user zshrc bashrc dotfiles startup",
    ),
    option(
        OptionId::ShowCondaEnv,
        SettingsPage::Terminal,
        "Shell",
        "Show conda environment",
        Some("Displays the active conda environment next to the Git branch indicator."),
        Control::Switch,
        "conda python virtualenv environment badge chip prompt",
    ),
    option(
        OptionId::SshUpload,
        SettingsPage::Terminal,
        "SSH",
        "Largest file to upload over SSH",
        Some("For pasted images and dropped files, from 1 to 512 MiB."),
        Control::Number,
        "maximum upload size limit remote clipboard image megabytes",
    ),
    option(
        OptionId::EditorFont,
        SettingsPage::Code,
        "Text",
        "Editor font",
        None,
        Control::Font(FontRole::Code),
        "code monospace typeface family text size weight bold typography",
    ),
    option(
        OptionId::LineHeight,
        SettingsPage::Code,
        "Text",
        "Line height",
        None,
        Control::Choice(&["Automatic", "1.2×", "1.4×", "1.5×", "1.6×", "1.8×", "2.0×"]),
        "default spacing leading",
    ),
    option(
        OptionId::LineNumbers,
        SettingsPage::Code,
        "Text",
        "Line numbers",
        None,
        Control::Choice(&["On", "Off", "Relative"]),
        "gutter",
    ),
    option(
        OptionId::WordWrap,
        SettingsPage::Code,
        "Text",
        "Wrap long lines",
        None,
        Control::Choice(&[
            "Never",
            "At the edge of the editor",
            "At a fixed column",
            "At whichever comes first",
        ]),
        "word wrap off on at column bounded soft",
    ),
    option(
        OptionId::AutoSave,
        SettingsPage::Code,
        "Saving",
        "Save automatically",
        None,
        Control::Choice(&["Off", "After a pause", "When leaving the file"]),
        "Auto Save autosave after delay on focus change dirty files",
    ),
    option(
        OptionId::AutoSaveDelay,
        SettingsPage::Code,
        "Saving",
        "Pause before saving",
        None,
        Control::Choice(&["Half a second", "1 second", "2 seconds", "5 seconds"]),
        "Auto Save delay autosave milliseconds ms",
    ),
    option(
        OptionId::FormatOnSave,
        SettingsPage::Code,
        "Saving",
        "Format on save",
        None,
        Control::Switch,
        "formatter prettier rustfmt",
    ),
    option(
        OptionId::TrimTrailing,
        SettingsPage::Code,
        "Saving",
        "Remove trailing spaces on save",
        None,
        Control::Switch,
        "trim trailing whitespace strip tabs",
    ),
    option(
        OptionId::FinalNewline,
        SettingsPage::Code,
        "Saving",
        "End files with a new line on save",
        None,
        Control::Switch,
        "insert final newline eof",
    ),
    option(
        OptionId::TabWidth,
        SettingsPage::Code,
        "Indentation",
        "Tab width",
        Some("How many spaces a tab takes."),
        Control::Choice(&["2", "4", "8"]),
        "tab size indent",
    ),
    option(
        OptionId::InsertSpaces,
        SettingsPage::Code,
        "Indentation",
        "Insert spaces when pressing Tab",
        None,
        Control::Switch,
        "instead of tab characters soft tabs indent",
    ),
    option(
        OptionId::DetectIndentation,
        SettingsPage::Code,
        "Indentation",
        "Follow each file's own indentation",
        Some("Uses the tabs or spaces a file already has when you open it."),
        Control::Switch,
        "detect indentation infer guess",
    ),
    option(
        OptionId::AutoIndent,
        SettingsPage::Code,
        "Typing",
        "Indent new lines",
        None,
        Control::Choice(&[
            "Never",
            "Same as the line above",
            "After an open bracket",
            "By language",
            "By language, and fix as I type",
        ]),
        "Auto-indent autoindent none keep brackets advanced full",
    ),
    option(
        OptionId::CloseBrackets,
        SettingsPage::Code,
        "Typing",
        "Close brackets",
        Some("Adds the closing bracket when you type the opening one."),
        Control::Switch,
        "Auto-closing brackets autoclose parentheses braces",
    ),
    option(
        OptionId::CloseQuotes,
        SettingsPage::Code,
        "Typing",
        "Close quotes",
        None,
        Control::Switch,
        "Auto-closing quotes autoclose strings",
    ),
    option(
        OptionId::FormatOnPaste,
        SettingsPage::Code,
        "Typing",
        "Format on paste",
        None,
        Control::Switch,
        "formatter clipboard",
    ),
    option(
        OptionId::GitMargin,
        SettingsPage::Code,
        "Hints and marks",
        "Git changes in the margin",
        Some("Marks the lines you added, changed or deleted."),
        Control::Switch,
        "Git gutter diff modified markers",
    ),
    option(
        OptionId::InlayHints,
        SettingsPage::Code,
        "Hints and marks",
        "Type and parameter hints",
        Some("Shown inside the code by the language server."),
        Control::Switch,
        "Inlay hints inline",
    ),
    option(
        OptionId::IndentGuides,
        SettingsPage::Code,
        "Hints and marks",
        "Indentation guides",
        Some("Thin vertical lines that show how deep the code is."),
        Control::Switch,
        "Indent guides",
    ),
    option(
        OptionId::BracketColors,
        SettingsPage::Code,
        "Hints and marks",
        "Colored bracket pairs",
        None,
        Control::Switch,
        "Bracket pair colorization coloured rainbow",
    ),
    option(
        OptionId::Whitespace,
        SettingsPage::Code,
        "Hints and marks",
        "Show spaces and tabs",
        None,
        Control::Choice(&[
            "Never",
            "Except single spaces",
            "In the selection",
            "At the end of lines",
            "Always",
        ]),
        "Render whitespace none boundary selection trailing all invisibles",
    ),
    option(
        OptionId::ScrollBeyond,
        SettingsPage::Code,
        "Scrolling",
        "Scroll past the last line",
        None,
        Control::Switch,
        "Scroll beyond last line overscroll",
    ),
    option(
        OptionId::CursorLines,
        SettingsPage::Code,
        "Scrolling",
        "Lines kept visible around the cursor",
        None,
        Control::Choice(&["None", "1 line", "3 lines", "5 lines", "10 lines"]),
        "Cursor surrounding lines scrolloff margin caret",
    ),
    option(
        OptionId::MarkdownTables,
        SettingsPage::Code,
        "Markdown",
        "Wide tables in Markdown preview",
        None,
        Control::Choice(&["Scroll sideways", "Wrap text"]),
        "Markdown tables md",
    ),
    option(
        OptionId::LanguageServers,
        SettingsPage::Languages,
        "Language servers",
        "Language servers",
        None,
        Control::Block,
        "LSP add override custom server command path completions rust typescript python go",
    ),
    option(
        OptionId::ScanFolders,
        SettingsPage::Projects,
        "Folders",
        "Folders to scan",
        None,
        Control::Block,
        "Discovery folders repositories rescan scan roots add directory",
    ),
    option(
        OptionId::GithubAccount,
        SettingsPage::Github,
        "Account",
        "GitHub account",
        None,
        Control::Block,
        "sign in login gh auth recheck",
    ),
    option(
        OptionId::AutoOpenPullRequests,
        SettingsPage::Github,
        "Pull requests",
        "Open my new pull requests automatically",
        Some("A pull request of yours that a Terminal shows opens in that Terminal's right dock."),
        Control::Switch,
        "PR new",
    ),
    option(
        OptionId::MergedLinger,
        SettingsPage::Github,
        "Pull requests",
        "Keep merged pull requests in the list for",
        None,
        Control::Choice(&[
            "No time",
            "3 seconds",
            "5 seconds",
            "10 seconds",
            "15 seconds",
            "30 seconds",
        ]),
        "PR linger immediately disappear",
    ),
    option(
        OptionId::CommandLineTools,
        SettingsPage::Github,
        "Command line tools",
        "Git and GitHub CLI",
        None,
        Control::Block,
        "CLI tools gh install guide",
    ),
];

impl OptionId {
    pub fn spec(self) -> &'static OptionSpec {
        // Every id has one entry; the first one stands in for an id a test would report missing.
        OPTIONS
            .iter()
            .find(|option| option.id == self)
            .unwrap_or(&OPTIONS[0])
    }
}

impl OptionSpec {
    /// The fixed choices, empty for the other controls.
    pub fn choices(&self) -> &'static [&'static str] {
        match self.control {
            Control::Choice(labels) | Control::DescribedChoice { labels, .. } => labels,
            _ => &[],
        }
    }

    /// What each choice does, for the options that say it.
    pub fn explanations(&self) -> &'static [&'static str] {
        match self.control {
            Control::DescribedChoice { explanations, .. } => explanations,
            _ => &[],
        }
    }
}

/// The words of a search, lower-cased. A text matches when each word starts one of its words.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Query {
    words: Vec<Vec<char>>,
}

impl Query {
    pub fn new(text: &str) -> Self {
        Self {
            words: words(text).into_iter().map(|(_, word)| word).collect(),
        }
    }

    /// Whether there is nothing to search for.
    pub fn is_empty(&self) -> bool {
        self.words.is_empty()
    }

    /// Whether every word of the query starts a word of one of `texts`.
    pub fn matches<'a>(&self, texts: impl IntoIterator<Item = &'a str>) -> bool {
        if self.is_empty() {
            return false;
        }
        let hay: Vec<Vec<char>> = texts
            .into_iter()
            .flat_map(words)
            .map(|(_, word)| word)
            .collect();
        self.words
            .iter()
            .all(|word| hay.iter().any(|candidate| candidate.starts_with(word)))
    }

    /// The byte ranges of `text` the query matches, in order and without overlaps.
    pub fn highlights(&self, text: &str) -> Vec<Range<usize>> {
        let mut ranges = Vec::new();
        for (start, word) in words(text) {
            let longest = self
                .words
                .iter()
                .filter(|query| word.starts_with(query))
                .map(Vec::len)
                .max();
            if let Some(len) = longest {
                let end = text[start..]
                    .char_indices()
                    .nth(len)
                    .map_or(text.len(), |(offset, _)| start + offset);
                ranges.push(start..end);
            }
        }
        ranges
    }
}

/// Key symbols count as letters, so a search for "⇧⌘P" is about those keys and not about "p".
const KEY_SYMBOLS: [char; 4] = ['⌘', '⇧', '⌃', '⌥'];

/// The words of `text` with the byte each starts at: runs of letters and digits, lower-cased one
/// character for one character so positions stay those of `text`.
fn words(text: &str) -> Vec<(usize, Vec<char>)> {
    let mut found: Vec<(usize, Vec<char>)> = Vec::new();
    let mut inside = false;
    for (index, character) in text.char_indices() {
        if character.is_alphanumeric() || KEY_SYMBOLS.contains(&character) {
            if !inside {
                found.push((index, Vec::new()));
            }
            let lower = character.to_lowercase().next().unwrap_or(character);
            if let Some((_, word)) = found.last_mut() {
                word.push(lower);
            }
            inside = true;
        } else {
            inside = false;
        }
    }
    found
}

/// The options `query` finds, in page order.
pub fn search(query: &Query) -> Vec<&'static OptionSpec> {
    OPTIONS
        .iter()
        .filter(|option| {
            let shown = [option.label, option.group, option.page.label()];
            query.matches(
                shown
                    .into_iter()
                    .chain(option.note)
                    .chain(option.choices().iter().copied())
                    .chain(option.explanations().iter().copied())
                    .chain([option.keywords]),
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use gpui_kit::AssetSource as _;
    use oxide_ui::preferences::{
        AUTO_SAVE_DELAY_OPTIONS, CURSOR_SURROUNDING_LINES_OPTIONS, LINE_HEIGHT_OPTIONS,
        MERGED_PR_LINGER_OPTIONS, TAB_SIZE_OPTIONS,
    };

    use super::*;

    fn found(text: &str) -> Vec<OptionId> {
        search(&Query::new(text))
            .into_iter()
            .map(|option| option.id)
            .collect()
    }

    #[test]
    fn pages_follow_the_navigation_order_and_groups() {
        let pages: Vec<_> = SettingsPage::ALL
            .into_iter()
            .map(|page| (page.section(), page.label()))
            .collect();
        assert_eq!(
            pages,
            [
                (None, "General"),
                (None, "Appearance"),
                (None, "Shortcuts"),
                (Some("Work"), "Terminal"),
                (Some("Work"), "Code"),
                (Some("Work"), "Languages"),
                (Some("Sources"), "Projects"),
                (Some("Sources"), "GitHub"),
            ]
        );
        assert_eq!(
            SettingsPage::General.groups(),
            [
                "Startup",
                "Power",
                "Footer",
                "Updates",
                "Reveal panels on hover"
            ]
        );
        assert_eq!(
            SettingsPage::Code.groups(),
            [
                "Text",
                "Saving",
                "Indentation",
                "Typing",
                "Hints and marks",
                "Scrolling",
                "Markdown"
            ]
        );
    }

    #[test]
    fn no_two_options_share_a_label_or_an_id() {
        let labels: HashSet<_> = OPTIONS.iter().map(|option| option.label).collect();
        let ids: HashSet<_> = OPTIONS.iter().map(|option| option.id).collect();
        assert_eq!(labels.len(), OPTIONS.len());
        assert_eq!(ids.len(), OPTIONS.len());
        // With none twice, as many entries as ids means that every id has one.
        assert_eq!(OPTIONS.len(), OptionId::CommandLineTools as usize + 1);
    }

    #[test]
    fn everyday_and_technical_words_find_the_right_option() {
        for (text, option) in [
            ("font", OptionId::InterfaceFont),
            ("font", OptionId::ReadingFont),
            ("font", OptionId::TerminalFont),
            ("font", OptionId::EditorFont),
            ("sleep", OptionId::Oxygen),
            ("awake", OptionId::Oxygen),
            ("dark", OptionId::Theme),
            ("session", OptionId::RestoreSession),
            ("word wrap", OptionId::WordWrap),
            ("whitespace", OptionId::Whitespace),
            ("auto save", OptionId::AutoSave),
            ("zsh", OptionId::Shell),
            ("ports", OptionId::ServersOutside),
            ("cursor", OptionId::CursorMovement),
            ("animation", OptionId::CursorMovement),
            ("smooth", OptionId::CursorMovement),
        ] {
            assert!(found(text).contains(&option), "{text} finds {option:?}");
        }
        assert_eq!(found("sleep"), [OptionId::Oxygen]);
        assert_eq!(found("ports"), [OptionId::ServersOutside]);
    }

    #[test]
    fn names_used_before_the_redesign_still_find_their_option() {
        for (text, option) in [
            (
                "Restore Terminals and files at launch",
                OptionId::RestoreSession,
            ),
            ("Load user configuration", OptionId::ShellConfig),
            ("Maximum SSH upload size", OptionId::SshUpload),
            ("Tab size", OptionId::TabWidth),
            ("Insert spaces", OptionId::InsertSpaces),
            ("Detect indentation", OptionId::DetectIndentation),
            ("Word wrap", OptionId::WordWrap),
            ("Bounded", OptionId::WordWrap),
            ("Render whitespace", OptionId::Whitespace),
            ("Boundary", OptionId::Whitespace),
            ("Bracket pair colorization", OptionId::BracketColors),
            ("Indent guides", OptionId::IndentGuides),
            ("Git gutter", OptionId::GitMargin),
            ("Inlay hints", OptionId::InlayHints),
            ("Cursor surrounding lines", OptionId::CursorLines),
            ("Markdown tables", OptionId::MarkdownTables),
            ("Auto-indent", OptionId::AutoIndent),
            ("Auto-closing brackets", OptionId::CloseBrackets),
            ("Auto-closing quotes", OptionId::CloseQuotes),
            ("Auto Save", OptionId::AutoSave),
            ("After delay", OptionId::AutoSave),
            ("On focus change", OptionId::AutoSave),
            ("Auto Save delay", OptionId::AutoSaveDelay),
            ("Trim trailing whitespace on save", OptionId::TrimTrailing),
            ("Insert final newline on save", OptionId::FinalNewline),
            ("Scroll beyond last line", OptionId::ScrollBeyond),
            ("Keep merged PR in list", OptionId::MergedLinger),
            (
                "Open new pull requests automatically",
                OptionId::AutoOpenPullRequests,
            ),
            ("Discovery folders", OptionId::ScanFolders),
            ("Language servers (LSP)", OptionId::LanguageServers),
            ("CLI tools", OptionId::CommandLineTools),
            ("Updates", OptionId::Updates),
        ] {
            assert!(found(text).contains(&option), "{text} finds {option:?}");
        }
    }

    #[test]
    fn search_reads_explanations_choices_pages_and_groups() {
        assert!(found("aliases").contains(&OptionId::ShellConfig));
        assert!(found("stretches").contains(&OptionId::CursorMovement));
        assert!(found("relative").contains(&OptionId::LineNumbers));
        assert!(found("hints and marks").contains(&OptionId::GitMargin));
        assert!(found("GENERAL").contains(&OptionId::ShowFooter));
        assert!(found("no such thing").is_empty());
        assert!(found("  ").is_empty());
    }

    #[test]
    fn highlights_cover_the_start_of_each_matching_word() {
        let query = Query::new("ti lin");
        assert_eq!(
            query.highlights("Lines kept, line times"),
            [0..3, 12..15, 17..19]
        );
        assert_eq!(Query::new("è").highlights("È vero, è"), [0..2, 9..11]);
        assert!(Query::new("").highlights("Lines").is_empty());
    }

    #[test]
    fn choices_cover_every_stored_value_they_stand_for() {
        for (option, values) in [
            (OptionId::TabWidth, TAB_SIZE_OPTIONS.len()),
            (OptionId::LineHeight, LINE_HEIGHT_OPTIONS.len()),
            (OptionId::AutoSaveDelay, AUTO_SAVE_DELAY_OPTIONS.len()),
            (
                OptionId::CursorLines,
                CURSOR_SURROUNDING_LINES_OPTIONS.len(),
            ),
            (OptionId::MergedLinger, MERGED_PR_LINGER_OPTIONS.len()),
            (OptionId::CursorMovement, CursorMovement::ALL.len()),
        ] {
            assert_eq!(option.spec().choices().len(), values, "{option:?}");
        }
    }

    #[test]
    fn every_page_has_an_icon_that_loads() {
        for page in SettingsPage::ALL {
            let path = page.icon().path();
            assert!(
                oxide_ui::assets::OxideAssets
                    .load(&path)
                    .is_ok_and(|icon| icon.is_some()),
                "{path} loads"
            );
        }
    }
}
