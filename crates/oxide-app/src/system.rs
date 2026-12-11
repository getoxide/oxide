//! The host shell integration of Core: opening links and showing folders via `oxide_platform::system`.

use oxide_core::System;
use oxide_platform::system as os;

pub struct HostSystem;

impl System for HostSystem {
    fn open_url(&self, url: &str) {
        // Core passes only links it has checked: https GitHub pages and https links to other hosts the user confirmed.
        os::open_url(url);
    }

    fn open_path(&self, path: &std::path::Path) {
        os::open_url(&path.to_string_lossy());
    }

    fn reveal_in_finder(&self, path: &std::path::Path) {
        os::reveal_in_file_manager(path);
    }
}
