//! Dragging a file or folder row onto a Terminal, which types its path there.

use std::path::PathBuf;

use gpui_kit::SharedString;

/// Drag payload emitted when dragging a file or folder row from the Files view into a Terminal.
#[derive(Clone, Debug)]
pub struct DraggedFilePath {
    pub full_path: PathBuf,
    pub label: SharedString,
    pub is_dir: bool,
}
