//! Drag payloads a Terminal accepts: the plain data a dragged row carries. The row's own drag
//! widgets live with whoever draws the row, so the Terminal needs no sibling capability.

use std::path::PathBuf;

use gpui_kit::SharedString;

/// Drag payload emitted when dragging a file or folder row from the Files view into a Terminal.
#[derive(Clone, Debug)]
pub struct DraggedFilePath {
    pub full_path: PathBuf,
    pub label: SharedString,
    pub is_dir: bool,
    /// Present when dragged from a remote SSH Files view; identifies the SSH connection.
    pub ssh_connection_key: Option<String>,
}

/// Drag payload of an issue or pull request row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DraggedGithubLink {
    is_pull_request: bool,
    number: u32,
    title: SharedString,
    url: SharedString,
}

impl DraggedGithubLink {
    pub fn issue(number: u32, title: &str, url: &str) -> Self {
        Self::new(false, number, title, url)
    }

    pub fn pull_request(number: u32, title: &str, url: &str) -> Self {
        Self::new(true, number, title, url)
    }

    fn new(is_pull_request: bool, number: u32, title: &str, url: &str) -> Self {
        Self {
            is_pull_request,
            number,
            title: title.to_string().into(),
            url: url.to_string().into(),
        }
    }

    pub fn is_pull_request(&self) -> bool {
        self.is_pull_request
    }

    pub fn number(&self) -> u32 {
        self.number
    }

    pub fn title(&self) -> &SharedString {
        &self.title
    }

    pub fn url(&self) -> &str {
        &self.url
    }
}
