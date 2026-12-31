//! The keyboard shortcuts as Settings list them: rows by category, the two rows that stand for nine
//! numbered shortcuts each, search by name or by keys, and what a recorded key press means.
//! Pure: every function takes the platform, so all three behave the same in tests on any host.

use gpui_kit::Keystroke;
use oxide_ui::shortcuts::{
    ParsedShortcut, SHORTCUT_SPECS, ShortcutActionId, ShortcutCategory, ShortcutSpec,
    ShortcutsGlobal, format_shortcut, format_shortcut_parts,
};

use crate::catalogue::Query;

/// The name of a category in the filter and above its rows.
pub fn category_name(category: ShortcutCategory) -> &'static str {
    match category {
        ShortcutCategory::Navigation => "Navigation",
        ShortcutCategory::ProjectsAndTerminals => "Terminals",
        ShortcutCategory::SurfacesAndPanels => "Panels",
        ShortcutCategory::Code => "Code",
        ShortcutCategory::Formatting => "Formatting",
    }
}

/// One shortcut that can be changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShortcutRow {
    pub id: ShortcutActionId,
    pub label: &'static str,
    /// The visible keys, one entry per key cap; empty when the action has no shortcut.
    pub keys: Vec<String>,
    /// Whether the shortcut is not the default one.
    pub changed: bool,
    pub default_keys: String,
    /// The other actions with the same keys.
    pub shared_with: Vec<&'static str>,
    /// Whether the shared keys are the defaults of all of them, which act in different places.
    pub shared_by_default: bool,
    /// Whether the keys are ones Programs in a Terminal expect to receive.
    pub terminal_conflict: bool,
}

/// Nine numbered shortcuts shown as one row.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ShortcutRange {
    Terminals,
    FileTabs,
}

impl ShortcutRange {
    pub const ALL: [Self; 2] = [Self::Terminals, Self::FileTabs];

    pub fn label(self) -> &'static str {
        match self {
            Self::Terminals => "Select terminal 1 to 9",
            Self::FileTabs => "Switch to file tab 1 to 9",
        }
    }

    fn actions(self) -> [ShortcutActionId; 9] {
        match self {
            Self::Terminals => [
                ShortcutActionId::SelectTerminal1,
                ShortcutActionId::SelectTerminal2,
                ShortcutActionId::SelectTerminal3,
                ShortcutActionId::SelectTerminal4,
                ShortcutActionId::SelectTerminal5,
                ShortcutActionId::SelectTerminal6,
                ShortcutActionId::SelectTerminal7,
                ShortcutActionId::SelectTerminal8,
                ShortcutActionId::SelectTerminal9,
            ],
            Self::FileTabs => [
                ShortcutActionId::SelectFileTab1,
                ShortcutActionId::SelectFileTab2,
                ShortcutActionId::SelectFileTab3,
                ShortcutActionId::SelectFileTab4,
                ShortcutActionId::SelectFileTab5,
                ShortcutActionId::SelectFileTab6,
                ShortcutActionId::SelectFileTab7,
                ShortcutActionId::SelectFileTab8,
                ShortcutActionId::SelectFileTab9,
            ],
        }
    }

    fn of(id: ShortcutActionId) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|range| range.actions().contains(&id))
    }
}

/// A line of the shortcut list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShortcutItem {
    Single(ShortcutRow),
    Range {
        range: ShortcutRange,
        /// Whether at least one of the nine is not at its default.
        changed: bool,
        /// The nine shortcuts, or only those a search found by their own name or keys.
        rows: Vec<ShortcutRow>,
        /// Whether the search found single shortcuts of the row, so it is drawn open.
        found_inside: bool,
    },
}

/// The shortcuts of `filter` that `query` finds, by category. No filter means every category and
/// an empty query every shortcut.
pub fn shortcut_groups(
    shortcuts: &ShortcutsGlobal,
    filter: Option<ShortcutCategory>,
    query: &str,
    is_mac: bool,
) -> Vec<(ShortcutCategory, Vec<ShortcutItem>)> {
    let words = Query::new(query);
    let everything = query.trim().is_empty();
    let mut groups = Vec::new();
    for category in ShortcutCategory::ALL {
        if filter.is_some_and(|only| only != category) {
            continue;
        }
        let group = category_name(category);
        let finds = |label: &str, binding: &str| {
            everything || words.matches([label, group]) || keys_match(query, binding, is_mac)
        };
        let mut items = Vec::new();
        for spec in SHORTCUT_SPECS.iter().filter(|s| s.category == category) {
            let Some(range) = ShortcutRange::of(spec.id) else {
                if finds(spec.label, shortcuts.binding(spec.id)) {
                    items.push(ShortcutItem::Single(row(shortcuts, spec, is_mac)));
                }
                continue;
            };
            if range.actions()[0] != spec.id {
                continue;
            }
            let whole = everything || words.matches([range.label(), group]);
            let rows: Vec<ShortcutRow> = SHORTCUT_SPECS
                .iter()
                .filter(|s| ShortcutRange::of(s.id) == Some(range))
                .filter(|s| whole || finds(s.label, shortcuts.binding(s.id)))
                .map(|s| row(shortcuts, s, is_mac))
                .collect();
            if rows.is_empty() {
                continue;
            }
            items.push(ShortcutItem::Range {
                range,
                changed: SHORTCUT_SPECS
                    .iter()
                    .filter(|s| ShortcutRange::of(s.id) == Some(range))
                    .any(|s| is_changed(shortcuts, s, is_mac)),
                rows,
                found_inside: !whole,
            });
        }
        if !items.is_empty() {
            groups.push((category, items));
        }
    }
    groups
}

/// Whether any shortcut is not the default one.
pub fn has_changes(shortcuts: &ShortcutsGlobal, is_mac: bool) -> bool {
    SHORTCUT_SPECS
        .iter()
        .any(|spec| is_changed(shortcuts, spec, is_mac))
}

fn is_changed(shortcuts: &ShortcutsGlobal, spec: &ShortcutSpec, is_mac: bool) -> bool {
    let binding = shortcuts.binding(spec.id);
    match (
        ParsedShortcut::parse(binding),
        ParsedShortcut::parse(spec.default_binding),
    ) {
        (Some(current), Some(default)) => !current.same_on_os(&default, is_mac),
        _ => binding != spec.default_binding,
    }
}

fn row(shortcuts: &ShortcutsGlobal, spec: &ShortcutSpec, is_mac: bool) -> ShortcutRow {
    let binding = shortcuts.binding(spec.id);
    let changed = is_changed(shortcuts, spec, is_mac);
    let sharing: Vec<&ShortcutSpec> = SHORTCUT_SPECS
        .iter()
        .filter(|other| {
            other.id != spec.id && same_keys(shortcuts.binding(other.id), binding, is_mac)
        })
        .collect();
    ShortcutRow {
        id: spec.id,
        label: spec.label,
        keys: format_shortcut_parts(binding, is_mac),
        changed,
        default_keys: format_shortcut(spec.default_binding, is_mac),
        shared_by_default: !changed
            && sharing
                .iter()
                .all(|other| !is_changed(shortcuts, other, is_mac)),
        shared_with: sharing.into_iter().map(|other| other.label).collect(),
        terminal_conflict: ParsedShortcut::parse(binding)
            .is_some_and(|parsed| parsed.is_terminal_conflict(is_mac))
            && spec.scope.reaches_terminal()
            && (changed || spec.id != ShortcutActionId::NewTerminalPicker),
    }
}

fn same_keys(a: &str, b: &str, is_mac: bool) -> bool {
    if a.is_empty() || b.is_empty() {
        return false;
    }
    match (ParsedShortcut::parse(a), ParsedShortcut::parse(b)) {
        (Some(a), Some(b)) => a.same_on_os(&b, is_mac),
        _ => a.eq_ignore_ascii_case(b),
    }
}

/// Whether `query` names the keys of `binding`: as Oxide writes them ("⇧⌘P", "Ctrl+Shift+P") or
/// in words ("cmd shift p"). Each key named must be part of the shortcut.
fn keys_match(query: &str, binding: &str, is_mac: bool) -> bool {
    let Some(parsed) = ParsedShortcut::parse(binding) else {
        return false;
    };
    let mut names: Vec<String> = format_shortcut_parts(binding, is_mac)
        .into_iter()
        .map(|part| part.to_lowercase())
        .collect();
    let mut add = |held: bool, words: &[&str]| {
        if held {
            names.extend(words.iter().map(|word| (*word).to_string()));
        }
    };
    add(
        parsed.meta || (is_mac && parsed.mod_key),
        if is_mac {
            &["cmd", "command", "⌘"]
        } else {
            &["super", "win", "windows", "meta"]
        },
    );
    add(
        parsed.ctrl || (!is_mac && parsed.mod_key),
        &["ctrl", "control", "⌃"],
    );
    add(parsed.alt, &["alt", "option", "opt", "⌥"]);
    add(parsed.shift, &["shift", "⇧"]);
    names.push(parsed.key.to_lowercase());

    let query = query.trim().to_lowercase();
    let compact: String = query.chars().filter(|c| !c.is_whitespace()).collect();
    if is_mac && compact == format_shortcut(binding, is_mac).to_lowercase() {
        return true;
    }
    let mut named = query
        .split(|c: char| c.is_whitespace() || c == '+')
        .filter(|word| !word.is_empty())
        .peekable();
    named.peek().is_some() && named.all(|word| names.iter().any(|name| name == word))
}

/// What a key press means while a shortcut is being recorded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Recorded {
    /// Esc: leave the shortcut as it was.
    Cancel,
    /// Backspace or Delete: leave the action without a shortcut.
    Remove,
    /// Only a modifier so far: keep waiting.
    Waiting,
    /// The new shortcut, in the form preferences store.
    Keys(String),
}

pub fn recorded(keystroke: &Keystroke, is_mac: bool) -> Recorded {
    let held = &keystroke.modifiers;
    let key = keystroke.key.as_str();
    if !held.control && !held.platform && !held.alt && !held.shift {
        match key {
            "escape" => return Recorded::Cancel,
            "backspace" | "delete" => return Recorded::Remove,
            _ => {}
        }
    }
    if matches!(
        key,
        "control" | "shift" | "alt" | "platform" | "super" | "meta"
    ) {
        return Recorded::Waiting;
    }
    let (primary, secondary, secondary_name) = if is_mac {
        (held.platform, held.control, "Ctrl")
    } else {
        (held.control, held.platform, "Meta")
    };
    let mut parts = Vec::new();
    for (pressed, name) in [
        (primary, "Mod"),
        (secondary, secondary_name),
        (held.alt, "Alt"),
        (held.shift, "Shift"),
    ] {
        if pressed {
            parts.push(name.to_string());
        }
    }
    parts.push(if key.len() == 1 {
        key.to_ascii_uppercase()
    } else {
        key.to_string()
    });
    Recorded::Keys(parts.join("+"))
}

/// The action other than `id` that already uses `binding`.
pub fn action_using(
    shortcuts: &ShortcutsGlobal,
    id: ShortcutActionId,
    binding: &str,
    is_mac: bool,
) -> Option<&'static str> {
    SHORTCUT_SPECS
        .iter()
        .find(|spec| spec.id != id && same_keys(shortcuts.binding(spec.id), binding, is_mac))
        .map(|spec| spec.label)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;

    fn shortcuts(overrides: &[(ShortcutActionId, &str)]) -> ShortcutsGlobal {
        ShortcutsGlobal::from_overrides(
            overrides
                .iter()
                .map(|(id, keys)| (*id, (*keys).to_string()))
                .collect::<BTreeMap<_, _>>(),
        )
    }

    fn labels(shortcuts: &ShortcutsGlobal, query: &str, is_mac: bool) -> Vec<&'static str> {
        shortcut_groups(shortcuts, None, query, is_mac)
            .into_iter()
            .flat_map(|(_, items)| items)
            .flat_map(|item| match item {
                ShortcutItem::Single(row) => vec![row.label],
                ShortcutItem::Range {
                    range,
                    rows,
                    found_inside,
                    ..
                } => {
                    if found_inside {
                        rows.into_iter().map(|row| row.label).collect()
                    } else {
                        vec![range.label()]
                    }
                }
            })
            .collect()
    }

    fn find_row(shortcuts: &ShortcutsGlobal, id: ShortcutActionId, is_mac: bool) -> ShortcutRow {
        let spec = SHORTCUT_SPECS.iter().find(|spec| spec.id == id).unwrap();
        row(shortcuts, spec, is_mac)
    }

    #[test]
    fn eighteen_numbered_shortcuts_take_two_rows() {
        let all = labels(&shortcuts(&[]), "", true);
        assert_eq!(all.len(), SHORTCUT_SPECS.len() - 16);
        assert!(all.contains(&"Select terminal 1 to 9"));
        assert!(all.contains(&"Switch to file tab 1 to 9"));
        assert!(!all.contains(&"Select terminal 4"));
    }

    #[test]
    fn a_numbered_row_holds_its_nine_shortcuts_and_says_when_one_changed() {
        for (overrides, expected) in [
            (vec![], false),
            (vec![(ShortcutActionId::SelectTerminal4, "Mod+Alt+4")], true),
        ] {
            let groups = shortcut_groups(
                &shortcuts(&overrides),
                Some(ShortcutCategory::ProjectsAndTerminals),
                "",
                false,
            );
            assert_eq!(groups.len(), 1);
            let (rows, changed) = groups[0]
                .1
                .iter()
                .find_map(|item| match item {
                    ShortcutItem::Range { rows, changed, .. } => Some((rows, *changed)),
                    ShortcutItem::Single(_) => None,
                })
                .unwrap();
            assert_eq!(rows.len(), 9);
            assert_eq!(changed, expected);
            assert_eq!(rows[3].changed, expected);
            assert!(!rows[4].changed);
        }
    }

    #[test]
    fn shortcuts_are_found_by_name_or_by_keys_on_every_platform() {
        let defaults = shortcuts(&[]);
        assert_eq!(
            labels(&defaults, "command pal", true),
            ["Open Command Palette"]
        );
        assert_eq!(
            labels(&defaults, "cmd shift p", true),
            ["Open Command Palette"]
        );
        assert_eq!(
            labels(&defaults, "Ctrl+Shift+P", false),
            ["Open Command Palette"]
        );
        assert!(labels(&defaults, "cmd shift p", false).is_empty());
        assert_eq!(
            labels(&defaults, "select terminal 3", true),
            ["Select terminal 3"]
        );
        assert_eq!(
            labels(&defaults, "ctrl 3", false),
            if cfg!(target_os = "macos") {
                vec!["Select terminal 3", "Switch to file tab 3", "Heading"]
            } else {
                vec!["Select terminal 3", "Switch to file tab 3"]
            }
        );
        for (category, name) in [
            (ShortcutCategory::Navigation, "navigation"),
            (ShortcutCategory::SurfacesAndPanels, "panels"),
        ] {
            let all = SHORTCUT_SPECS.iter().filter(|s| s.category == category);
            let found = shortcut_groups(&defaults, None, name, true);
            let (_, items) = found.iter().find(|(group, _)| *group == category).unwrap();
            assert_eq!(items.len(), all.count(), "{name}");
        }
        let keys = format_shortcut("Mod+Shift+P", true);
        assert_eq!(labels(&defaults, &keys, true), ["Open Command Palette"]);
    }

    #[test]
    fn a_category_filter_leaves_only_its_shortcuts() {
        let groups = shortcut_groups(
            &shortcuts(&[]),
            Some(ShortcutCategory::Navigation),
            "",
            true,
        );
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].0, ShortcutCategory::Navigation);
    }

    #[test]
    fn a_changed_shortcut_names_its_default() {
        let row = find_row(
            &shortcuts(&[(ShortcutActionId::ToggleSidebar, "Mod+Alt+S")]),
            ShortcutActionId::ToggleSidebar,
            false,
        );
        assert!(row.changed);
        assert_eq!(row.keys, ["Ctrl", "Alt", "S"]);
        assert_eq!(row.default_keys, "Ctrl+Shift+B");

        let same = shortcuts(&[(ShortcutActionId::NewTerminalPicker, "Ctrl+N")]);
        assert!(!find_row(&same, ShortcutActionId::NewTerminalPicker, false).changed);
        assert!(find_row(&same, ShortcutActionId::NewTerminalPicker, true).changed);
    }

    #[test]
    fn keys_shared_on_one_platform_only_are_reported_there() {
        let shared = shortcuts(&[
            (ShortcutActionId::NewTerminalPicker, "Ctrl+K"),
            (ShortcutActionId::CommandPalette, "Mod+K"),
        ]);
        let linux = find_row(&shared, ShortcutActionId::NewTerminalPicker, false);
        assert!(linux.shared_with.contains(&"Open Command Palette"));
        assert!(!linux.shared_by_default);
        let mac = find_row(&shared, ShortcutActionId::NewTerminalPicker, true);
        assert!(!mac.shared_with.contains(&"Open Command Palette"));

        let tab = find_row(&shared, ShortcutActionId::SelectFileTab1, true);
        assert_eq!(tab.shared_with, ["Select terminal 1"]);
        assert!(tab.shared_by_default);
    }

    #[test]
    fn terminal_control_keys_are_pointed_out() {
        let taken = shortcuts(&[(ShortcutActionId::ToggleSidebar, "Ctrl+B")]);
        for is_mac in [true, false] {
            assert!(find_row(&taken, ShortcutActionId::ToggleSidebar, is_mac).terminal_conflict);
        }
        let defaults = shortcuts(&[]);
        assert!(!find_row(&defaults, ShortcutActionId::NewTerminalPicker, false).terminal_conflict);
        assert!(!find_row(&defaults, ShortcutActionId::ToggleSidebar, true).terminal_conflict);
    }

    #[test]
    fn recorded_keys_use_the_platform_modifier() {
        let press = |text: &'static str| Keystroke::parse(text).unwrap();
        assert_eq!(recorded(&press("escape"), true), Recorded::Cancel);
        assert_eq!(recorded(&press("backspace"), false), Recorded::Remove);
        assert_eq!(recorded(&press("delete"), false), Recorded::Remove);
        assert_eq!(
            recorded(&press("cmd-shift-k"), true),
            Recorded::Keys("Mod+Shift+K".into())
        );
        assert_eq!(
            recorded(&press("ctrl-k"), true),
            Recorded::Keys("Ctrl+K".into())
        );
        assert_eq!(
            recorded(&press("ctrl-alt-k"), false),
            Recorded::Keys("Mod+Alt+K".into())
        );
        assert_eq!(
            recorded(&press("shift-escape"), true),
            Recorded::Keys("Shift+escape".into())
        );
    }

    #[test]
    fn keys_in_use_name_the_action_that_uses_them() {
        let defaults = shortcuts(&[]);
        for is_mac in [true, false] {
            assert_eq!(
                action_using(
                    &defaults,
                    ShortcutActionId::ToggleSidebar,
                    "Mod+Shift+P",
                    is_mac
                ),
                Some("Open Command Palette")
            );
            assert_eq!(
                action_using(
                    &defaults,
                    ShortcutActionId::CommandPalette,
                    "Mod+Shift+P",
                    is_mac
                ),
                None
            );
        }
    }
}
