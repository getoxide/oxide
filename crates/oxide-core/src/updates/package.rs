//! The update feed and package: which override a debug build takes, how this install was packaged,
//! fetching the feed, downloading the package for this platform and installing it (ADR-0021).
//! Everything here blocks, so the App shell calls it off the UI thread.

use std::collections::BTreeMap;
use std::io::Read as _;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use super::signature::verify_update_signature;
use super::{
    BundleKind, DebugOverride, InstallLocation, PRERELEASE_FEED, UpdatePlan, UpdateState,
    feed_endpoints, is_newer, resolve_prerelease_feed_url,
};
use crate::{Core, diag};
use oxide_platform::system::DetectedBundle;
use semver::Version;
use serde::Deserialize;

const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(300);
const MAX_UPDATE_BYTES: u64 = 512 * 1024 * 1024;

/// Debug builds only: two environment variables replace the feed address and the install channel
/// (`in-app`, `apt`, `dnf`, `none`). This module does not exist in a release build, and
/// `tests/update_override_is_debug_only.rs` keeps it that way (ADR-0016).
#[cfg(debug_assertions)]
mod debug_override {
    use super::super::{DebugOverride, InstallChannel};

    pub(super) fn read() -> DebugOverride {
        DebugOverride {
            feed: std::env::var("OXIDE_UPDATE_FEED")
                .ok()
                .filter(|value| !value.is_empty()),
            channel: std::env::var("OXIDE_UPDATE_CHANNEL")
                .ok()
                .and_then(|name| InstallChannel::parse_override(&name)),
        }
    }
}

#[cfg(debug_assertions)]
fn debug_override() -> DebugOverride {
    debug_override::read()
}

#[cfg(not(debug_assertions))]
fn debug_override() -> DebugOverride {
    DebugOverride::default()
}

fn bundle_kind() -> Option<BundleKind> {
    oxide_platform::system::detected_bundle_kind().map(|kind| match kind {
        DetectedBundle::App => BundleKind::App,
        DetectedBundle::Nsis => BundleKind::Nsis,
        DetectedBundle::AppImage => BundleKind::AppImage,
        DetectedBundle::Deb => BundleKind::Deb,
        DetectedBundle::Rpm => BundleKind::Rpm,
    })
}

fn install_location() -> InstallLocation {
    if cfg!(debug_assertions) {
        return InstallLocation::Allowed;
    }
    let Ok(exe) = std::env::current_exe() else {
        return InstallLocation::Allowed;
    };
    let home = if cfg!(windows) {
        std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME"))
    } else {
        std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"))
    }
    .map(std::path::PathBuf::from);
    InstallLocation::detect(bundle_kind(), &exe, home.as_deref())
}

fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|elapsed| i64::try_from(elapsed.as_secs()).ok())
        .unwrap_or_default()
}

fn platform_feed_key() -> &'static str {
    if cfg!(target_os = "macos") {
        if cfg!(target_arch = "aarch64") {
            "darwin-aarch64"
        } else {
            "darwin-x86_64"
        }
    } else if cfg!(windows) {
        if cfg!(target_arch = "aarch64") {
            "windows-aarch64"
        } else {
            "windows-x86_64"
        }
    } else if cfg!(target_arch = "aarch64") {
        "linux-aarch64"
    } else {
        "linux-x86_64"
    }
}

#[derive(Debug, Clone, Deserialize)]
struct FeedManifest {
    version: String,
    #[serde(default)]
    platforms: BTreeMap<String, FeedPlatform>,
}

#[derive(Debug, Clone, Deserialize)]
struct FeedPlatform {
    url: String,
    signature: String,
}

fn resolve_feed_url(feed: &str) -> Result<String, String> {
    if feed == PRERELEASE_FEED {
        return resolve_prerelease_feed_url();
    }
    Ok(feed.to_string())
}

fn fetch_manifest(feed: &str, current: &str) -> Result<FeedManifest, String> {
    let resolved = resolve_feed_url(feed)?;
    let client = reqwest::blocking::Client::builder()
        .https_only(!cfg!(debug_assertions))
        .timeout(REQUEST_TIMEOUT)
        .user_agent(format!("Oxide/{current}"))
        .build()
        .map_err(|err| err.to_string())?;
    let mut last_error = None;
    for endpoint in feed_endpoints(&resolved) {
        match client.get(endpoint).send() {
            Ok(resp) if resp.status().is_success() => {
                return resp
                    .json::<FeedManifest>()
                    .map_err(|err| format!("invalid update manifest: {err}"));
            }
            Ok(resp) => {
                last_error = Some(format!("HTTP {} from update feed", resp.status()));
            }
            Err(err) => {
                last_error = Some(err.to_string());
            }
        }
    }
    Err(last_error.unwrap_or_else(|| "could not reach update feed".to_string()))
}

impl Core {
    /// Works out how this install updates (ADR-0021) and which feed it reads, for the running
    /// `current_version`. A version that does not parse leaves updates off.
    pub fn init_updates(&self, current_version: &str) {
        let plan = Version::parse(current_version).ok().map(|version| {
            UpdatePlan::resolve(
                &version,
                bundle_kind(),
                cfg!(debug_assertions),
                &debug_override(),
            )
        });
        if let Some(plan) = &plan {
            self.apply_update_plan(plan, current_version);
        }
    }

    fn apply_update_plan(&self, plan: &UpdatePlan, current_version: &str) {
        self.configure_updates(plan.channel, current_version);
        self.set_update_install_location(install_location());
        self.updates.set_feed(&plan.feed);
    }

    /// Whether the periodic check should run now: an hour after the last check that reached the
    /// feed, five minutes after one that did not, never during an install.
    pub fn update_check_due(&self) -> bool {
        self.updates.check_due(unix_now())
    }

    /// Asks the feed for a newer version and records the answer, or the failure. Every outcome goes
    /// to the log, so a report of a missing update shows when Oxide last asked.
    pub fn check_for_updates(&self) -> UpdateState {
        let current = self.update_state().current_version;
        match fetch_manifest(&self.updates.feed(), &current) {
            Ok(manifest) => {
                let offered = is_newer(&current, &manifest.version).then_some(manifest.version);
                oxide_platform::log::info(
                    "updates",
                    &match &offered {
                        Some(version) => format!("check: {version} is available"),
                        None => "check: up to date".to_string(),
                    },
                );
                let _state = self.record_update_check(offered.as_deref(), unix_now());
            }
            Err(reason) => {
                diag::best_effort("update check", Err::<(), _>(reason));
                let _state = self.record_update_check_failure(unix_now());
            }
        }
        self.update_state()
    }

    /// Downloads, verifies and installs (or stages on Windows) the update whose install
    /// [`Core::begin_update_install`] started. Returns the state it ended in.
    pub fn install_update(&self, mut on_progress: impl FnMut(UpdateState)) -> UpdateState {
        match run_install(self, &mut on_progress) {
            Ok(is_staged) => self.finish_update_install(is_staged),
            Err(reason) => self.fail_update_install(&reason),
        }
    }

    /// Runs a staged Windows installer on quit after [`Core::quit`] has closed all shells.
    pub fn run_staged_update_install(&self) {
        if !self.staged_update_due_at_quit() {
            return;
        }
        let staged = self.updates.take_staged();
        if let Some(payload) = staged {
            let relaunch = self.update_exit_restarts();
            diag::best_effort(
                "staged update install",
                oxide_platform::system::install_update_package(&payload, relaunch),
            );
        }
    }
}

fn run_install(core: &Core, on_progress: &mut impl FnMut(UpdateState)) -> Result<bool, String> {
    let current = core.update_state().current_version;
    let payload = download_update(
        core,
        &core.updates.feed(),
        &current,
        verify_update_signature,
        on_progress,
    )?;

    if let Some(state) = core.begin_update_installing() {
        on_progress(state);
    }

    if cfg!(windows) {
        core.updates.stage(payload);
        return Ok(true);
    }

    oxide_platform::system::install_update_package(&payload, false)
        .map_err(|err| err.to_string())?;
    Ok(false)
}

/// The package the feed offers this platform, downloaded within the limits. The bytes are returned
/// only after `verify` accepted them.
fn download_update(
    core: &Core,
    feed: &str,
    current: &str,
    verify: impl Fn(&[u8], &str, &str, &str, &str) -> Result<(), String>,
    on_progress: &mut impl FnMut(UpdateState),
) -> Result<Vec<u8>, String> {
    let manifest = fetch_manifest(feed, current)?;
    if !is_newer(current, &manifest.version) {
        return Err("The update is no longer available.".to_string());
    }
    let key = platform_feed_key();
    let target = manifest
        .platforms
        .get(key)
        .ok_or_else(|| format!("No update package for platform {key}."))?;

    let client = reqwest::blocking::Client::builder()
        .https_only(!cfg!(debug_assertions))
        .timeout(DOWNLOAD_TIMEOUT)
        .user_agent(format!("Oxide/{current}"))
        .build()
        .map_err(|err| err.to_string())?;
    let mut response = client
        .get(&target.url)
        .send()
        .map_err(|err| err.to_string())?;
    if !response.status().is_success() {
        return Err(format!("Download failed with HTTP {}", response.status()));
    }
    let total = response.content_length();
    if let Some(len) = total
        && len > MAX_UPDATE_BYTES
    {
        return Err("Update package exceeds maximum allowed size.".to_string());
    }

    let mut payload = Vec::new();
    let mut buf = [0u8; 32 * 1024];
    let mut downloaded: u64 = 0;
    let mut last_step = 0u64;
    loop {
        let read = response.read(&mut buf).map_err(|err| err.to_string())?;
        if read == 0 {
            break;
        }
        downloaded = downloaded.saturating_add(read as u64);
        if downloaded > MAX_UPDATE_BYTES {
            return Err("Update package exceeds maximum allowed size.".to_string());
        }
        payload.extend_from_slice(&buf[..read]);
        let step = total.map_or(downloaded / (256 * 1024), |size| {
            downloaded * 100 / size.max(1)
        });
        if step != last_step
            && let Some(state) = core.record_update_progress(downloaded, total)
        {
            last_step = step;
            on_progress(state);
        }
    }

    verify(&payload, &target.signature, current, &manifest.version, key)?;

    Ok(payload)
}

#[cfg(any(test, feature = "test-support"))]
impl Core {
    /// An in-app install that reads `feed` and last reached it `ago`, for tests of the schedule.
    pub fn set_last_update_check_for_test(&self, feed: &str, ago: Duration) {
        self.configure_updates(super::InstallChannel::InApp, "1.0.0");
        self.updates.set_feed(feed);
        let ago = i64::try_from(ago.as_secs()).unwrap_or(i64::MAX);
        let _state = self.record_update_check(None, unix_now() - ago);
    }
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead as _, BufReader, Write as _};
    use std::net::TcpListener;

    use super::super::signature::verify_with_key;
    use super::*;
    use crate::{InstallChannel, UpdateOperation};

    const PAYLOAD: &[u8] = b"oxide updater roundtrip payload\n";
    /// A throwaway key from `tools/ci/minisign.mjs`, which also signed [`PAYLOAD`] as version 1.0.2
    /// once per platform artifact name.
    const TEST_KEY: &str = "RWSJQubQwi+gjWPsOiRd7E7sU9fEiIDaBozqj1ejDlsbGc5WftQhIWUX";

    fn test_signature() -> &'static str {
        match platform_feed_key() {
            "darwin-aarch64" => {
                "dW50cnVzdGVkIGNvbW1lbnQ6IHNpZ25hdHVyZSBmcm9tIG94aWRlIHNlY3JldCBrZXkKUlVTSlF1YlF3aStnalM1NHErOVdoQVNxNmJGWEExNzJXZUdEOENEcHhvQUJkUnR5Nk5rNndJQkRLT3QrU2FlR3hkNjBtK2Y3aXF3UlhqVWFva2RJTVQvSGFYSXd3UUFaM0FvPQp0cnVzdGVkIGNvbW1lbnQ6IHRpbWVzdGFtcDoxNzMzMTg0MDAwCWZpbGU6T3hpZGUuYXBwLnRhci5negl2ZXJzaW9uOjEuMC4yCm5hWGRvNCtZbkd1akdUc1FiQVBuN2ZPeDlORG1JdWthZ3BQY3FtNGtpdWswbHh6endzOFpxOGppcFZ3Ukc0MUJHRmV2WmZ4bXlMWkFhNUc4b280Y0FRPT0K"
            }
            "darwin-x86_64" => {
                "dW50cnVzdGVkIGNvbW1lbnQ6IHNpZ25hdHVyZSBmcm9tIG94aWRlIHNlY3JldCBrZXkKUlVTSlF1YlF3aStnalM1NHErOVdoQVNxNmJGWEExNzJXZUdEOENEcHhvQUJkUnR5Nk5rNndJQkRLT3QrU2FlR3hkNjBtK2Y3aXF3UlhqVWFva2RJTVQvSGFYSXd3UUFaM0FvPQp0cnVzdGVkIGNvbW1lbnQ6IHRpbWVzdGFtcDoxNzMzMTg0MDAwCWZpbGU6T3hpZGUteDY0LmFwcC50YXIuZ3oJdmVyc2lvbjoxLjAuMgpZcG4wRlBsdTNTV214VFo3eS9qNnJlcndDcVFmMmtDUzVzVW14ZkpoS1Fhd3FUL0F4SFZreHpZUVlFTlZnZjVibEhUWVdESDg0MmpZUnpjTVhwQmlCdz09Cg=="
            }
            "windows-x86_64" => {
                "dW50cnVzdGVkIGNvbW1lbnQ6IHNpZ25hdHVyZSBmcm9tIG94aWRlIHNlY3JldCBrZXkKUlVTSlF1YlF3aStnalM1NHErOVdoQVNxNmJGWEExNzJXZUdEOENEcHhvQUJkUnR5Nk5rNndJQkRLT3QrU2FlR3hkNjBtK2Y3aXF3UlhqVWFva2RJTVQvSGFYSXd3UUFaM0FvPQp0cnVzdGVkIGNvbW1lbnQ6IHRpbWVzdGFtcDoxNzMzMTg0MDAwCWZpbGU6T3hpZGUteDY0LmV4ZQl2ZXJzaW9uOjEuMC4yCmFFUG42TXNraGZGVzBnYjR3VkZjV1FsbmdkQkluQm9hMXd1Qzc2czJMcVRGcHhZc3A3OXJBSzVpcStoUXJwalYvMnhnUWpha1MxRVZZWGcrbnZzWkRRPT0K"
            }
            "windows-aarch64" => {
                "dW50cnVzdGVkIGNvbW1lbnQ6IHNpZ25hdHVyZSBmcm9tIG94aWRlIHNlY3JldCBrZXkKUlVTSlF1YlF3aStnalM1NHErOVdoQVNxNmJGWEExNzJXZUdEOENEcHhvQUJkUnR5Nk5rNndJQkRLT3QrU2FlR3hkNjBtK2Y3aXF3UlhqVWFva2RJTVQvSGFYSXd3UUFaM0FvPQp0cnVzdGVkIGNvbW1lbnQ6IHRpbWVzdGFtcDoxNzMzMTg0MDAwCWZpbGU6T3hpZGUtYXJtNjQuZXhlCXZlcnNpb246MS4wLjIKSHltekdnMW1XT0dWNFVVSEpmaXlXREFSVTJvM1FkN0lOTkEvQSttMzlkOVFvMklPTkN3dlh0WWx5NS9XeFhhWHdWOE1DQmRaN1JFYndMSVpLci9kQkE9PQo="
            }
            "linux-x86_64" => {
                "dW50cnVzdGVkIGNvbW1lbnQ6IHNpZ25hdHVyZSBmcm9tIG94aWRlIHNlY3JldCBrZXkKUlVTSlF1YlF3aStnalM1NHErOVdoQVNxNmJGWEExNzJXZUdEOENEcHhvQUJkUnR5Nk5rNndJQkRLT3QrU2FlR3hkNjBtK2Y3aXF3UlhqVWFva2RJTVQvSGFYSXd3UUFaM0FvPQp0cnVzdGVkIGNvbW1lbnQ6IHRpbWVzdGFtcDoxNzMzMTg0MDAwCWZpbGU6T3hpZGUteDY0LkFwcEltYWdlCXZlcnNpb246MS4wLjIKSFFrTFpnZ3liWHo0QnJ5bC9rK1IzS0dUTWtiazYydmFQNFloRVhJRnRIVFJVQ2tGMTBnOGtKemVrRUU2ajMxdjZDL0lJNVRHZEtRd3Q2cGd2YndiQ2c9PQo="
            }
            "linux-aarch64" => {
                "dW50cnVzdGVkIGNvbW1lbnQ6IHNpZ25hdHVyZSBmcm9tIG94aWRlIHNlY3JldCBrZXkKUlVTSlF1YlF3aStnalM1NHErOVdoQVNxNmJGWEExNzJXZUdEOENEcHhvQUJkUnR5Nk5rNndJQkRLT3QrU2FlR3hkNjBtK2Y3aXF3UlhqVWFva2RJTVQvSGFYSXd3UUFaM0FvPQp0cnVzdGVkIGNvbW1lbnQ6IHRpbWVzdGFtcDoxNzMzMTg0MDAwCWZpbGU6T3hpZGUtYXJtNjQuQXBwSW1hZ2UJdmVyc2lvbjoxLjAuMgpLZ2t5YlpDV3FVM1hUR0lNQTkvTlBMNnMwMWZnN1RoWUpSUDF2Qk5KMCtaR1VrQ1FzR2dPemVEU1pMRG1nQ1dnL2lQWWFiemRNYm1MWHNqWmxHejRDZz09Cg=="
            }
            other => panic!("no fixture for {other}"),
        }
    }

    fn verify_with_test_key(
        payload: &[u8],
        signature_text: &str,
        current_version: &str,
        expected_version: &str,
        platform_key: &str,
    ) -> Result<(), String> {
        verify_with_key(
            payload,
            signature_text,
            TEST_KEY,
            current_version,
            expected_version,
            platform_key,
        )
    }

    /// A feed on 127.0.0.1 offering version 1.0.2, with its package at `/package` behind a
    /// `Content-Length` of `declared` bytes. Returns the feed's address.
    fn serve(package: &'static [u8], declared: u64) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let manifest = serde_json::json!({
            "version": "1.0.2",
            "platforms": {
                platform_feed_key(): {
                    "url": format!("{base}/package"),
                    "signature": test_signature(),
                }
            }
        })
        .to_string();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let mut lines = BufReader::new(&stream).lines();
                let request = lines.next().unwrap().unwrap();
                while !lines.next().unwrap().unwrap().is_empty() {}
                let (status, body, length) = match request.split(' ').nth(1).unwrap() {
                    "/latest.json" => ("200 OK", manifest.as_bytes(), manifest.len() as u64),
                    "/package" => ("200 OK", package, declared),
                    _ => ("404 Not Found", &b""[..], 0),
                };
                let head = format!(
                    "HTTP/1.1 {status}\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n"
                );
                // The client hangs up early when it refuses the package.
                diag::best_effort(
                    "test feed",
                    stream
                        .write_all(head.as_bytes())
                        .and_then(|()| stream.write_all(body)),
                );
            }
        });
        format!("{base}/latest.json")
    }

    /// Core of an in-app install of 1.0.1 that reads `feed`.
    fn install_reading(home: &tempfile::TempDir, feed: String) -> Core {
        let core = Core::open(home.path()).unwrap();
        core.apply_update_plan(
            &UpdatePlan {
                channel: InstallChannel::InApp,
                feed,
            },
            "1.0.1",
        );
        core
    }

    #[test]
    fn resolves_platform_feed_key() {
        assert!(!platform_feed_key().is_empty());
    }

    #[test]
    fn a_check_offers_the_newer_version_the_feed_names() {
        let home = tempfile::tempdir().unwrap();
        let core = install_reading(&home, serve(PAYLOAD, PAYLOAD.len() as u64));

        core.begin_update_check().unwrap();
        let state = core.check_for_updates();

        assert_eq!(state.available.unwrap().version, "1.0.2");
        assert!(state.last_check.unwrap().succeeded);
        assert!(!state.checking);
    }

    #[test]
    fn a_check_of_a_feed_that_answers_an_error_is_recorded_as_failed() {
        let home = tempfile::tempdir().unwrap();
        let feed = serve(PAYLOAD, PAYLOAD.len() as u64).replace("latest.json", "missing.json");
        let core = install_reading(&home, feed);

        let state = core.check_for_updates();

        assert!(!state.last_check.unwrap().succeeded);
        assert_eq!(state.available, None);
    }

    #[test]
    fn a_download_signed_by_the_expected_key_is_verified_and_reports_progress() {
        let home = tempfile::tempdir().unwrap();
        let feed = serve(PAYLOAD, PAYLOAD.len() as u64);
        let core = install_reading(&home, feed.clone());
        core.check_for_updates();
        core.begin_update_install().unwrap();
        let mut progress = Vec::new();

        let payload = download_update(&core, &feed, "1.0.1", verify_with_test_key, &mut |state| {
            progress.push(state.operation);
        })
        .unwrap();

        assert_eq!(payload, PAYLOAD);
        assert_eq!(
            progress.last(),
            Some(&UpdateOperation::Downloading {
                downloaded: PAYLOAD.len() as u64,
                total: Some(PAYLOAD.len() as u64),
            })
        );
    }

    #[test]
    fn a_tampered_download_is_refused() {
        let home = tempfile::tempdir().unwrap();
        let tampered: &'static [u8] = "oxide updater roundtrip PAYLOAD\n".as_bytes();
        let feed = serve(tampered, tampered.len() as u64);
        let core = install_reading(&home, feed.clone());

        let refusal =
            download_update(&core, &feed, "1.0.1", verify_with_test_key, &mut |_| {}).unwrap_err();

        assert!(
            refusal.contains("update signature verification failed"),
            "{refusal}"
        );
    }

    /// Through Core's own operation, so against the compiled-in key: a package another key signed
    /// is never installed or staged.
    #[test]
    fn an_install_refuses_a_package_the_compiled_in_key_did_not_sign() {
        let home = tempfile::tempdir().unwrap();
        let core = install_reading(&home, serve(PAYLOAD, PAYLOAD.len() as u64));
        core.check_for_updates();
        core.begin_update_install().unwrap();
        let mut progress = Vec::new();

        let state = core.install_update(|state| progress.push(state.operation));

        assert!(state.error.unwrap().contains("signature"));
        assert_eq!(state.operation, UpdateOperation::Idle);
        assert_eq!(state.available.unwrap().version, "1.0.2");
        assert!(!progress.contains(&UpdateOperation::Installing));
        assert!(!core.request_update_restart());
    }

    #[test]
    fn a_package_that_declares_more_than_the_size_limit_is_refused() {
        let home = tempfile::tempdir().unwrap();
        let feed = serve(PAYLOAD, 512 * 1024 * 1024 + 1);
        let core = install_reading(&home, feed.clone());

        let refusal =
            download_update(&core, &feed, "1.0.1", verify_with_test_key, &mut |_| {}).unwrap_err();

        assert_eq!(refusal, "Update package exceeds maximum allowed size.");
    }
}
