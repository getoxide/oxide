//! Native system integration on Windows: ShellExecute and Explorer.

use crate::diag;
use crate::system::DetectedBundle;
use std::io::Write as _;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::sync::mpsc;
use windows_sys::Win32::System::Com::{
    COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize,
};
use windows_sys::Win32::System::Power::{
    ES_CONTINUOUS, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED, SetThreadExecutionState,
};
use windows_sys::Win32::UI::Shell::ShellExecuteW;

/// `SetThreadExecutionState` holds for the thread that called it, so a thread of its own sets it
/// and keeps it until it is told to clear it.
pub struct IdleSleepAssertion {
    release: Option<mpsc::Sender<()>>,
    holder: Option<std::thread::JoinHandle<()>>,
}

pub fn idle_sleep_preventable() -> bool {
    true
}

pub fn prevent_idle_sleep_with_display(
    keep_display_on: bool,
) -> std::io::Result<IdleSleepAssertion> {
    let (release, released) = mpsc::channel::<()>();
    let (answer, answered) = mpsc::channel();
    let holder = std::thread::Builder::new()
        .name("oxide-oxygen".into())
        .spawn(move || {
            let flags = if keep_display_on {
                ES_CONTINUOUS | ES_SYSTEM_REQUIRED | ES_DISPLAY_REQUIRED
            } else {
                ES_CONTINUOUS | ES_SYSTEM_REQUIRED
            };
            // SAFETY: takes flags only and changes the calling thread's execution state.
            let previous = unsafe { SetThreadExecutionState(flags) };
            diag::best_effort("answer the sleep request", answer.send(previous != 0));
            if previous != 0 {
                // Returns once the assertion is dropped.
                let _dropped = released.recv();
                // SAFETY: as above; this clears what the same thread set.
                unsafe { SetThreadExecutionState(ES_CONTINUOUS) };
            }
        })?;
    if answered.recv() != Ok(true) {
        return Err(std::io::Error::other("SetThreadExecutionState failed"));
    }
    Ok(IdleSleepAssertion {
        release: Some(release),
        holder: Some(holder),
    })
}

pub fn prevent_idle_sleep() -> std::io::Result<IdleSleepAssertion> {
    prevent_idle_sleep_with_display(false)
}

impl Drop for IdleSleepAssertion {
    fn drop(&mut self) {
        drop(self.release.take());
        if let Some(holder) = self.holder.take()
            && holder.join().is_err()
        {
            diag::best_effort::<(), _>("clear the sleep request", Err("its thread panicked"));
        }
    }
}

pub fn detected_bundle_kind() -> Option<DetectedBundle> {
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?;
    dir.join("uninstall.exe")
        .is_file()
        .then_some(DetectedBundle::Nsis)
}

pub fn install_update_package(payload: &[u8], relaunch: bool) -> std::io::Result<()> {
    let mut temp = tempfile::Builder::new()
        .prefix("oxide-update-")
        .suffix(".exe")
        .tempfile()?;
    temp.write_all(payload)?;
    temp.as_file().sync_all()?;
    let (_, installer_path) = temp.keep().map_err(|err| err.error)?;
    let mut cmd = crate::command::resolved_command(&installer_path);
    crate::process::hide_console(&mut cmd);
    cmd.args(crate::system::windows_update_args(relaunch));
    let _child = cmd.spawn()?;
    Ok(())
}

pub fn relaunch_current_app() -> std::io::Result<()> {
    let exe = std::env::current_exe()?;
    let _child = crate::command::resolved_command(exe).spawn()?;
    Ok(())
}

/// `ShellExecuteW`, then `rundll32` if it fails. Runs on a short-lived background thread so
/// COM/DDE/browser launch IPC never blocks or re-enters the GPUI UI thread.
pub fn open_url(url: &str) {
    let url = url.to_owned();
    let spawned = std::thread::Builder::new()
        .name("oxide-open-url".into())
        .spawn(move || {
            let wide_url: Vec<u16> = std::ffi::OsStr::new(&url)
                .encode_wide()
                .chain(std::iter::once(0))
                .collect();
            let wide_op: Vec<u16> = std::ffi::OsStr::new("open")
                .encode_wide()
                .chain(std::iter::once(0))
                .collect();
            // SAFETY: `CoInitializeEx` is called with null reserved pointer and standard STA
            // flags on a thread we own; `CoUninitialize` is called below only if it succeeded.
            let co_init = unsafe {
                CoInitializeEx(
                    std::ptr::null(),
                    (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as u32,
                )
            };
            // SAFETY: `ShellExecuteW` is called with valid null-terminated UTF-16 strings that
            // outlive the call.
            let result = unsafe {
                ShellExecuteW(
                    std::ptr::null_mut(),
                    wide_op.as_ptr(),
                    wide_url.as_ptr(),
                    std::ptr::null(),
                    std::ptr::null(),
                    1, // SW_SHOWNORMAL
                )
            };
            if (result as usize) <= 32 {
                diag::best_effort(
                    "rundll32",
                    crate::command::os_command("rundll32")
                        .args(["url.dll,FileProtocolHandler", &url])
                        .spawn(),
                );
            }
            if co_init >= 0 {
                // SAFETY: matches the successful `CoInitializeEx` on this same thread.
                unsafe { CoUninitialize() };
            }
        });
    diag::best_effort("spawn open_url thread", spawned);
}

/// Starts an external file drag for `paths` (see [`crate::system::start_external_file_drag`]).
///
/// Windows drag-out runs through OLE: `DoDragDrop` needs an `IDataObject` COM object whose
/// `GetData` hands out a `CF_HDROP` (`DROPFILES` payload allocated with `GlobalAlloc`), and this
/// platform layer's `windows-sys` bindings expose neither the OLE data-object construction nor
/// the `CF_HDROP`/`GlobalAlloc` pieces needed to build one. Rather than start a session that can
/// never carry the files, this returns an honest error.
pub fn start_external_file_drag(_paths: &[std::path::PathBuf]) -> std::io::Result<()> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "starting an external file drag on Windows requires an OLE drag-and-drop \
         session (DoDragDrop with a CF_HDROP data object), which is not available",
    ))
}

/// File Explorer.
pub fn file_manager_name() -> &'static str {
    "File Explorer"
}

/// Shows `path` selected in Explorer. Runs on a short-lived background thread so spawning cannot
/// block the UI thread.
pub fn reveal_in_file_manager(path: &Path) {
    let arg = crate::explorer::select_arg(&path.to_string_lossy());
    let spawned = std::thread::Builder::new()
        .name("oxide-reveal-path".into())
        .spawn(move || {
            use std::os::windows::process::CommandExt;
            // `raw_arg`: the quoted path is one argument, so a comma in a folder name cannot split it.
            diag::best_effort(
                "explorer",
                crate::command::os_command("explorer").raw_arg(arg).spawn(),
            );
        });
    diag::best_effort("spawn reveal_in_file_manager thread", spawned);
}

/// Windows shows no Dock icon.
pub fn set_dev_dock_icon(_png: &[u8]) {}

/// Returns a sorted, deduplicated list of installed font family names via GDI.
pub fn system_fonts() -> Vec<String> {
    use windows_sys::Win32::Foundation::LPARAM;
    use windows_sys::Win32::Graphics::Gdi::{
        DEFAULT_CHARSET, EnumFontFamiliesExW, GetDC, LOGFONTW, ReleaseDC, TEXTMETRICW,
    };

    unsafe extern "system" fn collect_font(
        lpelfe: *const LOGFONTW,
        _lpntme: *const TEXTMETRICW,
        _font_type: u32,
        lparam: LPARAM,
    ) -> i32 {
        if lpelfe.is_null() || lparam == 0 {
            return 1;
        }
        // SAFETY: `EnumFontFamiliesExW` passes a valid `LOGFONTW` pointer and our `Vec<String>`
        // pointer as `lparam` for the duration of the synchronous call.
        let families = unsafe { &mut *(lparam as *mut Vec<String>) };
        // SAFETY: `lpelfe` was checked non-null above and points to a valid `LOGFONTW`.
        let face = unsafe { &(*lpelfe).lfFaceName };
        let len = face.iter().position(|&c| c == 0).unwrap_or(face.len());
        families.push(String::from_utf16_lossy(&face[..len]));
        1
    }

    // SAFETY: `GetDC(null)` returns the screen device context (or null on failure).
    let hdc = unsafe { GetDC(std::ptr::null_mut()) };
    if hdc.is_null() {
        return Vec::new();
    }
    // SAFETY: `LOGFONTW` is a plain C struct where zero-initialization is valid.
    let mut logfont: LOGFONTW = unsafe { std::mem::zeroed() };
    logfont.lfCharSet = DEFAULT_CHARSET;
    let mut raw_families: Vec<String> = Vec::new();
    // SAFETY: `hdc` is a valid screen DC, `logfont` is initialized, and `raw_families` outlives
    // the synchronous `EnumFontFamiliesExW` call.
    unsafe {
        EnumFontFamiliesExW(
            hdc,
            &logfont,
            Some(collect_font),
            (&raw mut raw_families) as LPARAM,
            0,
        );
        ReleaseDC(std::ptr::null_mut(), hdc);
    }
    crate::fonts::normalize_font_families(raw_families)
}

/// Where `winget install LLVM.LLVM` puts it.
pub fn llvm_dirs() -> Vec<std::path::PathBuf> {
    std::env::var_os("ProgramFiles")
        .map(|root| std::path::PathBuf::from(root).join("LLVM/bin"))
        .into_iter()
        .collect()
}

/// Windows uses GPUI's native titlebar directly.
pub fn configure_hybrid_window() {}

/// Windows does not flash a global macOS-style menu bar.
pub fn flash_menu_bar_title(_title: &str) {}
