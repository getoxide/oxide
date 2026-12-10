//! Pure-Rust in-app updater (ADR-0021): checks feeds at launch and every 4 hours, verifies
//! downloads with the compiled-in minisign public key, and delegates installation to `oxide-platform`.

use std::collections::BTreeMap;
use std::io::Read as _;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use gpui_kit::{App, AppContext as _, AsyncApp, Context, Entity, Global, Task};
use minisign_verify::{PublicKey, Signature};
use oxide_core::diag::SenderExt as _;
use oxide_core::{BundleKind, Core, DebugOverride, LockExt as _, UpdatePlan, UpdateState, diag};
use oxide_platform::system::DetectedBundle;
use serde::Deserialize;

use crate::bridge::CoreGlobal;

const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(300);
const MAX_UPDATE_BYTES: u64 = 512 * 1024 * 1024;
const UPDATE_PUBKEY_LINE: &str = "RWQ9lYtChIkqaRBQp5Uwv2hUe1hC5/PfKHXb7o4FYMkKtqfhW9KnZpvN";

/// Debug builds only: two environment variables replace the feed address and the install channel
/// (`in-app`, `apt`, `dnf`, `none`). This module does not exist in a release build, and
/// `tests/update_override_is_debug_only.rs` keeps it that way (ADR-0016).
#[cfg(debug_assertions)]
mod debug_override {
    use oxide_core::{DebugOverride, InstallChannel};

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

fn install_location() -> oxide_core::InstallLocation {
    if cfg!(debug_assertions) {
        return oxide_core::InstallLocation::Allowed;
    }
    let Ok(exe) = std::env::current_exe() else {
        return oxide_core::InstallLocation::Allowed;
    };
    let home = if cfg!(windows) {
        std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME"))
    } else {
        std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"))
    }
    .map(std::path::PathBuf::from);
    oxide_core::InstallLocation::detect(bundle_kind(), &exe, home.as_deref())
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

/// Global handle to the [`UpdateModel`] entity and any staged Windows installer.
#[derive(Clone)]
pub struct UpdatesGlobal {
    pub model: Entity<UpdateModel>,
    staged: Arc<Mutex<Option<Vec<u8>>>>,
    feed: String,
    current: String,
}

impl Global for UpdatesGlobal {}

impl UpdatesGlobal {
    pub fn read(cx: &App) -> &Self {
        cx.global::<Self>()
    }
}

/// Reactive update state owned by one entity per application.
pub struct UpdateModel {
    state: UpdateState,
    _poll_task: Option<Task<()>>,
}

impl UpdateModel {
    pub fn state(&self) -> &UpdateState {
        &self.state
    }

    fn set_state(&mut self, next: UpdateState, cx: &mut Context<Self>) {
        self.state = next;
        cx.notify();
    }
}

/// Configures Core's update channel, creates [`UpdatesGlobal`], and starts the 4-hour poll loop.
pub fn init(core: &Arc<Core>, cx: &mut App) {
    let current = env!("CARGO_PKG_VERSION").to_string();
    let plan = semver::Version::parse(&current).ok().map(|version| {
        UpdatePlan::resolve(
            &version,
            bundle_kind(),
            cfg!(debug_assertions),
            &debug_override(),
        )
    });

    if let Some(plan) = &plan {
        core.configure_updates(plan.channel, &current);
        core.set_update_install_location(install_location());
    }

    let feed = plan.as_ref().map_or_else(
        || oxide_core::STABLE_FEED.to_string(),
        |plan| plan.feed.clone(),
    );
    let checks_enabled = plan.as_ref().is_some_and(|p| p.channel.checks());
    let initial_state = core.update_state();
    let staged = Arc::new(Mutex::new(None));

    let model = cx.new(|cx| {
        let poll_task = if checks_enabled {
            let feed = feed.clone();
            let current = current.clone();
            Some(cx.spawn(async move |this, cx: &mut AsyncApp| {
                loop {
                    let core = cx.update(|cx| Arc::clone(&CoreGlobal::read(cx).core));
                    let feed_clone = feed.clone();
                    let current_clone = current.clone();
                    let next_state = cx
                        .background_executor()
                        .spawn(async move {
                            run_check_sync(&core, &feed_clone, &current_clone);
                            core.update_state()
                        })
                        .await;
                    if this
                        .update(cx, |model: &mut UpdateModel, cx| {
                            model.set_state(next_state, cx)
                        })
                        .is_err()
                    {
                        break;
                    }
                    cx.background_executor()
                        .timer(oxide_core::CHECK_INTERVAL)
                        .await;
                }
            }))
        } else {
            None
        };

        UpdateModel {
            state: initial_state,
            _poll_task: poll_task,
        }
    });

    cx.set_global(UpdatesGlobal {
        model,
        staged,
        feed,
        current,
    });
}

/// Debug builds only: the in-process form of the feed override, so UI tests point the updater
/// at a synthetic feed. Like the override, it does not exist in a release build (ADR-0016).
#[cfg(debug_assertions)]
pub fn use_feed(feed: String, cx: &mut App) {
    cx.global_mut::<UpdatesGlobal>().feed = feed;
}

/// Triggers an on-demand update check from Settings.
pub fn check_now(cx: &mut App) {
    let global = UpdatesGlobal::read(cx).clone();
    let core = Arc::clone(&CoreGlobal::read(cx).core);
    let Ok(begin_state) = core.begin_update_check() else {
        return;
    };
    global
        .model
        .update(cx, |model, cx| model.set_state(begin_state, cx));
    global.model.clone().update(cx, |_, cx| {
        cx.spawn(async move |this, cx: &mut AsyncApp| {
            let feed = global.feed.clone();
            let current = global.current.clone();
            let next_state = cx
                .background_executor()
                .spawn(async move {
                    run_check_sync(&core, &feed, &current);
                    core.update_state()
                })
                .await;
            diag::best_effort(
                "update model after check",
                this.update(cx, |model, cx| model.set_state(next_state, cx)),
            );
        })
        .detach();
    });
}

/// Downloads, verifies, and installs (or stages on Windows) the available update.
pub fn install_now(cx: &mut App) {
    let global = UpdatesGlobal::read(cx).clone();
    let core = Arc::clone(&CoreGlobal::read(cx).core);
    let Ok((_, begin_state)) = core.begin_update_install() else {
        return;
    };
    global
        .model
        .update(cx, |model, cx| model.set_state(begin_state, cx));

    let feed = global.feed.clone();
    let current = global.current.clone();
    let staged = Arc::clone(&global.staged);
    let core_after_install = Arc::clone(&core);

    global.model.clone().update(cx, |_, cx| {
        cx.spawn(async move |this, cx: &mut AsyncApp| {
            let (tx, rx) = crossbeam_channel::unbounded::<UpdateState>();
            let bg = cx.background_executor().spawn(async move {
                match run_install_sync(&core, &feed, &current, &staged, |state| {
                    tx.tell(state);
                }) {
                    Ok(is_staged) => core.finish_update_install(is_staged),
                    Err(reason) => core.fail_update_install(&reason),
                }
            });

            let progress_task = cx.spawn(async move |cx: &mut AsyncApp| {
                loop {
                    let mut latest = None;
                    while let Ok(state) = rx.try_recv() {
                        latest = Some(state);
                    }
                    if let Some(state) = latest
                        && this
                            .update(cx, |model: &mut UpdateModel, cx| {
                                model.set_state(state, cx);
                            })
                            .is_err()
                    {
                        break;
                    }
                    cx.background_executor()
                        .timer(Duration::from_millis(50))
                        .await;
                }
            });

            let finished = bg.await;
            drop(progress_task);
            global.model.update(cx, |model: &mut UpdateModel, cx| {
                model.set_state(finished, cx)
            });
            // The update is in: restart by itself, asking first only when quitting would lose
            // unsaved files or running programs.
            cx.update(|cx| restart_with(&core_after_install, cx));
        })
        .detach();
    });
}

/// "Restart to apply": quits through the usual quit flow (which asks about unsaved files and
/// running programs) and reopens Oxide once it is gone.
pub fn restart_to_apply(cx: &mut App) {
    let core = Arc::clone(&CoreGlobal::read(cx).core);
    restart_with(&core, cx);
}

fn restart_with(core: &Core, cx: &mut App) {
    if !core.request_update_restart() {
        return;
    }
    // Not `dispatch_action`: it needs a focused window and drops the quit when Oxide is in the
    // background, which is where it usually is after a long download.
    let shell = cx
        .windows()
        .into_iter()
        .find_map(|window| window.downcast::<crate::workspace::shell::WorkspaceShell>());
    let asked = shell.is_some_and(|shell| {
        shell
            .update(cx, |shell, window, cx| shell.request_quit(window, cx))
            .is_ok()
    });
    if !asked {
        core.cancel_update_restart_request();
    }
}

/// Runs a staged Windows installer on quit after [`Core::quit`] has closed all shells.
pub fn run_staged_install(core: &Core, cx: &App) {
    if !core.staged_update_due_at_quit() {
        return;
    }
    if !cx.has_global::<UpdatesGlobal>() {
        return;
    }
    let staged = UpdatesGlobal::read(cx).staged.lock_recover().take();
    if let Some(payload) = staged {
        let relaunch = core.update_exit_restarts();
        diag::best_effort(
            "staged update install",
            oxide_platform::system::install_update_package(&payload, relaunch),
        );
    }
}

/// Verifies `payload` against `signature_text` using Oxide's compiled-in minisign public key,
/// binding the signed trusted comment to `expected_version`, `current_version` (no downgrade/replay),
/// and `platform_key`.
pub fn verify_update_signature(
    payload: &[u8],
    signature_text: &str,
    current_version: &str,
    expected_version: &str,
    platform_key: &str,
) -> Result<(), String> {
    verify_with_key(
        payload,
        signature_text,
        UPDATE_PUBKEY_LINE,
        current_version,
        expected_version,
        platform_key,
    )
}

fn parse_trusted_comment(comment: &str) -> Result<(&str, &str), String> {
    let mut file = None;
    let mut version = None;
    for part in comment.split('\t') {
        let Some((key, value)) = part.split_once(':') else {
            continue;
        };
        let value = value.trim();
        if value.is_empty() {
            return Err(format!("update signature has empty {key} metadata"));
        }
        if key == "file" {
            if file.is_some() {
                return Err("update signature has duplicate file metadata".to_string());
            }
            file = Some(value);
        } else if key == "version" {
            if version.is_some() {
                return Err("update signature has duplicate version metadata".to_string());
            }
            version = Some(value);
        }
    }
    let file = file.ok_or_else(|| "update signature is missing file metadata".to_string())?;
    let version =
        version.ok_or_else(|| "update signature is missing version metadata".to_string())?;
    Ok((file, version))
}

fn matches_platform_artifact(platform_key: &str, expected_version: &str, file_name: &str) -> bool {
    match platform_key {
        "darwin-aarch64" => {
            file_name == "Oxide.app.tar.gz"
                || file_name == format!("Oxide_{expected_version}_aarch64.app.tar.gz")
        }
        "darwin-x86_64" => {
            file_name == "Oxide-x64.app.tar.gz"
                || file_name == format!("Oxide_{expected_version}_x64.app.tar.gz")
        }
        "windows-x86_64" => {
            file_name == "Oxide-x64.exe"
                || file_name == format!("Oxide_{expected_version}_x64-setup.exe")
        }
        "windows-aarch64" => {
            file_name == "Oxide-arm64.exe"
                || file_name == format!("Oxide_{expected_version}_arm64-setup.exe")
        }
        "linux-x86_64" => {
            file_name == "Oxide-x64.AppImage"
                || file_name == format!("Oxide_{expected_version}_amd64.AppImage")
        }
        "linux-aarch64" => {
            file_name == "Oxide-arm64.AppImage"
                || file_name == format!("Oxide_{expected_version}_arm64.AppImage")
                || file_name == format!("Oxide_{expected_version}_aarch64.AppImage")
        }
        _ => false,
    }
}

fn verify_with_key(
    payload: &[u8],
    signature_text: &str,
    pubkey_b64: &str,
    current_version: &str,
    expected_version: &str,
    platform_key: &str,
) -> Result<(), String> {
    use base64::Engine as _;

    let key = PublicKey::from_base64(pubkey_b64)
        .map_err(|err| format!("invalid update public key: {err}"))?;
    let trimmed = signature_text.trim();
    let decoded_sig;
    let raw_sig = if trimmed.starts_with("untrusted comment:") {
        trimmed
    } else {
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(trimmed)
            .map_err(|err| format!("invalid update signature: {err}"))?;
        decoded_sig =
            String::from_utf8(bytes).map_err(|err| format!("invalid update signature: {err}"))?;
        &decoded_sig
    };
    let sig =
        Signature::decode(raw_sig).map_err(|err| format!("invalid update signature: {err}"))?;
    key.verify(payload, &sig, false)
        .map_err(|err| format!("update signature verification failed: {err}"))?;

    let (signed_file, signed_version) = parse_trusted_comment(sig.trusted_comment())?;
    if signed_version != expected_version {
        return Err(format!(
            "update signature version {signed_version} does not match manifest version {expected_version}"
        ));
    }
    if !oxide_core::is_newer(current_version, signed_version) {
        return Err(format!(
            "update signature version {signed_version} is not newer than {current_version}"
        ));
    }
    if !matches_platform_artifact(platform_key, expected_version, signed_file) {
        return Err(format!(
            "update signature artifact {signed_file} does not match platform {platform_key}"
        ));
    }
    Ok(())
}

fn resolve_feed_url(feed: &str) -> Result<String, String> {
    if feed == oxide_core::PRERELEASE_FEED {
        return oxide_core::resolve_prerelease_feed_url();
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
    for endpoint in oxide_core::feed_endpoints(&resolved) {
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

fn run_check_sync(core: &Core, feed: &str, current: &str) {
    match fetch_manifest(feed, current) {
        Ok(manifest) => {
            let offered =
                oxide_core::is_newer(current, &manifest.version).then_some(manifest.version);
            let _state = core.record_update_check(offered.as_deref(), unix_now());
        }
        Err(reason) => {
            diag::best_effort("update check", Err::<(), _>(reason));
            let _state = core.record_update_check_failure(unix_now());
        }
    }
}

fn run_install_sync(
    core: &Core,
    feed: &str,
    current: &str,
    staged: &Mutex<Option<Vec<u8>>>,
    mut on_progress: impl FnMut(UpdateState),
) -> Result<bool, String> {
    let manifest = fetch_manifest(feed, current)?;
    if !oxide_core::is_newer(current, &manifest.version) {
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

    verify_update_signature(&payload, &target.signature, current, &manifest.version, key)?;

    if let Some(state) = core.begin_update_installing() {
        on_progress(state);
    }

    if cfg!(windows) {
        *staged.lock_recover() = Some(payload);
        return Ok(true);
    }

    oxide_platform::system::install_update_package(&payload, false)
        .map_err(|err| err.to_string())?;
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_invalid_minisign_signature() {
        let err = verify_update_signature(
            b"payload",
            "invalid signature",
            "1.0.0",
            "1.0.1",
            "linux-x86_64",
        )
        .expect_err("must reject invalid signature");
        assert!(err.contains("signature"));
    }

    #[test]
    fn resolves_platform_feed_key() {
        assert!(!platform_feed_key().is_empty());
    }

    #[test]
    fn verifies_node_signed_base64_minisign_signature() {
        // Generated by `tools/ci/minisign.mjs` (`generateMinisignKeypair` + `signUpdaterPackage`).
        // Trusted comment: timestamp:1733184000\tfile:Oxide-x64.exe\tversion:1.0.2
        let pubkey_line = "RWSxY/hFKYH0F5yEfouUAePjneTeEbluK/j5xBnlYSFpF2SWF4zHISlG";
        let sig_b64 = "dW50cnVzdGVkIGNvbW1lbnQ6IHNpZ25hdHVyZSBmcm9tIG94aWRlIHNlY3JldCBrZXkKUlVTeFkvaEZLWUgwRnc0cHFoN2o2ZjYvZXJxWjlBN3lrTUNqU2RLYTAvcTd1a2hmNjhzZ1lkUU1UUVd6SHp6dGVrSGNvUGhtL3ZBbXBPN0o1RzcwVW9HTSs1NU0xKzJjOUE4PQp0cnVzdGVkIGNvbW1lbnQ6IHRpbWVzdGFtcDoxNzMzMTg0MDAwCWZpbGU6T3hpZGUteDY0LmV4ZQl2ZXJzaW9uOjEuMC4yCjFKb1dSRktwVXZCWmJMdmVTZHAzVWJKVXlBUm9rbkRTbzdJNVZyN3lZRXdDT0FRQlkrbnBidVUyMHJkRTZhdmRqVFNXcjY1c3JwRXE3K2VhY001VUFBPT0K";
        let payload = b"oxide updater roundtrip payload\n";

        verify_with_key(
            payload,
            sig_b64,
            pubkey_line,
            "1.0.1",
            "1.0.2",
            "windows-x86_64",
        )
        .expect("Node-signed base64 minisign signature must verify");
        verify_with_key(
            b"tampered payload\n",
            sig_b64,
            pubkey_line,
            "1.0.1",
            "1.0.2",
            "windows-x86_64",
        )
        .expect_err("tampered payload must be rejected");
        verify_with_key(
            payload,
            sig_b64,
            pubkey_line,
            "1.0.1",
            "2.0.0",
            "windows-x86_64",
        )
        .expect_err("manifest/signature version mismatch must be rejected");
        verify_with_key(
            payload,
            sig_b64,
            pubkey_line,
            "1.0.2",
            "1.0.2",
            "windows-x86_64",
        )
        .expect_err("same-version replay must be rejected");
        verify_with_key(
            payload,
            sig_b64,
            pubkey_line,
            "1.0.3",
            "1.0.2",
            "windows-x86_64",
        )
        .expect_err("downgrade must be rejected");
        for wrong_platform in ["linux-x86_64", "windows-aarch64", "darwin-aarch64"] {
            verify_with_key(
                payload,
                sig_b64,
                pubkey_line,
                "1.0.1",
                "1.0.2",
                wrong_platform,
            )
            .expect_err("platform artifact mismatch must be rejected");
        }
    }

    #[test]
    fn parses_trusted_comment_and_rejects_malformed_metadata() {
        assert_eq!(
            parse_trusted_comment("timestamp:1733184000\tfile:Oxide-x64.exe\tversion:1.0.2")
                .unwrap(),
            ("Oxide-x64.exe", "1.0.2")
        );
        assert!(parse_trusted_comment("timestamp:1733184000\tversion:1.0.2").is_err());
        assert!(parse_trusted_comment("timestamp:1733184000\tfile:Oxide-x64.exe").is_err());
        assert!(parse_trusted_comment("file:\tversion:1.0.2").is_err());
        assert!(parse_trusted_comment("file:a\tfile:b\tversion:1.0.2").is_err());
        assert!(parse_trusted_comment("file:a\tversion:1.0.2\tversion:1.0.3").is_err());
    }

    #[test]
    fn matches_shipped_platform_artifacts_and_rejects_swaps() {
        assert!(matches_platform_artifact(
            "darwin-aarch64",
            "1.2.3",
            "Oxide.app.tar.gz"
        ));
        assert!(matches_platform_artifact(
            "windows-x86_64",
            "1.2.3",
            "Oxide_1.2.3_x64-setup.exe"
        ));
        assert!(matches_platform_artifact(
            "windows-aarch64",
            "1.2.3",
            "Oxide_1.2.3_arm64-setup.exe"
        ));
        assert!(matches_platform_artifact(
            "linux-x86_64",
            "1.2.3",
            "Oxide_1.2.3_amd64.AppImage"
        ));
        assert!(matches_platform_artifact(
            "linux-aarch64",
            "1.2.3",
            "Oxide_1.2.3_arm64.AppImage"
        ));
        assert!(!matches_platform_artifact(
            "linux-x86_64",
            "1.2.3",
            "Oxide_1.2.3_arm64.AppImage"
        ));
        assert!(!matches_platform_artifact(
            "windows-x86_64",
            "1.2.3",
            "Oxide.app.tar.gz"
        ));
    }
}
