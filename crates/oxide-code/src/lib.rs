//! The Code workspace's rules that do not draw, with no dependency on the UI framework
//! (ADR-0036). Everything here works on plain text, byte ranges and language server types.
//!
//! It owns:
//!
//! - [`editing`]: line and block comments; moving, duplicating, deleting and inserting lines; the
//!   word under the cursor and the occurrences of a selection;
//! - [`indentation`]: line endings, soft tabs, outdent, surround, HTML and JSX tag closing, and
//!   re-indenting pasted text;
//! - [`language_rules`]: the bracket pairs, auto-closed pairs and indentation patterns of each
//!   language;
//! - [`brackets`] and [`occurrences`]: what the editor highlights and jumps to;
//! - [`snippets`]: snippet parsing and tab-stop sessions;
//! - [`navigation`]: Go to Line, Go to Symbol and breadcrumbs over document symbols;
//! - [`workspace_edit`]: applying a language server's `WorkspaceEdit` to text and to unopened
//!   files, contained to the Project folder (ADR-0016);
//! - [`lsp`]: the language server protocol client, with no I/O of its own: request ids and
//!   answers, server states and capabilities, document synchronisation, diagnostics, and the
//!   requests and results of each editor feature;
//! - [`languages`]: which editor language and language server a path belongs to.
//!
//! It does not own drawing, input handling, focus, colours or the editor buffer, which stay in the
//! app; reading and writing files and everything else about Projects, which is `oxide-core`; nor
//! OS-specific code, which is `oxide-platform`.

pub mod brackets;
pub mod editing;
pub mod git_diff;
pub mod indentation;
pub mod language_rules;
pub mod languages;
pub mod lsp;
pub mod navigation;
pub mod occurrences;
pub mod snippets;
#[cfg(any(test, feature = "test-support"))]
pub mod test_support;
pub mod workspace_edit;
