//! In-app updates (ADR-0021): which feed an install reads, how it was installed, the update
//! state Core keeps for the window, and checking, downloading, verifying and installing a package.
//! For pre-release builds, Core resolves the newest published release's feed URL from GitHub's
//! releases API. The App shell only decides when a check or an install runs.

mod package;
pub(crate) mod signature;

use crate::{Core, redact};
use oxide_platform::sync::LockExt as _;
use semver::Version;
use std::path::{Component, Path};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

/// Stable installs read `latest.json` from Oxide's update subdomain, which redirects to the latest
/// GitHub release's `latest.json`. GitHub's "latest" never resolves to a draft or a pre-release.
/// Compiled into every install: changing it strands them.
pub const STABLE_FEED: &str = "https://updates.getoxide.dev/latest.json";
/// Direct GitHub releases fallback when `updates.getoxide.dev` is unreachable or not yet deployed.
pub const STABLE_FEED_FALLBACK: &str =
    "https://github.com/getoxide/oxide/releases/latest/download/latest.json";
/// Installs whose own version is a pre-release ask GitHub's releases API for the newest published
/// release of any kind (pre-releases included) and read its `latest.json` asset.
pub const PRERELEASE_FEED: &str =
    "https://api.github.com/repos/getoxide/oxide/releases?per_page=10";

/// Returns the ordered list of updater feed endpoints for `feed`.
pub fn feed_endpoints(feed: &str) -> Vec<&str> {
    if feed == STABLE_FEED {
        vec![STABLE_FEED, STABLE_FEED_FALLBACK]
    } else {
        vec![feed]
    }
}
/// Seconds of wall-clock time between a check that reached the feed and the next one. Time the
/// computer spent asleep counts, so a check that fell due meanwhile runs soon after it wakes.
const CHECK_INTERVAL_SECS: i64 = 60 * 60;
/// Seconds of wall-clock time before a check that could not reach the feed is tried again.
const CHECK_RETRY_SECS: i64 = 5 * 60;

/// The kind of package the running binary was built into, as detected from the bundle layout.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BundleKind {
    App,
    Nsis,
    AppImage,
    Deb,
    Rpm,
    /// Any other kind (an MSI), which Oxide does not ship.
    Other,
}

/// How this install keeps up to date.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstallChannel {
    /// macOS app, Windows NSIS installer or Linux AppImage: Oxide installs updates itself.
    InApp,
    /// A `.deb`: updated by APT; Oxide only says a new version exists.
    Apt,
    /// An `.rpm`: updated by DNF; Oxide only says a new version exists.
    Dnf,
    /// A development build, or a binary outside any package: never checks.
    Development,
}

impl InstallChannel {
    /// `bundle` is `None` for a bare binary outside a packaged bundle. A debug build is always a
    /// development build even when launched from an app bundle.
    pub fn detect(bundle: Option<BundleKind>, debug_build: bool) -> Self {
        if debug_build {
            return Self::Development;
        }
        match bundle {
            Some(BundleKind::App | BundleKind::Nsis | BundleKind::AppImage) => Self::InApp,
            Some(BundleKind::Deb) => Self::Apt,
            Some(BundleKind::Rpm) => Self::Dnf,
            Some(BundleKind::Other) | None => Self::Development,
        }
    }

    /// Whether this install asks the feed at all.
    pub fn checks(self) -> bool {
        self != Self::Development
    }

    /// The channel named by the debug override: `in-app`, `apt`, `dnf` or `none`.
    pub fn parse_override(name: &str) -> Option<Self> {
        match name {
            "in-app" => Some(Self::InApp),
            "apt" => Some(Self::Apt),
            "dnf" => Some(Self::Dnf),
            "none" => Some(Self::Development),
            _ => None,
        }
    }
}

/// Whether the running install sits where an in-place update can replace it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstallLocation {
    Allowed,
    /// A macOS app outside `/Applications` and `~/Applications` (the mounted disk image, Downloads,
    /// a path Gatekeeper translocated): an update would fail or land in the wrong place.
    MoveToApplications,
}

impl InstallLocation {
    /// A pure rule over the path of the running executable; `home` is the user's home directory.
    /// Only a macOS `.app` is placed: every other kind of install is allowed wherever it is.
    pub fn detect(bundle: Option<BundleKind>, exe: &Path, home: Option<&Path>) -> Self {
        if bundle != Some(BundleKind::App) {
            return Self::Allowed;
        }
        let Some(app) = exe
            .ancestors()
            .find(|path| path.extension().is_some_and(|ext| ext == "app"))
        else {
            return Self::MoveToApplications;
        };
        let clean = app
            .components()
            .all(|part| !matches!(part, Component::ParentDir | Component::CurDir));
        let in_applications = app.starts_with("/Applications")
            || home.is_some_and(|home| app.starts_with(home.join("Applications")));
        if clean && in_applications {
            Self::Allowed
        } else {
            Self::MoveToApplications
        }
    }
}

/// What a debug build may change about updates, so the flow can be tried against a local feed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DebugOverride {
    pub feed: Option<String>,
    pub channel: Option<InstallChannel>,
}

/// The feed an install of `version` reads: the pre-release feed for a pre-release, else the stable one.
pub fn feed_for(version: &Version) -> &'static str {
    if version.pre.is_empty() {
        STABLE_FEED
    } else {
        PRERELEASE_FEED
    }
}

#[derive(serde::Deserialize)]
struct GithubRelease {
    tag_name: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    assets: Vec<GithubReleaseAsset>,
}

#[derive(serde::Deserialize)]
struct GithubReleaseAsset {
    name: String,
    browser_download_url: String,
}

/// Picks the `latest.json` asset URL of the newest non-draft release from a GitHub releases API response.
pub fn prerelease_feed_from_releases_json(json: &str) -> Result<String, String> {
    let releases: Vec<GithubRelease> =
        serde_json::from_str(json).map_err(|error| format!("Invalid releases JSON: {error}"))?;
    releases
        .into_iter()
        .filter(|release| !release.draft)
        .filter_map(|release| {
            let tag = release
                .tag_name
                .strip_prefix('v')
                .unwrap_or(&release.tag_name);
            let version = Version::parse(tag).ok()?;
            let url = release
                .assets
                .into_iter()
                .find(|asset| asset.name == "latest.json" && !asset.browser_download_url.is_empty())
                .map(|asset| asset.browser_download_url)?;
            Some((version, url))
        })
        .max_by(|(left, _), (right, _)| left.cmp(right))
        .map(|(_, url)| url)
        .ok_or_else(|| "No published release with a latest.json asset was found.".to_string())
}

/// Fetches GitHub's releases API and returns the `latest.json` asset URL of the newest published release.
pub fn resolve_prerelease_feed_url() -> Result<String, String> {
    let client = reqwest::blocking::Client::builder()
        .https_only(!cfg!(debug_assertions))
        .timeout(std::time::Duration::from_secs(30))
        .build()
        .map_err(|error| error.to_string())?;
    let response = client
        .get(PRERELEASE_FEED)
        .header(reqwest::header::USER_AGENT, "oxide-updater")
        .header(reqwest::header::ACCEPT, "application/vnd.github+json")
        .send()
        .and_then(reqwest::blocking::Response::error_for_status)
        .map_err(|error| error.to_string())?;
    let body = response.text().map_err(|error| error.to_string())?;
    prerelease_feed_from_releases_json(&body)
}

/// Whether `candidate` is a newer version than `current`; `0.1.0` is newer than `0.1.0-rc.2`.
/// An unreadable version is never newer.
pub fn is_newer(current: &str, candidate: &str) -> bool {
    match (Version::parse(current), Version::parse(candidate)) {
        (Ok(current), Ok(candidate)) => candidate > current,
        _ => false,
    }
}

/// Where and whether an install checks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdatePlan {
    pub channel: InstallChannel,
    pub feed: String,
}

impl UpdatePlan {
    /// `debug_build` must be `cfg!(debug_assertions)` and nothing else: only a debug build
    /// honours `overrides`. A release build reads only the compiled-in feed addresses.
    pub fn resolve(
        version: &Version,
        bundle: Option<BundleKind>,
        debug_build: bool,
        overrides: &DebugOverride,
    ) -> Self {
        let mut channel = InstallChannel::detect(bundle, debug_build);
        // Package installs (.deb, .rpm) read the stable feed whatever their own version: the
        // repositories only ever serve stable releases (ADR-0021).
        let mut feed = if matches!(channel, InstallChannel::Apt | InstallChannel::Dnf) {
            STABLE_FEED.to_string()
        } else {
            feed_for(version).to_string()
        };
        if debug_build {
            if let Some(forced) = overrides.channel {
                channel = forced;
            }
            if let Some(address) = &overrides.feed {
                feed.clone_from(address);
            }
        }
        Self { channel, feed }
    }
}

/// A newer release the feed offers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AvailableUpdate {
    pub version: String,
}

/// What the window shows about updates. The Updates group in Settings and the titlebar button read the same state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateState {
    pub channel: InstallChannel,
    /// Where the install sits; outside the Applications folders on macOS, no install may start.
    pub install_location: InstallLocation,
    pub current_version: String,
    /// Unix seconds of the last check that reached the feed.
    pub last_checked_at: Option<i64>,
    /// The last check that finished, successful or not, so the Updates group in Settings can say when a check failed.
    pub last_check: Option<LastCheck>,
    /// A check is running; it excludes installs and other checks.
    pub checking: bool,
    pub available: Option<AvailableUpdate>,
    /// What the install of `available` is doing right now.
    pub operation: UpdateOperation,
    /// The installed update's restart was asked for and not cancelled: the quit flow is under way,
    /// perhaps waiting for the user's answer about running programs or unsaved files.
    pub restarting: bool,
    /// Why the last install failed; cleared when the next one starts. The installed Oxide keeps running.
    pub error: Option<String>,
}

/// A finished check: when, and whether it reached the feed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LastCheck {
    /// Unix seconds.
    pub at: i64,
    pub succeeded: bool,
}

/// The one update operation that may run at a time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdateOperation {
    Idle,
    /// The package is downloading; the signature is verified before the bytes are handed over.
    Downloading {
        downloaded: u64,
        total: Option<u64>,
    },
    Installing,
    /// The new version is installed and waits for a restart. `staged` (Windows): the verified
    /// installer is kept and runs when Oxide quits, because the installer ends the process.
    Installed {
        staged: bool,
    },
}

/// Why an install could not start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdateError {
    /// Another update operation is running or waiting for its restart.
    Busy,
    /// No update is available, or this install does not update itself.
    NothingToInstall,
    /// The install is not in an Applications folder (macOS): it must be moved first.
    WrongLocation,
}

impl UpdateError {
    /// What the window says about it, once for every command that can fail this way.
    pub fn message(self) -> &'static str {
        match self {
            Self::Busy => "An update check or install is already running.",
            Self::NothingToInstall => {
                "There is nothing to update: this install does not update itself, or no update is available."
            }
            Self::WrongLocation => {
                "Move Oxide to the Applications folder, then reopen it to update."
            }
        }
    }
}

impl std::fmt::Display for UpdateError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.message())
    }
}

pub(crate) struct UpdateTracker {
    state: Mutex<UpdateState>,
    /// A confirmed update restart is under way: the exit that follows must relaunch Oxide.
    exit_restarts: AtomicBool,
    /// The feed address this install reads.
    feed: Mutex<String>,
    /// The verified Windows installer, kept until Oxide quits.
    staged: Mutex<Option<Vec<u8>>>,
}

impl UpdateTracker {
    pub(crate) fn new() -> Self {
        Self {
            state: Mutex::new(UpdateState {
                channel: InstallChannel::Development,
                install_location: InstallLocation::Allowed,
                current_version: String::new(),
                last_checked_at: None,
                last_check: None,
                checking: false,
                available: None,
                operation: UpdateOperation::Idle,
                restarting: false,
                error: None,
            }),
            exit_restarts: AtomicBool::new(false),
            feed: Mutex::new(STABLE_FEED.to_string()),
            staged: Mutex::new(None),
        }
    }

    pub(crate) fn configure(&self, channel: InstallChannel, current_version: &str) {
        let mut state = self.state.lock_recover();
        state.channel = channel;
        state.current_version = current_version.to_string();
        state.last_checked_at = None;
        state.last_check = None;
        state.checking = false;
        state.available = None;
        state.operation = UpdateOperation::Idle;
        state.restarting = false;
        state.error = None;
    }

    fn set_feed(&self, feed: &str) {
        *self.feed.lock_recover() = feed.to_string();
    }

    fn feed(&self) -> String {
        self.feed.lock_recover().clone()
    }

    fn stage(&self, payload: Vec<u8>) {
        *self.staged.lock_recover() = Some(payload);
    }

    fn take_staged(&self) -> Option<Vec<u8>> {
        self.staged.lock_recover().take()
    }

    pub(crate) fn set_install_location(&self, location: InstallLocation) {
        self.state.lock_recover().install_location = location;
    }

    pub(crate) fn snapshot(&self) -> UpdateState {
        self.state.lock_recover().clone()
    }

    /// Whether the periodic check should run at `now` (Unix seconds). Never during another check or
    /// an install. A last check that lies ahead of `now` comes from a clock that was turned back,
    /// and counts as overdue.
    pub(crate) fn check_due(&self, now: i64) -> bool {
        let state = self.state.lock_recover();
        if !state.channel.checks() || state.checking || state.operation != UpdateOperation::Idle {
            return false;
        }
        state.last_check.is_none_or(|last| {
            let wait = if last.succeeded {
                CHECK_INTERVAL_SECS
            } else {
                CHECK_RETRY_SECS
            };
            last.at > now || now - last.at >= wait
        })
    }

    /// Starts a check on demand (or the periodic one). It excludes installs and other checks.
    pub(crate) fn begin_check(&self) -> Result<UpdateState, UpdateError> {
        let mut state = self.state.lock_recover();
        if !state.channel.checks() {
            return Err(UpdateError::NothingToInstall);
        }
        if state.checking || state.operation != UpdateOperation::Idle {
            return Err(UpdateError::Busy);
        }
        state.checking = true;
        Ok(state.clone())
    }

    /// A check that could not reach the feed or read its answer. The window stays silent about it;
    /// only the Updates group in Settings shows it. The last answer about what is available is kept.
    pub(crate) fn record_check_failure(&self, now: i64) -> UpdateState {
        let mut state = self.state.lock_recover();
        state.checking = false;
        state.last_check = Some(LastCheck {
            at: now,
            succeeded: false,
        });
        state.clone()
    }

    /// Records a check that reached the feed. `found` is the version the feed offers, if any.
    /// Returns the new state when it changed, so the caller pushes it to the window.
    pub(crate) fn record_check(&self, found: Option<&str>, now: i64) -> Option<UpdateState> {
        let mut state = self.state.lock_recover();
        let before = state.clone();
        state.checking = false;
        state.last_check = Some(LastCheck {
            at: now,
            succeeded: true,
        });
        if state.operation != UpdateOperation::Idle {
            // The update being installed stays what it is; only the time moves.
            state.last_checked_at = Some(now);
            return (*state != before).then(|| state.clone());
        }
        let available = found
            .filter(|version| state.channel.checks() && is_newer(&state.current_version, version))
            .map(|version| AvailableUpdate {
                version: version.to_string(),
            });
        state.available = available;
        state.last_checked_at = Some(now);
        (*state != before).then(|| state.clone())
    }

    /// Starts downloading the available update: the version to fetch and the new state.
    pub(crate) fn begin_install(&self) -> Result<(String, UpdateState), UpdateError> {
        let mut state = self.state.lock_recover();
        if state.checking || state.operation != UpdateOperation::Idle {
            return Err(UpdateError::Busy);
        }
        if state.channel != InstallChannel::InApp {
            return Err(UpdateError::NothingToInstall);
        }
        if state.install_location != InstallLocation::Allowed {
            return Err(UpdateError::WrongLocation);
        }
        let version = state
            .available
            .as_ref()
            .map(|update| update.version.clone())
            .ok_or(UpdateError::NothingToInstall)?;
        state.operation = UpdateOperation::Downloading {
            downloaded: 0,
            total: None,
        };
        state.error = None;
        Ok((version, state.clone()))
    }

    /// Download progress; `None` when no download is running (nothing to push).
    pub(crate) fn record_progress(
        &self,
        downloaded: u64,
        total: Option<u64>,
    ) -> Option<UpdateState> {
        let mut state = self.state.lock_recover();
        if !matches!(state.operation, UpdateOperation::Downloading { .. }) {
            return None;
        }
        state.operation = UpdateOperation::Downloading { downloaded, total };
        Some(state.clone())
    }

    /// The download is verified: the package is being installed (or staged).
    pub(crate) fn begin_installing(&self) -> Option<UpdateState> {
        let mut state = self.state.lock_recover();
        if !matches!(state.operation, UpdateOperation::Downloading { .. }) {
            return None;
        }
        state.operation = UpdateOperation::Installing;
        Some(state.clone())
    }

    pub(crate) fn finish_install(&self, staged: bool) -> UpdateState {
        let mut state = self.state.lock_recover();
        state.operation = UpdateOperation::Installed { staged };
        state.clone()
    }

    /// A download, verification or install failed: back to "available", with the reason.
    pub(crate) fn fail_install(&self, reason: &str) -> UpdateState {
        let mut state = self.state.lock_recover();
        state.operation = UpdateOperation::Idle;
        state.error = Some(reason.to_string());
        state.clone()
    }

    /// Whether quitting must now run a staged installer (Windows).
    pub(crate) fn staged_install_due_at_quit(&self) -> bool {
        self.state.lock_recover().operation == UpdateOperation::Installed { staged: true }
    }

    /// Remembers that the next confirmed quit is an update restart. False when nothing is
    /// installed, and false for a duplicate call while a restart request is already in flight,
    /// which leaves the pending request in place instead of cancelling it.
    pub(crate) fn request_restart(&self) -> bool {
        let mut state = self.state.lock_recover();
        if !matches!(state.operation, UpdateOperation::Installed { .. }) || state.restarting {
            return false;
        }
        state.restarting = true;
        true
    }

    /// Whether the quit being confirmed is an update restart; clears the request.
    pub(crate) fn take_restart_request(&self) -> bool {
        let restart = std::mem::take(&mut self.state.lock_recover().restarting);
        if restart {
            self.exit_restarts.store(true, Ordering::SeqCst);
        }
        restart
    }

    /// Whether the exit now under way is an update restart (the quit was confirmed after "Restart
    /// now"). On Windows the staged installer relaunches Oxide only then; a plain quit installs
    /// without relaunching.
    pub(crate) fn exit_restarts(&self) -> bool {
        self.exit_restarts.load(Ordering::SeqCst)
    }

    /// The user cancelled the quit that was meant to restart.
    pub(crate) fn cancel_restart_request(&self) {
        self.state.lock_recover().restarting = false;
    }
}

#[cfg(any(test, feature = "test-support"))]
impl Core {
    #[allow(
        clippy::expect_used,
        reason = "test support: setup failures are test failures"
    )]
    /// Puts Core in the state left by an installed in-app update for UI restart tests.
    pub fn set_installed_update_for_test(&self) {
        self.configure_updates(InstallChannel::InApp, "1.0.0");
        self.set_update_install_location(InstallLocation::Allowed);
        self.updates
            .record_check(Some("1.0.1"), 0)
            .expect("record available update");
        self.begin_update_install().expect("start test install");
        self.updates.record_progress(1, Some(1));
        self.updates.begin_installing();
        self.finish_update_install(false);
    }

    /// Reads the pending restart request without consuming it, for UI cancellation/retry tests.
    pub fn update_restart_requested_for_test(&self) -> bool {
        self.updates.snapshot().restarting
    }

    /// Reads the confirmed exit restart flag for cancellation assertions.
    pub fn update_exit_restarts_for_test(&self) -> bool {
        self.updates.exit_restarts()
    }
}

impl Core {
    /// Tells Core where the install sits; outside the Applications folders (macOS) no install may start.
    fn set_update_install_location(&self, location: InstallLocation) {
        self.updates.set_install_location(location);
    }

    /// Tells Core how this install updates (ADR-0021) and which version is running.
    fn configure_updates(&self, channel: InstallChannel, current_version: &str) {
        self.updates.configure(channel, current_version);
    }

    /// What the window shows about updates.
    pub fn update_state(&self) -> UpdateState {
        self.updates.snapshot()
    }

    /// Records a check that reached the feed; `found` is the version it offers, if any.
    /// Returns the new state when it changed, for the shell to push to the window.
    fn record_update_check(&self, found: Option<&str>, now_unix: i64) -> Option<UpdateState> {
        self.updates.record_check(found, now_unix)
    }

    /// Starts a check (one operation at a time with installs); the new state shows "checking".
    pub fn begin_update_check(&self) -> Result<UpdateState, UpdateError> {
        self.updates.begin_check()
    }

    /// A check failed (no network, bad answer): recorded with its time, never shown in the window.
    fn record_update_check_failure(&self, now_unix: i64) -> UpdateState {
        self.updates.record_check_failure(now_unix)
    }

    /// Starts downloading the available update (one operation at a time): its version and the new state.
    pub fn begin_update_install(&self) -> Result<(String, UpdateState), UpdateError> {
        self.updates.begin_install()
    }

    /// Download progress, for the shell to push; `None` when no download is running.
    fn record_update_progress(&self, downloaded: u64, total: Option<u64>) -> Option<UpdateState> {
        self.updates.record_progress(downloaded, total)
    }

    /// The download passed its signature check; the package is being installed or staged.
    fn begin_update_installing(&self) -> Option<UpdateState> {
        self.updates.begin_installing()
    }

    /// The update is installed (`staged`: kept for the quit, Windows) and waits for a restart.
    fn finish_update_install(&self, staged: bool) -> UpdateState {
        self.updates.finish_install(staged)
    }

    /// A download, verification or install failed: the installed Oxide keeps running and the
    /// update is offered again.
    fn fail_update_install(&self, reason: &str) -> UpdateState {
        // The plugin's errors can quote a URL; nothing leaves Core with its credentials (ADR-0016).
        self.updates
            .fail_install(&redact::redact_url_credentials(reason))
    }

    /// Whether quitting must now run the staged installer (Windows, after the update's automatic restart or "Restart to apply").
    fn staged_update_due_at_quit(&self) -> bool {
        self.updates.staged_install_due_at_quit()
    }

    /// "Restart now": remembers that the quit about to be confirmed restarts Oxide. False before an install.
    pub fn request_update_restart(&self) -> bool {
        self.updates.request_restart()
    }

    /// Whether the quit being confirmed is an update restart; clears the request.
    pub fn take_update_restart_request(&self) -> bool {
        self.updates.take_restart_request()
    }

    /// Whether the exit now under way is a confirmed update restart, so the Windows installer relaunches Oxide.
    fn update_exit_restarts(&self) -> bool {
        self.updates.exit_restarts()
    }

    /// The user cancelled the quit prompt: a later quit is a plain quit.
    pub fn cancel_update_restart_request(&self) {
        self.updates.cancel_restart_request();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn location(bundle: Option<BundleKind>, exe: &str) -> InstallLocation {
        InstallLocation::detect(bundle, Path::new(exe), Some(Path::new("/Users/ada")))
    }

    #[test]
    fn applications_and_user_applications_allow_updates() {
        for exe in [
            "/Applications/Oxide.app/Contents/MacOS/oxide",
            "/Users/ada/Applications/Oxide.app/Contents/MacOS/oxide",
            "/Applications/Utilities/Oxide.app/Contents/MacOS/oxide",
        ] {
            assert_eq!(
                location(Some(BundleKind::App), exe),
                InstallLocation::Allowed,
                "{exe}"
            );
        }
    }

    #[test]
    fn a_disk_image_downloads_or_translocated_path_asks_for_a_move() {
        for exe in [
            "/Volumes/Oxide/Oxide.app/Contents/MacOS/oxide",
            "/Users/ada/Downloads/Oxide.app/Contents/MacOS/oxide",
            "/private/var/folders/ab/T/AppTranslocation/1234-ABCD/d/Oxide.app/Contents/MacOS/oxide",
            "/Users/ada/Desktop/Oxide.app/Contents/MacOS/oxide",
            "/Users/bob/Applications/Oxide.app/Contents/MacOS/oxide",
            "/Applications/../tmp/Oxide.app/Contents/MacOS/oxide",
            "/ApplicationsX/Oxide.app/Contents/MacOS/oxide",
        ] {
            assert_eq!(
                location(Some(BundleKind::App), exe),
                InstallLocation::MoveToApplications,
                "{exe}"
            );
        }
    }

    #[test]
    fn only_a_macos_app_is_placed() {
        for bundle in [
            None,
            Some(BundleKind::Nsis),
            Some(BundleKind::AppImage),
            Some(BundleKind::Deb),
        ] {
            assert_eq!(
                location(bundle, "/Volumes/x/oxide"),
                InstallLocation::Allowed
            );
        }
    }

    #[test]
    fn without_a_home_only_the_system_applications_folder_counts() {
        let exe = Path::new("/Users/ada/Applications/Oxide.app/Contents/MacOS/oxide");
        assert_eq!(
            InstallLocation::detect(Some(BundleKind::App), exe, None),
            InstallLocation::MoveToApplications
        );
    }

    fn v(text: &str) -> Version {
        Version::parse(text).unwrap()
    }

    #[test]
    fn bundle_kind_decides_the_channel() {
        use BundleKind::*;
        for (bundle, channel) in [
            (Some(App), InstallChannel::InApp),
            (Some(Nsis), InstallChannel::InApp),
            (Some(AppImage), InstallChannel::InApp),
            (Some(Deb), InstallChannel::Apt),
            (Some(Rpm), InstallChannel::Dnf),
            (Some(Other), InstallChannel::Development),
            (None, InstallChannel::Development),
        ] {
            assert_eq!(InstallChannel::detect(bundle, false), channel, "{bundle:?}");
        }
    }

    #[test]
    fn a_debug_build_is_a_development_build_even_inside_an_app_bundle() {
        assert_eq!(
            InstallChannel::detect(Some(BundleKind::App), true),
            InstallChannel::Development
        );
        assert!(!InstallChannel::Development.checks());
        assert!(InstallChannel::Apt.checks());
    }

    #[test]
    fn stable_installs_never_read_the_prerelease_feed() {
        for version in ["0.1.0", "1.0.0", "2.3.4+build5"] {
            assert_eq!(feed_for(&v(version)), STABLE_FEED, "{version}");
        }
    }

    #[test]
    fn prerelease_installs_read_the_prerelease_feed() {
        for version in ["0.1.0-rc.1", "1.0.0-beta", "0.2.0-rc.10"] {
            assert_eq!(feed_for(&v(version)), PRERELEASE_FEED, "{version}");
        }
    }

    #[test]
    fn package_installs_read_the_stable_feed_even_on_a_prerelease_version() {
        for version in ["0.1.0", "0.1.0-rc.1"] {
            for bundle in [BundleKind::Deb, BundleKind::Rpm] {
                let plan = UpdatePlan::resolve(
                    &v(version),
                    Some(bundle),
                    false,
                    &DebugOverride::default(),
                );
                assert!(matches!(
                    plan.channel,
                    InstallChannel::Apt | InstallChannel::Dnf
                ));
                assert_eq!(plan.feed, STABLE_FEED, "{version} {bundle:?}");
            }
        }
        // Everything else still follows its own version.
        let plan = UpdatePlan::resolve(
            &v("0.1.0-rc.1"),
            Some(BundleKind::AppImage),
            false,
            &DebugOverride::default(),
        );
        assert_eq!(plan.feed, PRERELEASE_FEED);
    }

    #[test]
    fn the_feed_addresses_are_the_published_ones() {
        assert_eq!(STABLE_FEED, "https://updates.getoxide.dev/latest.json");
        assert_eq!(
            PRERELEASE_FEED,
            "https://api.github.com/repos/getoxide/oxide/releases?per_page=10"
        );
    }

    #[test]
    fn prerelease_feed_picks_newest_published_release_with_feed_asset() {
        let json = r#"[
            {
                "tag_name": "v1.0.0-rc.3",
                "draft": true,
                "prerelease": true,
                "assets": [
                    { "name": "latest.json", "browser_download_url": "https://example.com/rc3/latest.json" }
                ]
            },
            {
                "tag_name": "v1.0.0-rc.1",
                "draft": false,
                "prerelease": true,
                "assets": [
                    { "name": "latest.json", "browser_download_url": "https://example.com/rc1/latest.json" }
                ]
            },
            {
                "tag_name": "v1.0.0-rc.2",
                "draft": false,
                "prerelease": true,
                "assets": [
                    { "name": "Oxide.dmg", "browser_download_url": "https://example.com/rc2/Oxide.dmg" },
                    { "name": "latest.json", "browser_download_url": "https://example.com/rc2/latest.json" }
                ]
            }
        ]"#;
        assert_eq!(
            prerelease_feed_from_releases_json(json).unwrap(),
            "https://example.com/rc2/latest.json"
        );
        assert!(prerelease_feed_from_releases_json("[]").is_err());
        assert!(prerelease_feed_from_releases_json("not json").is_err());
    }

    #[test]
    fn versions_compare_by_semver() {
        assert!(is_newer("0.1.0", "0.1.1"));
        assert!(is_newer("0.1.0-rc.2", "0.1.0"));
        assert!(is_newer("0.1.0-rc.2", "0.1.0-rc.10"));
        assert!(!is_newer("0.1.0", "0.1.0"));
        assert!(!is_newer("0.1.0", "0.1.0-rc.3"));
        assert!(!is_newer("0.2.0", "0.1.9"));
        assert!(!is_newer("0.1.0", "not a version"));
    }

    #[test]
    fn only_a_debug_build_honours_the_override() {
        let overrides = DebugOverride {
            feed: Some("http://127.0.0.1:9/latest.json".into()),
            channel: Some(InstallChannel::InApp),
        };
        let debug = UpdatePlan::resolve(&v("0.1.0"), None, true, &overrides);
        assert_eq!(debug.channel, InstallChannel::InApp);
        assert_eq!(debug.feed, "http://127.0.0.1:9/latest.json");

        let release = UpdatePlan::resolve(&v("0.1.0"), Some(BundleKind::Deb), false, &overrides);
        assert_eq!(release.channel, InstallChannel::Apt);
        assert_eq!(release.feed, STABLE_FEED);
        let release = UpdatePlan::resolve(&v("0.1.0-rc.1"), None, false, &overrides);
        assert_eq!(release.channel, InstallChannel::Development);
        assert_eq!(release.feed, PRERELEASE_FEED);
    }

    #[test]
    fn a_debug_build_without_an_override_never_checks() {
        let plan = UpdatePlan::resolve(
            &v("0.1.0"),
            Some(BundleKind::App),
            true,
            &DebugOverride::default(),
        );
        assert!(!plan.channel.checks());
    }

    #[test]
    fn the_override_channel_names() {
        assert_eq!(
            InstallChannel::parse_override("in-app"),
            Some(InstallChannel::InApp)
        );
        assert_eq!(
            InstallChannel::parse_override("none"),
            Some(InstallChannel::Development)
        );
        assert_eq!(InstallChannel::parse_override("bogus"), None);
    }

    fn ready(current: &str, offered: &str) -> UpdateTracker {
        let tracker = tracker(current, InstallChannel::InApp);
        tracker.record_check(Some(offered), 1);
        tracker
    }

    #[test]
    fn an_install_starts_from_an_available_update_and_downloads() {
        let tracker = ready("0.1.0", "0.2.0");
        let (version, state) = tracker.begin_install().unwrap();
        assert_eq!(version, "0.2.0");
        assert_eq!(
            state.operation,
            UpdateOperation::Downloading {
                downloaded: 0,
                total: None
            }
        );
        assert_eq!(tracker.snapshot(), state);
    }

    #[test]
    fn only_one_update_operation_runs_at_a_time() {
        let tracker = ready("0.1.0", "0.2.0");
        tracker.begin_install().unwrap();
        assert_eq!(tracker.begin_install(), Err(UpdateError::Busy));
        tracker.begin_installing();
        assert_eq!(tracker.begin_install(), Err(UpdateError::Busy));
        tracker.finish_install(false);
        assert_eq!(tracker.begin_install(), Err(UpdateError::Busy));
    }

    #[test]
    fn nothing_installs_without_an_available_update_or_on_a_package_channel() {
        let none = tracker("0.1.0", InstallChannel::InApp);
        assert_eq!(none.begin_install(), Err(UpdateError::NothingToInstall));
        for channel in [InstallChannel::Apt, InstallChannel::Dnf] {
            let package = tracker("0.1.0", channel);
            package.record_check(Some("0.2.0"), 1);
            assert_eq!(package.begin_install(), Err(UpdateError::NothingToInstall));
        }
    }

    #[test]
    fn download_progress_is_recorded_only_while_downloading() {
        let tracker = ready("0.1.0", "0.2.0");
        assert_eq!(tracker.record_progress(5, Some(10)), None);
        tracker.begin_install().unwrap();
        let state = tracker.record_progress(5, Some(10)).unwrap();
        assert_eq!(
            state.operation,
            UpdateOperation::Downloading {
                downloaded: 5,
                total: Some(10)
            }
        );
        tracker.begin_installing();
        assert_eq!(tracker.record_progress(9, Some(10)), None);
        assert_eq!(tracker.snapshot().operation, UpdateOperation::Installing);
    }

    #[test]
    fn a_failure_returns_to_available_with_the_reason_and_allows_a_retry() {
        for failing_step in 0..2 {
            let tracker = ready("0.1.0", "0.2.0");
            tracker.begin_install().unwrap();
            if failing_step == 1 {
                tracker.begin_installing();
            }
            let state = tracker.fail_install("signature mismatch");
            assert_eq!(state.operation, UpdateOperation::Idle);
            assert_eq!(state.error.as_deref(), Some("signature mismatch"));
            assert_eq!(state.available.as_ref().unwrap().version, "0.2.0");
            let (_, retry) = tracker.begin_install().unwrap();
            assert_eq!(retry.error, None, "a retry clears the old error");
        }
    }

    #[test]
    fn an_installed_update_waits_for_the_restart_and_survives_later_checks() {
        let tracker = ready("0.1.0", "0.2.0");
        tracker.begin_install().unwrap();
        tracker.begin_installing();
        let state = tracker.finish_install(false);
        assert_eq!(
            state.operation,
            UpdateOperation::Installed { staged: false }
        );
        // The running binary is still 0.1.0, so the next check still offers 0.2.0.
        tracker.record_check(Some("0.2.0"), 9);
        tracker.record_check(None, 10);
        let state = tracker.snapshot();
        assert_eq!(
            state.operation,
            UpdateOperation::Installed { staged: false }
        );
        assert_eq!(state.available.unwrap().version, "0.2.0");
    }

    #[test]
    fn a_check_during_a_download_does_not_drop_the_update_being_installed() {
        let tracker = ready("0.1.0", "0.2.0");
        tracker.begin_install().unwrap();
        tracker.record_check(None, 5);
        let state = tracker.snapshot();
        assert_eq!(state.available.unwrap().version, "0.2.0");
        assert!(matches!(
            state.operation,
            UpdateOperation::Downloading { .. }
        ));
    }

    #[test]
    fn a_staged_windows_install_runs_at_quit_and_only_then() {
        let tracker = ready("0.1.0", "0.2.0");
        assert!(!tracker.staged_install_due_at_quit());
        tracker.begin_install().unwrap();
        assert!(!tracker.staged_install_due_at_quit(), "still downloading");
        tracker.begin_installing();
        tracker.finish_install(true);
        assert!(tracker.staged_install_due_at_quit());

        let in_place = ready("0.1.0", "0.2.0");
        in_place.begin_install().unwrap();
        in_place.begin_installing();
        in_place.finish_install(false);
        assert!(
            !in_place.staged_install_due_at_quit(),
            "already replaced on disk"
        );
    }

    #[test]
    fn a_restart_request_is_remembered_until_the_quit_is_confirmed() {
        let tracker = ready("0.1.0", "0.2.0");
        tracker.begin_install().unwrap();
        tracker.begin_installing();
        tracker.finish_install(false);
        assert!(!tracker.take_restart_request());
        tracker.request_restart();
        assert!(tracker.take_restart_request());
        assert!(!tracker.take_restart_request());
    }

    #[test]
    fn only_a_confirmed_update_restart_makes_the_exit_relaunch() {
        let tracker = ready("0.1.0", "0.2.0");
        tracker.begin_install().unwrap();
        tracker.begin_installing();
        tracker.finish_install(true);
        // A plain quit (or "Later"): nothing asked for a restart.
        assert!(!tracker.exit_restarts());
        // "Restart now" but the quit prompt was cancelled, then a plain quit.
        tracker.request_restart();
        tracker.cancel_restart_request();
        assert!(!tracker.exit_restarts());
        // "Restart now" and the quit confirmed: the exit that follows relaunches Oxide.
        tracker.request_restart();
        assert!(tracker.take_restart_request());
        assert!(tracker.exit_restarts());
    }

    #[test]
    fn every_update_error_has_its_own_message() {
        let messages = [
            UpdateError::Busy,
            UpdateError::NothingToInstall,
            UpdateError::WrongLocation,
        ]
        .map(UpdateError::message);
        assert!(messages[2].contains("Applications folder"));
        assert!(
            !messages[2].contains("does not"),
            "a wrong location is not a missing check"
        );
        assert_eq!(
            messages[0],
            "An update check or install is already running."
        );
        assert_ne!(messages[0], messages[1]);
        assert_eq!(UpdateError::Busy.to_string(), messages[0]);
    }

    #[test]
    fn restarting_is_only_possible_after_an_install() {
        let tracker = ready("0.1.0", "0.2.0");
        assert!(!tracker.request_restart());
        tracker.begin_install().unwrap();
        assert!(!tracker.request_restart());
        tracker.begin_installing();
        tracker.finish_install(false);
        assert!(tracker.request_restart());
    }

    #[test]
    fn the_next_check_is_due_an_hour_after_one_that_reached_the_feed() {
        let tracker = tracker("0.1.0", InstallChannel::InApp);
        assert!(tracker.check_due(10_000), "the check at launch");
        tracker.record_check(None, 10_000);
        assert!(!tracker.check_due(10_000));
        assert!(!tracker.check_due(13_599));
        assert!(tracker.check_due(13_600));
        assert!(
            tracker.check_due(96_400),
            "a computer that slept for a day is overdue as soon as it wakes"
        );
    }

    #[test]
    fn a_failed_check_is_tried_again_after_five_minutes() {
        let tracker = tracker("0.1.0", InstallChannel::InApp);
        tracker.record_check(None, 10_000);
        tracker.record_check_failure(13_600);
        assert!(!tracker.check_due(13_899));
        assert!(tracker.check_due(13_900));
    }

    #[test]
    fn a_clock_turned_back_does_not_postpone_the_next_check() {
        let tracker = tracker("0.1.0", InstallChannel::InApp);
        tracker.record_check(None, 10_000);
        assert!(tracker.check_due(9_000));
    }

    #[test]
    fn no_check_is_due_during_another_operation_or_where_oxide_never_checks() {
        let development = tracker("0.1.0", InstallChannel::Development);
        assert!(!development.check_due(10_000));

        let checking = tracker("0.1.0", InstallChannel::InApp);
        checking.begin_check().unwrap();
        assert!(!checking.check_due(10_000));

        let installing = ready("0.1.0", "0.2.0");
        assert!(installing.check_due(100_000));
        installing.begin_install().unwrap();
        assert!(!installing.check_due(100_000), "downloading");
        installing.begin_installing();
        assert!(!installing.check_due(100_000), "installing");
        installing.finish_install(false);
        assert!(!installing.check_due(100_000), "waiting for the restart");
    }

    #[test]
    fn the_state_says_a_restart_is_under_way_until_it_is_cancelled() {
        let tracker = ready("0.1.0", "0.2.0");
        tracker.begin_install().unwrap();
        tracker.begin_installing();
        assert!(!tracker.finish_install(false).restarting);
        tracker.request_restart();
        assert!(tracker.snapshot().restarting);
        tracker.cancel_restart_request();
        assert!(!tracker.snapshot().restarting);
    }

    #[test]
    fn a_duplicate_restart_request_leaves_the_pending_restart_in_place() {
        let tracker = ready("0.1.0", "0.2.0");
        tracker.begin_install().unwrap();
        tracker.begin_installing();
        tracker.finish_install(false);
        assert!(tracker.request_restart());
        assert!(
            !tracker.request_restart(),
            "a duplicate call while the request is in flight must not cancel it"
        );
        assert!(tracker.take_restart_request());
    }

    fn tracker(current: &str, channel: InstallChannel) -> UpdateTracker {
        let tracker = UpdateTracker::new();
        tracker.configure(channel, current);
        tracker
    }

    #[test]
    fn a_newer_version_in_the_feed_becomes_available_with_its_release_page() {
        let tracker = tracker("0.1.0", InstallChannel::InApp);
        let state = tracker.record_check(Some("0.2.0"), 100).unwrap();
        assert_eq!(state.last_checked_at, Some(100));
        assert_eq!(
            state.available,
            Some(AvailableUpdate {
                version: "0.2.0".into(),
            })
        );
        assert_eq!(tracker.snapshot(), state);
    }

    #[test]
    fn the_same_or_an_older_version_offers_nothing() {
        let tracker = tracker("0.2.0", InstallChannel::InApp);
        tracker.record_check(None, 1);
        assert!(
            tracker.record_check(Some("0.2.0"), 2).is_some(),
            "the check time moved"
        );
        assert_eq!(tracker.snapshot().available, None);
        tracker.record_check(Some("0.1.0"), 3);
        assert_eq!(tracker.snapshot().available, None);
    }

    #[test]
    fn a_repeated_check_with_the_same_result_changes_nothing_once_the_time_is_the_same() {
        let tracker = tracker("0.1.0", InstallChannel::InApp);
        assert!(tracker.record_check(Some("0.2.0"), 100).is_some());
        assert!(tracker.record_check(Some("0.2.0"), 100).is_none());
    }

    #[test]
    fn a_check_on_demand_marks_the_state_as_checking_until_it_is_recorded() {
        let tracker = tracker("0.1.0", InstallChannel::InApp);
        let state = tracker.begin_check().unwrap();
        assert!(state.checking);
        let state = tracker.record_check(Some("0.2.0"), 50).unwrap();
        assert!(!state.checking);
        assert_eq!(
            state.last_check,
            Some(LastCheck {
                at: 50,
                succeeded: true
            })
        );
    }

    #[test]
    fn a_failed_check_is_recorded_with_its_time_and_keeps_the_last_answer() {
        let tracker = tracker("0.1.0", InstallChannel::InApp);
        tracker.record_check(Some("0.2.0"), 10);
        tracker.begin_check().unwrap();
        let state = tracker.record_check_failure(20);
        assert!(!state.checking);
        assert_eq!(
            state.last_check,
            Some(LastCheck {
                at: 20,
                succeeded: false
            })
        );
        assert_eq!(state.last_checked_at, Some(10), "the last success stays");
        assert_eq!(state.available.unwrap().version, "0.2.0");
    }

    #[test]
    fn a_check_and_an_install_never_run_together() {
        let tracker = ready("0.1.0", "0.2.0");
        tracker.begin_check().unwrap();
        assert_eq!(tracker.begin_check(), Err(UpdateError::Busy));
        assert_eq!(tracker.begin_install(), Err(UpdateError::Busy));
        tracker.record_check_failure(2);
        tracker.begin_install().unwrap();
        assert_eq!(tracker.begin_check(), Err(UpdateError::Busy));
    }

    #[test]
    fn an_install_outside_applications_learns_of_the_version_but_cannot_install() {
        let tracker = ready("0.1.0", "0.2.0");
        tracker.set_install_location(InstallLocation::MoveToApplications);
        assert_eq!(tracker.begin_install(), Err(UpdateError::WrongLocation));
        assert_eq!(tracker.snapshot().operation, UpdateOperation::Idle);
        assert!(tracker.begin_check().is_ok(), "checking still works");
        tracker.record_check(Some("0.3.0"), 5);
        assert_eq!(tracker.snapshot().available.unwrap().version, "0.3.0");
        tracker.set_install_location(InstallLocation::Allowed);
        assert!(tracker.begin_install().is_ok());
    }

    #[test]
    fn a_development_build_does_not_check_on_demand() {
        let tracker = tracker("0.1.0", InstallChannel::Development);
        assert_eq!(tracker.begin_check(), Err(UpdateError::NothingToInstall));
    }

    #[test]
    fn a_development_build_never_shows_an_update() {
        let tracker = tracker("0.1.0", InstallChannel::Development);
        tracker.record_check(Some("0.2.0"), 1);
        assert_eq!(tracker.snapshot().available, None);
    }

    #[test]
    fn a_package_install_still_learns_of_a_new_version() {
        let tracker = tracker("0.1.0", InstallChannel::Apt);
        tracker.record_check(Some("0.2.0"), 1);
        assert_eq!(
            tracker.snapshot().available.map(|update| update.version),
            Some("0.2.0".into())
        );
    }

    #[test]
    fn stable_feed_includes_github_releases_fallback() {
        assert_eq!(
            feed_endpoints(STABLE_FEED),
            vec![STABLE_FEED, STABLE_FEED_FALLBACK]
        );
        assert_eq!(
            feed_endpoints("http://127.0.0.1:9/latest.json"),
            vec!["http://127.0.0.1:9/latest.json"]
        );
    }
}
