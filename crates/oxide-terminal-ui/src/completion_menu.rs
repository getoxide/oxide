//! Tab completion of the command line: the word being completed, its candidates, and which one
//! Tab and Shift+Tab have moved to.

/// Byte offset of a UTF-16 offset in `text` (the unit completion positions are counted in).
fn byte_offset(text: &str, utf16: usize) -> Option<usize> {
    let mut units = 0;
    for (ix, ch) in text.char_indices() {
        if units == utf16 {
            return Some(ix);
        }
        units += ch.len_utf16();
    }
    (units == utf16).then_some(text.len())
}

fn common_prefix(items: &[String]) -> String {
    let Some(first) = items.first() else {
        return String::new();
    };
    let mut end = first.len();
    for item in &items[1..] {
        end = first
            .char_indices()
            .zip(item.chars())
            .take_while(|((_, a), b)| a == b)
            .last()
            .map_or(0, |((ix, a), _)| ix + a.len_utf8())
            .min(end);
    }
    first[..end].to_string()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompletionMenu {
    before: String,
    after: String,
    /// The word exactly as it was when Tab was pressed.
    word: String,
    /// The word as typed (grown to the candidates' shared start), shown while none is selected.
    typed: String,
    pub items: Vec<String>,
    pub selected: Option<usize>,
}

impl CompletionMenu {
    /// The completion of `line`, whose word at `index` (`len` long, both in UTF-16 units) the
    /// candidates replace. `None` when there is no candidate or the range is not in the line.
    pub fn new(line: &str, index: usize, len: usize, items: Vec<String>) -> Option<Self> {
        if items.is_empty() {
            return None;
        }
        let start = byte_offset(line, index)?;
        let end = start + byte_offset(&line[start..], len)?;
        let word = &line[start..end];
        let shared = common_prefix(&items);
        Some(Self {
            before: line[..start].to_string(),
            word: word.to_string(),
            after: line[end..].to_string(),
            typed: if shared.len() > word.len() && shared.starts_with(word) {
                shared
            } else {
                word.to_string()
            },
            items,
            selected: None,
        })
    }

    /// The typed word is already one of the candidates (`cd` is a command): what is left to
    /// complete is the next word.
    pub fn word_is_complete(&self) -> bool {
        !self.word.is_empty() && self.items.contains(&self.word)
    }

    /// The line with the typed word as it is and a space after it, ready for the next word.
    pub fn next_word_line(&self) -> String {
        format!("{}{} {}", self.before, self.word, self.after.trim_start())
    }

    /// A single candidate needs no menu.
    pub fn is_single(&self) -> bool {
        self.items.len() == 1
    }

    /// The command line with the selected candidate, or the typed word, in place.
    pub fn line(&self) -> String {
        let word = self
            .selected
            .and_then(|ix| self.items.get(ix))
            .unwrap_or(&self.typed);
        format!("{}{word}{}", self.before, self.after)
    }

    pub fn select(&mut self, ix: usize) {
        if ix < self.items.len() {
            self.selected = Some(ix);
        }
    }

    /// Tab moves down the candidates, Shift+Tab up; both wrap around.
    pub fn step(&mut self, back: bool) {
        let len = self.items.len();
        self.selected = Some(match (self.selected, back) {
            (None, false) => 0,
            (None, true) => len - 1,
            (Some(ix), false) => (ix + 1) % len,
            (Some(ix), true) => (ix + len - 1) % len,
        });
    }

    /// Back to the word as typed.
    pub fn unselect(&mut self) {
        self.selected = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn items(names: &[&str]) -> Vec<String> {
        names.iter().map(|s| (*s).to_string()).collect()
    }

    #[test]
    fn replaces_only_the_word_being_completed() {
        let menu = CompletionMenu::new("cd ox", 3, 2, items(&["oxide-gpui/"])).unwrap();
        assert!(menu.is_single());
        let mut menu = menu;
        menu.select(0);
        assert_eq!(menu.line(), "cd oxide-gpui/");
    }

    #[test]
    fn grows_the_typed_word_to_the_shared_start_and_cycles() {
        let mut menu =
            CompletionMenu::new("cd o && ls", 3, 1, items(&["oxide/", "oxide-gpui/"])).unwrap();
        assert_eq!(menu.line(), "cd oxide && ls");
        menu.step(false);
        assert_eq!(menu.line(), "cd oxide/ && ls");
        menu.step(false);
        assert_eq!(menu.line(), "cd oxide-gpui/ && ls");
        menu.step(false);
        assert_eq!(menu.line(), "cd oxide/ && ls");
        menu.step(true);
        assert_eq!(menu.line(), "cd oxide-gpui/ && ls");
        menu.unselect();
        assert_eq!(menu.line(), "cd oxide && ls");
    }

    #[test]
    fn a_complete_word_moves_on_to_the_next() {
        let menu = CompletionMenu::new("cd", 0, 2, items(&["cd", "cdk"])).unwrap();
        assert!(menu.word_is_complete());
        assert_eq!(menu.next_word_line(), "cd ");
        let menu = CompletionMenu::new("cd o", 3, 1, items(&["oxide/"])).unwrap();
        assert!(!menu.word_is_complete());
    }

    #[test]
    fn counts_positions_in_utf16_units() {
        let mut menu = CompletionMenu::new("cat é😀a", 7, 1, items(&["ab", "ac"])).unwrap();
        menu.step(false);
        assert_eq!(menu.line(), "cat é😀ab");
        assert_eq!(CompletionMenu::new("ls", 9, 0, items(&["x"])), None);
    }
}
