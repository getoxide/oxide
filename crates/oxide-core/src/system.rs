//! The operating-system side of Core, injected by the App shell.

use oxide_platform::{ListeningPort, ProcessRow};
use std::io;
use std::path::Path;

/// What Core asks of the host: open a link, show a folder and read the processes and their ports.
pub trait System: Send + Sync + 'static {
    /// Opens a web page in the user's browser.
    fn open_url(&self, _url: &str) {}
    /// Opens a local file or folder with the OS default application.
    fn open_path(&self, _path: &Path) {}
    /// Shows a file or folder in Finder or File Explorer.
    fn reveal_in_finder(&self, _path: &Path) {}
    /// The processes of the current user. It reads only, so every host gets the real table
    /// unless a test replaces it.
    fn process_table(&self) -> io::Result<Vec<ProcessRow>> {
        oxide_platform::process::process_table()
    }
    /// The TCP ports the current user's processes listen on. It reads only, like
    /// [`System::process_table`].
    fn listening_ports(&self) -> io::Result<Vec<ListeningPort>> {
        oxide_platform::process::listening_ports()
    }
}

pub(crate) struct NoSystem;

impl System for NoSystem {}

/// Returns a sorted, deduplicated list of installed system font family names.
pub fn system_fonts() -> Vec<String> {
    oxide_platform::system::system_fonts()
}
