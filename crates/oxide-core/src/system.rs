//! The operating-system side of Core, injected by the App shell.

use crate::{
    Core, Error, LocalServers, LockExt as _, MemoryUsage, Result, diag, local_server_url,
    local_servers, memory,
};
use oxide_platform::secrets::SecretError;
use oxide_platform::{ListeningPort, ProcessRow};
use std::io;
use std::path::Path;
use std::sync::Arc;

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
    /// Starts an OS-level external file drag for `paths`, so applications outside Oxide (browsers,
    /// file managers, the desktop) can accept the dropped files. A host that cannot starts one
    /// answers with [`io::ErrorKind::Unsupported`].
    fn start_external_file_drag(&self, _paths: &[std::path::PathBuf]) -> io::Result<()> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "external file drag is unavailable",
        ))
    }
    /// Whether [`System::prevent_idle_sleep`] can work on this computer.
    fn can_prevent_idle_sleep(&self) -> bool {
        false
    }
    /// Keeps the computer from sleeping on idle until what it returns is dropped (ADR-0034). It
    /// can wait on the OS, so call it off the UI thread.
    fn prevent_idle_sleep(&self) -> io::Result<SleepAssertion> {
        Err(io::ErrorKind::Unsupported.into())
    }
    /// Keeps the computer from sleeping on idle and, when `keep_display_on` is true, the display
    /// from sleeping too, until what it returns is dropped (ADR-0034). A host that cannot keep
    /// the display awake answers with [`io::ErrorKind::Unsupported`] when asked to.
    fn prevent_idle_sleep_with_display(&self, keep_display_on: bool) -> io::Result<SleepAssertion> {
        if keep_display_on {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "cannot prevent display sleep",
            ));
        }
        self.prevent_idle_sleep()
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
    /// Stores or overwrites a secret in the host OS credential store (ADR-0016, ADR-0034).
    fn store_secret(
        &self,
        service: &str,
        account: &str,
        secret: &str,
    ) -> std::result::Result<(), SecretError> {
        oxide_platform::secrets::store(service, account, secret)
    }
    /// Loads a secret from the host OS credential store, returning `None` if absent.
    fn load_secret(
        &self,
        service: &str,
        account: &str,
    ) -> std::result::Result<Option<String>, SecretError> {
        oxide_platform::secrets::load(service, account)
    }
    /// Deletes a secret from the host OS credential store if present.
    fn delete_secret(&self, service: &str, account: &str) -> std::result::Result<(), SecretError> {
        oxide_platform::secrets::delete(service, account)
    }
}

pub(crate) struct NoSystem;

impl System for NoSystem {}

/// Returns a sorted, deduplicated list of installed system font family names.
pub fn system_fonts() -> Vec<String> {
    oxide_platform::system::system_fonts()
}

impl Core {
    /// Installs the operating-system side of Core: opening links and revealing folders.
    pub fn set_system(&self, system: Arc<dyn System>) {
        *self.system.lock_recover() = system;
    }

    pub(crate) fn system(&self) -> Arc<dyn System> {
        Arc::clone(&self.system.lock_recover())
    }

    /// Whether this computer can be kept from sleeping.
    pub fn can_prevent_idle_sleep(&self) -> bool {
        self.system().can_prevent_idle_sleep()
    }

    /// Keeps the computer from sleeping on idle until what it returns is dropped.
    pub fn prevent_idle_sleep(&self) -> io::Result<SleepAssertion> {
        self.system().prevent_idle_sleep()
    }

    /// Keeps the computer from sleeping on idle and, when `keep_display_on` is true, the display
    /// from sleeping too, until what it returns is dropped.
    pub fn prevent_idle_sleep_with_display(
        &self,
        keep_display_on: bool,
    ) -> io::Result<SleepAssertion> {
        self.system()
            .prevent_idle_sleep_with_display(keep_display_on)
    }

    /// Opens an existing local file or folder with the OS default application.
    pub fn open_local_path(&self, path: &Path) {
        self.system().open_path(dunce::simplified(path));
    }

    /// Hands `paths` to the OS as an external file drag, so applications outside Oxide can accept
    /// the dropped files.
    pub fn start_external_file_drag(&self, paths: &[std::path::PathBuf]) -> io::Result<()> {
        self.system().start_external_file_drag(paths)
    }

    /// What the Footer shows, from one reading of the process table and of the listening ports
    /// (ADR-0034): the memory, and the local servers unless the ports could not be read. Reads
    /// `ps` and `lsof` on macOS, so call it off the UI thread.
    pub fn footer_reading(&self) -> Result<(MemoryUsage, Option<LocalServers>)> {
        let shells = self.running_shells();
        let ports = self.system().listening_ports();
        let table = self.process_table()?;
        let own = std::process::id();
        let ownership = memory::Ownership::new(&table, own, &shells);
        let memory = memory::attribute(&ownership);
        let servers = match ports {
            Ok(ports) => Some(local_servers::collect(&ports, &ownership)),
            Err(error) => {
                diag::best_effort::<(), _>("read the listening ports", Err(error));
                None
            }
        };
        Ok((memory, servers))
    }

    /// Stops the program `pid` running in the Terminal `terminal_id` as Ctrl+C would (ADR-0034);
    /// the Terminal's shell stays. The process table is read again here, and nothing is signalled
    /// unless the pid belongs to that Terminal and is not its shell. Call it off the UI thread.
    pub fn stop_program(&self, terminal_id: u32, pid: u32) -> Result<()> {
        let shell = self
            .running_shells()
            .into_iter()
            .find(|&(id, _)| id == terminal_id);
        let Some((_, shell_pid)) = shell else {
            return Err(Error::Terminal("the Terminal is not running".into()));
        };
        let table = self.process_table()?;
        let Some(program) = local_servers::program_of(&table, pid, std::process::id(), shell_pid)
        else {
            return Err(Error::Terminal(
                "the program no longer runs in this Terminal".into(),
            ));
        };
        self.system()
            .interrupt_program(program.pid, program.group, shell_pid)
            .map_err(|error| Error::Terminal(format!("cannot stop the program: {error}")))
    }

    /// Opens a local server, `http://localhost:PORT`, in the system browser.
    pub fn open_local_server(&self, port: u16) {
        self.system().open_url(&local_server_url(port));
    }

    /// Each running Terminal as (Terminal id, shell pid).
    fn running_shells(&self) -> Vec<(u32, u32)> {
        self.terminals
            .lock_recover()
            .iter()
            .filter(|(_, session)| !session.output_ended())
            // A Terminal with no local shell (e.g. an SSH session) reports pid 0, which must not
            // match session 0 processes or enter `terminal_of`.
            .filter_map(|(&id, session)| {
                (session.summary.pid > 0).then_some((id, session.summary.pid))
            })
            .collect()
    }

    fn process_table(&self) -> Result<Vec<ProcessRow>> {
        self.system()
            .process_table()
            .map_err(|error| Error::Terminal(format!("cannot read the processes: {error}")))
    }
}
