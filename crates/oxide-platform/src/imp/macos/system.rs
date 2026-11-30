//! Native system integration on macOS: `open` and the Dock icon.

use crate::diag;
use crate::system::DetectedBundle;
use std::io::Write as _;
use std::path::Path;

fn current_app_bundle() -> Option<std::path::PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let macos_dir = exe.parent()?;
    if macos_dir.file_name()?.to_str()? != "MacOS" {
        return None;
    }
    let contents_dir = macos_dir.parent()?;
    if contents_dir.file_name()?.to_str()? != "Contents" {
        return None;
    }
    let app_dir = contents_dir.parent()?;
    (app_dir.extension().and_then(|ext| ext.to_str()) == Some("app")).then(|| app_dir.to_path_buf())
}

pub fn detected_bundle_kind() -> Option<DetectedBundle> {
    current_app_bundle().map(|_| DetectedBundle::App)
}

pub fn install_update_package(payload: &[u8], relaunch: bool) -> std::io::Result<()> {
    let app_bundle = current_app_bundle().ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "current binary is not running from an .app bundle",
        )
    })?;
    let parent = app_bundle.parent().ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "application bundle has no parent directory",
        )
    })?;
    let staging = tempfile::Builder::new()
        .prefix(".oxide-update-")
        .tempdir_in(parent)?;
    let archive_path = staging.path().join("update.app.tar.gz");
    {
        let mut file = crate::fs::create_private_file(&archive_path)?;
        file.write_all(payload)?;
        file.sync_all()?;
    }
    let extract_dir = staging.path().join("extract");
    crate::fs::create_private_dir_all(&extract_dir)?;
    let status = crate::command::os_command("tar")
        .arg("-xzf")
        .arg(&archive_path)
        .arg("-C")
        .arg(&extract_dir)
        .status()?;
    if !status.success() {
        return Err(std::io::Error::other(format!(
            "tar failed with status {status}"
        )));
    }
    let new_bundle = std::fs::read_dir(&extract_dir)?
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .find(|path| path.extension().and_then(|ext| ext.to_str()) == Some("app"))
        .ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "update archive did not contain an .app bundle",
            )
        })?;
    let backup = staging.path().join("previous.app");
    std::fs::rename(&app_bundle, &backup)?;
    if let Err(err) = std::fs::rename(&new_bundle, &app_bundle) {
        diag::best_effort(
            "restore previous app",
            std::fs::rename(&backup, &app_bundle),
        );
        return Err(err);
    }
    if relaunch {
        let _child = crate::command::os_command("open")
            .arg("-n")
            .arg(&app_bundle)
            .spawn()?;
    }
    Ok(())
}

pub fn relaunch_current_app() -> std::io::Result<()> {
    if let Some(bundle) = current_app_bundle() {
        let _child = crate::command::os_command("open")
            .arg("-n")
            .arg(bundle)
            .spawn()?;
        return Ok(());
    }
    let exe = std::env::current_exe()?;
    let _child = crate::command::resolved_command(exe).spawn()?;
    Ok(())
}

/// `open`.
pub fn open_url(url: &str) {
    diag::best_effort("open", crate::command::os_command("open").arg(url).spawn());
}

/// Shows `path` selected in Finder.
pub fn reveal_in_file_manager(path: &Path) {
    diag::best_effort(
        "open",
        crate::command::os_command("open")
            .arg("-R")
            .arg(path)
            .spawn(),
    );
}

/// Shows the "Oxide Dev" icon in the Dock. `tauri dev` runs a bare binary with no bundle, so
/// macOS would otherwise show a generic icon and the dev build could not be told from a release.
pub fn set_dev_dock_icon(png: &[u8]) {
    use objc2::AllocAnyThread;
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSApplication, NSImage};
    use objc2_foundation::NSData;

    let Some(main) = MainThreadMarker::new() else {
        return;
    };
    let image = NSImage::initWithData(NSImage::alloc(), &NSData::with_bytes(png));
    if let Some(image) = image {
        // SAFETY: `main` proves we are on the main thread, which AppKit requires, and `image` is
        // a valid NSImage that outlives the call.
        unsafe { NSApplication::sharedApplication(main).setApplicationIconImage(Some(&image)) };
    }
}

/// Returns a sorted, deduplicated list of installed font family names via `atsutil`.
pub fn system_fonts() -> Vec<String> {
    let mut command = crate::command::os_command("atsutil");
    command.args(["fonts", "-list"]);
    crate::fonts::run_bounded_font_command(command, |lines| {
        let mut in_families = false;
        let mut families = Vec::new();
        for line in lines {
            let trimmed = line.trim();
            if trimmed == "System Families:" {
                in_families = true;
                continue;
            }
            if in_families {
                if trimmed.is_empty() || trimmed.ends_with(':') {
                    break;
                }
                families.push(trimmed.to_string());
            }
        }
        families
    })
}

/// Homebrew's `llvm` formula, on Apple silicon and on Intel.
pub fn llvm_dirs() -> Vec<std::path::PathBuf> {
    vec![
        "/opt/homebrew/opt/llvm/bin".into(),
        "/usr/local/opt/llvm/bin".into(),
    ]
}
