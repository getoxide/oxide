//! Pure-Rust in-app updater (ADR-0021): checks feeds at launch and every 4 hours, verifies
//! downloads with the compiled-in minisign public key, and delegates installation to `oxide-platform`.

use std::collections::BTreeMap;
use std::io::Read as _;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use gpui_kit::{App, AppContext as _, AsyncApp, Context, Entity, Global, Task};
use oxide_core::diag::SenderExt as _;
use oxide_core::{
    BundleKind, Core, DebugOverride, LockExt as _, UpdatePlan, UpdateState, diag,
    verify_update_signature,
};
use oxide_platform::system::DetectedBundle;
use serde::Deserialize;

use crate::bridge::CoreGlobal;

const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(300);
const MAX_UPDATE_BYTES: u64 = 512 * 1024 * 1024;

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

fn restart_with(core: &Arc<Core>, cx: &mut App) {
    if !core.request_update_restart() {
        return;
    }
    let core = Arc::clone(core);
    // Defer past the caller's synchronous `Window` / `WorkspaceShell` borrow (e.g. titlebar or
    // settings `on_click`), otherwise `shell.update` fails re-entrantly and silently cancels.
    cx.defer(move |cx| {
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
    });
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
    fn resolves_platform_feed_key() {
        assert!(!platform_feed_key().is_empty());
    }
}
