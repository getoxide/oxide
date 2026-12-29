//! The host shell integration of Core: opening links, showing folders and keeping the computer
//! awake via `oxide_platform::system`.

use oxide_core::{SleepAssertion, System};
use oxide_platform::system as os;

pub struct HostSystem;

impl System for HostSystem {
    fn can_prevent_idle_sleep(&self) -> bool {
        os::idle_sleep_preventable()
    }

    fn prevent_idle_sleep(&self) -> std::io::Result<SleepAssertion> {
        let assertion = os::prevent_idle_sleep()?;
        Ok(Box::new(assertion))
    }

    fn prevent_idle_sleep_with_display(
        &self,
        keep_display_on: bool,
    ) -> std::io::Result<SleepAssertion> {
        let assertion = os::prevent_idle_sleep_with_display(keep_display_on)?;
        Ok(Box::new(assertion))
    }

    fn open_url(&self, url: &str) {
        // Core passes only links it has checked: https GitHub pages, https links to other hosts the user
        // confirmed, and `http://localhost:PORT` for a local server.
        os::open_url(url);
    }

    fn open_path(&self, path: &std::path::Path) {
        os::open_url(&path.to_string_lossy());
    }

    fn reveal_in_finder(&self, path: &std::path::Path) {
        os::reveal_in_file_manager(path);
    }

    fn start_external_file_drag(&self, paths: &[std::path::PathBuf]) -> std::io::Result<()> {
        os::start_external_file_drag(paths)
    }
}
