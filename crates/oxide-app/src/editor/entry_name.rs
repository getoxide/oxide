//! Checks a name typed in the Files view before Core creates or renames anything, so the user
//! reads one sentence under the field instead of a raw OS error.

use oxide_core::FileEntry;

/// Why `name` cannot become an entry among `siblings`, in one sentence, or `None` when it can.
/// An empty name has no problem to report: Enter on it does nothing. `renaming` is the name of
/// the entry being renamed, which may keep its own name.
pub fn entry_name_problem(
    name: &str,
    siblings: &[FileEntry],
    renaming: Option<&str>,
) -> Option<String> {
    if name.is_empty() {
        return None;
    }
    if name == "." || name == ".." {
        return Some(
            "\u{201c}.\u{201d} and \u{201c}..\u{201d} can\u{2019}t be used as names.".into(),
        );
    }
    if let Some(separator) = name.chars().find(|c| matches!(c, '/' | '\\')) {
        return Some(cannot_contain(separator));
    }
    if name.chars().any(char::is_control) {
        return Some("A name can\u{2019}t contain control characters.".into());
    }
    if name.chars().count() > MAX_NAME_CHARS {
        return Some(format!(
            "This name is longer than {MAX_NAME_CHARS} characters."
        ));
    }
    if cfg!(windows) {
        if let Some(reserved) = name.chars().find(|c| WINDOWS_RESERVED_CHARS.contains(*c)) {
            return Some(cannot_contain(reserved));
        }
        if name.ends_with(['.', ' ']) {
            return Some("A name can\u{2019}t end with a period or a space.".into());
        }
        let stem = name.split('.').next().unwrap_or(name);
        if is_windows_device_name(stem) {
            return Some(format!(
                "\u{201c}{stem}\u{201d} is a name Windows reserves."
            ));
        }
    }
    let taken = siblings.iter().any(|sibling| {
        !renaming.is_some_and(|own| same_name(&sibling.name, own)) && same_name(&sibling.name, name)
    });
    taken.then(|| format!("\u{201c}{name}\u{201d} already exists in this folder."))
}

/// The longest name the common file systems accept.
const MAX_NAME_CHARS: usize = 255;

/// Characters Windows refuses in a file name, besides the path separators.
const WINDOWS_RESERVED_CHARS: &str = "<>:\"|?*";

fn cannot_contain(character: char) -> String {
    format!("A name can\u{2019}t contain \u{201c}{character}\u{201d}.")
}

/// Whether two names point at the same entry: the default disks of macOS and Windows ignore case.
fn same_name(a: &str, b: &str) -> bool {
    if cfg!(target_os = "linux") {
        a == b
    } else {
        a.to_lowercase() == b.to_lowercase()
    }
}

/// CON, PRN, AUX, NUL, COM1–COM9 and LPT1–LPT9, which Windows keeps for devices.
fn is_windows_device_name(stem: &str) -> bool {
    let upper = stem.to_ascii_uppercase();
    matches!(upper.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || ((upper.starts_with("COM") || upper.starts_with("LPT"))
            && upper.len() == 4
            && upper.as_bytes()[3].is_ascii_digit()
            && upper.as_bytes()[3] != b'0')
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn entries(names: &[&str]) -> Vec<FileEntry> {
        names
            .iter()
            .map(|name| FileEntry {
                name: (*name).to_string(),
                path: (*name).to_string(),
                is_dir: false,
            })
            .collect()
    }

    #[test]
    fn a_new_name_in_the_folder_is_fine() {
        assert_eq!(
            entry_name_problem("notes.md", &entries(&["todo.md"]), None),
            None
        );
        assert_eq!(entry_name_problem("", &entries(&["todo.md"]), None), None);
    }

    #[test]
    fn a_name_already_in_the_folder_says_so() {
        assert_eq!(
            entry_name_problem("todo.md", &entries(&["todo.md"]), None).as_deref(),
            Some("\u{201c}todo.md\u{201d} already exists in this folder.")
        );
    }

    #[test]
    fn a_name_differing_only_in_case_exists_where_the_disk_ignores_case() {
        let problem = entry_name_problem("TODO.md", &entries(&["todo.md"]), None);
        assert_eq!(problem.is_some(), !cfg!(target_os = "linux"));
    }

    #[test]
    fn a_rename_may_keep_its_own_name_or_change_its_case() {
        let siblings = entries(&["todo.md", "done.md"]);
        assert_eq!(
            entry_name_problem("todo.md", &siblings, Some("todo.md")),
            None
        );
        assert_eq!(
            entry_name_problem("Todo.md", &siblings, Some("todo.md")),
            None
        );
        assert!(entry_name_problem("done.md", &siblings, Some("todo.md")).is_some());
    }

    #[test]
    fn a_name_cannot_hold_a_path_separator() {
        assert_eq!(
            entry_name_problem("src/main.rs", &[], None).as_deref(),
            Some("A name can\u{2019}t contain \u{201c}/\u{201d}.")
        );
        assert_eq!(
            entry_name_problem("src\\main.rs", &[], None).as_deref(),
            Some("A name can\u{2019}t contain \u{201c}\\\u{201d}.")
        );
    }

    #[test]
    fn dot_and_dot_dot_are_not_names() {
        for name in [".", ".."] {
            assert_eq!(
                entry_name_problem(name, &[], None).as_deref(),
                Some("\u{201c}.\u{201d} and \u{201c}..\u{201d} can\u{2019}t be used as names.")
            );
        }
        assert_eq!(entry_name_problem(".env", &[], None), None);
    }

    #[test]
    fn control_characters_are_refused() {
        assert_eq!(
            entry_name_problem("a\u{0}b", &[], None).as_deref(),
            Some("A name can\u{2019}t contain control characters.")
        );
    }

    #[test]
    fn a_name_longer_than_the_disk_allows_is_refused() {
        let long = "a".repeat(256);
        assert_eq!(
            entry_name_problem(&long, &[], None).as_deref(),
            Some("This name is longer than 255 characters.")
        );
        assert_eq!(entry_name_problem(&"a".repeat(255), &[], None), None);
    }

    #[test]
    fn windows_refuses_its_reserved_characters_and_names() {
        let colon = entry_name_problem("a:b.txt", &[], None);
        let reserved = entry_name_problem("con.txt", &[], None);
        let trailing = entry_name_problem("notes.", &[], None);
        if cfg!(windows) {
            assert_eq!(
                colon.as_deref(),
                Some("A name can\u{2019}t contain \u{201c}:\u{201d}.")
            );
            assert_eq!(
                reserved.as_deref(),
                Some("\u{201c}con\u{201d} is a name Windows reserves.")
            );
            assert_eq!(
                trailing.as_deref(),
                Some("A name can\u{2019}t end with a period or a space.")
            );
        } else {
            assert_eq!((colon, reserved, trailing), (None, None, None));
        }
    }
}
