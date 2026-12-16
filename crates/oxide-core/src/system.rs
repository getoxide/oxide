//! The operating-system side of Core, injected by the App shell.

use oxide_platform::{ListeningPort, ProcessRow};
use std::io;
use std::path::Path;

/// What keeps the computer from sleeping while it lives.
pub type SleepAssertion = Box<dyn std::any::Any + Send>;

/// What Core asks of the host: open a link, show a folder, read the processes and their ports and
/// interrupt a program.
pub trait System: Send + Sync + 'static {
    /// Opens a web page in the user's browser.
    fn open_url(&self, _url: &str) {}
    /// Opens a local file or folder with the OS default application.
    fn open_path(&self, _path: &Path) {}
    /// Shows a file or folder in Finder or File Explorer.
    fn reveal_in_finder(&self, _path: &Path) {}
    /// Whether [`System::prevent_idle_sleep`] can work on this computer.
    fn can_prevent_idle_sleep(&self) -> bool {
        false
    }
    /// Keeps the computer from sleeping on idle until what it returns is dropped (ADR-0034). It
    /// can wait on the OS, so call it off the UI thread.
    fn prevent_idle_sleep(&self) -> io::Result<SleepAssertion> {
        Err(io::ErrorKind::Unsupported.into())
    }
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
    /// What Ctrl+C does to a program of a Terminal. Only [`crate::Core::stop_program`] calls it,
    /// for a pid it has checked; like the reads, every host gets the real signal unless a test
    /// replaces it.
    fn interrupt_program(&self, pid: u32, group: Option<u32>, shell_pid: u32) -> io::Result<()> {
        oxide_platform::process::interrupt_program(pid, group, shell_pid)
    }
}

pub(crate) struct NoSystem;

impl System for NoSystem {}

/// Returns a sorted, deduplicated list of installed system font family names.
pub fn system_fonts() -> Vec<String> {
    oxide_platform::system::system_fonts()
}
