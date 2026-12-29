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

use objc2::rc::Retained;
use objc2_foundation::NSString;

// The power service of IOKit (`IOKit/pwr_mgt/IOPMLib.h`). A `CFStringRef` is toll-free bridged
// with `NSString`, so it is passed as a pointer to one.
#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {
    fn IOPMAssertionCreateWithName(
        assertion_type: *const NSString,
        level: u32,
        name: *const NSString,
        id: *mut u32,
    ) -> i32;
    fn IOPMAssertionRelease(id: u32) -> i32;
}

/// `kIOPMAssertionLevelOn`.
const ASSERTION_ON: u32 = 255;

pub struct IdleSleepAssertion(u32);

pub fn idle_sleep_preventable() -> bool {
    true
}

pub fn prevent_idle_sleep_with_display(
    keep_display_on: bool,
) -> std::io::Result<IdleSleepAssertion> {
    let kind = NSString::from_str(if keep_display_on {
        "PreventUserIdleDisplaySleep"
    } else {
        "PreventUserIdleSystemSleep"
    });
    let name = NSString::from_str("Oxide Oxygen");
    let mut id = 0;
    // SAFETY: both strings outlive the call, which copies them, and `id` is a valid out pointer.
    let status = unsafe {
        IOPMAssertionCreateWithName(
            Retained::as_ptr(&kind),
            ASSERTION_ON,
            Retained::as_ptr(&name),
            &raw mut id,
        )
    };
    if status != 0 {
        return Err(std::io::Error::other(format!(
            "IOPMAssertionCreateWithName failed: {status:#x}"
        )));
    }
    Ok(IdleSleepAssertion(id))
}

pub fn prevent_idle_sleep() -> std::io::Result<IdleSleepAssertion> {
    prevent_idle_sleep_with_display(false)
}

impl Drop for IdleSleepAssertion {
    fn drop(&mut self) {
        // SAFETY: `self.0` is an assertion this process created and releases once.
        unsafe { IOPMAssertionRelease(self.0) };
    }
}

static CACHED_APP_BUNDLE: OnceLock<std::path::PathBuf> = OnceLock::new();

pub fn detected_bundle_kind() -> Option<DetectedBundle> {
    crate::system::resolve_relaunch_bundle(CACHED_APP_BUNDLE.get().cloned(), current_app_bundle())
        .map(|_| DetectedBundle::App)
}

pub fn install_update_package(payload: &[u8], relaunch: bool) -> std::io::Result<()> {
    let app_bundle = current_app_bundle().ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "current binary is not running from an .app bundle",
        )
    })?;
    // Capture the original bundle path before renaming it to backup so a later
    // `relaunch_current_app()` never resolves the moved/deleted bundle.
    let _cached = CACHED_APP_BUNDLE.get_or_init(|| app_bundle.clone());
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
        relaunch_after_exit(&app_bundle, std::process::id())?;
    }
    Ok(())
}

/// Opens `bundle` once process `pid` has exited.
///
/// It must not use `open -n`, and must not open the bundle while `pid` still runs: LaunchServices
/// would then see a second instance next to the running one, and when the old one quits the Dock
/// keeps the pinned tile closed and shows the new instance as an extra, unpinned icon.
fn relaunch_after_exit(bundle: &Path, pid: u32) -> std::io::Result<()> {
    crate::posix::process::spawn_after_exit(
        pid,
        &crate::command::os_tool("open"),
        &[bundle.as_os_str()],
    )
}

/// Reopens the app once this process has exited, so the Dock keeps showing one icon.
pub fn relaunch_current_app() -> std::io::Result<()> {
    if let Some(bundle) = crate::system::resolve_relaunch_bundle(
        CACHED_APP_BUNDLE.get().cloned(),
        current_app_bundle(),
    ) {
        return relaunch_after_exit(&bundle, std::process::id());
    }
    let exe = std::env::current_exe()?;
    let _child = crate::command::resolved_command(exe).spawn()?;
    Ok(())
}

fn spawn_detached_reaped(label: &'static str, mut command: std::process::Command) {
    command
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    let spawned =
        std::thread::Builder::new()
            .name("oxide-open".into())
            .spawn(move || match command.spawn() {
                Ok(mut child) => {
                    diag::best_effort(label, child.wait());
                }
                Err(err) => diag::best_effort::<(), _>(label, Err(err)),
            });
    diag::best_effort(label, spawned);
}

/// `open`.
pub fn open_url(url: &str) {
    let mut cmd = crate::command::os_command("open");
    cmd.arg(url);
    spawn_detached_reaped("open", cmd);
}

/// Finder.
pub fn file_manager_name() -> &'static str {
    "Finder"
}

/// Shows `path` selected in Finder.
pub fn reveal_in_file_manager(path: &Path) {
    let mut cmd = crate::command::os_command("open");
    cmd.arg("-R").arg(path);
    spawn_detached_reaped("open", cmd);
}

/// Starts an AppKit dragging session for `paths` from the key window's content view, so browsers,
/// Finder and the desktop can accept the dropped files (see
/// [`crate::system::start_external_file_drag`]).
pub fn start_external_file_drag(paths: &[std::path::PathBuf]) -> std::io::Result<()> {
    use objc2::rc::{Allocated, Retained};
    use objc2::runtime::{AnyClass, AnyObject, NSObject, ProtocolObject};
    use objc2::{ClassType as _, MainThreadMarker, MainThreadOnly, define_class, msg_send};
    use objc2_app_kit::{
        NSApplication, NSDragOperation, NSDraggingContext, NSDraggingSource, NSEvent,
        NSPasteboardWriting,
    };
    use objc2_foundation::{NSArray, NSString, NSURL};

    let Some(main) = MainThreadMarker::new() else {
        return Err(std::io::Error::other(
            "the external file drag must start on the main thread",
        ));
    };

    let app = NSApplication::sharedApplication(main);
    let Some(window) = app.keyWindow() else {
        return Err(std::io::Error::other(
            "no key window to start the external file drag from",
        ));
    };
    let Some(content) = window.contentView() else {
        return Err(std::io::Error::other("the key window has no content view"));
    };
    // SAFETY: `currentEvent` is an `NSEvent` class method returning the event being processed, or
    // nil when no event is being processed.
    let event: Option<Retained<NSEvent>> = unsafe { msg_send![NSEvent::class(), currentEvent] };
    let Some(event) = event else {
        return Err(std::io::Error::other(
            "no current event to start the external file drag from",
        ));
    };

    let item_class = AnyClass::get(c"NSDraggingItem")
        .ok_or_else(|| std::io::Error::other("NSDraggingItem is not available in this AppKit"))?;
    let event_point = event.locationInWindow();
    let frame = objc2_foundation::NSRect::new(
        objc2_foundation::NSPoint::new(event_point.x - 16.0, event_point.y - 16.0),
        objc2_foundation::NSSize::new(32.0, 32.0),
    );
    let mut items: Vec<Retained<NSObject>> = Vec::with_capacity(paths.len());
    for path in paths {
        let url = NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()));
        // `NSURL` conforms to `NSPasteboardWriting`, so it is a valid pasteboard writer.
        let writer = ProtocolObject::<dyn NSPasteboardWriting>::from_retained(url);
        // SAFETY: `NSDraggingItem` is an `NSObject` subclass, so `alloc` returns an allocated
        // instance of it with a +1 retain count.
        let allocated: Allocated<NSObject> = unsafe { msg_send![item_class, alloc] };
        // SAFETY: `initWithPasteboardWriter:` initializes the allocated `NSDraggingItem` and
        // returns it (or nil on failure); `writer` outlives the call.
        let item: Option<Retained<NSObject>> =
            unsafe { msg_send![allocated, initWithPasteboardWriter: &*writer] };
        let Some(item) = item else {
            return Err(std::io::Error::other(
                "AppKit failed to create an NSDraggingItem for the file",
            ));
        };
        // SAFETY: `setDraggingFrame:` takes the item's frame by value, and `frame` is a valid
        // `NSRect` that outlives the call.
        let _: () = unsafe { msg_send![&*item, setDraggingFrame: frame] };
        items.push(item);
    }
    let item_refs: Vec<&NSObject> = items.iter().map(|item| &**item).collect();
    let items_array = NSArray::from_slice(&item_refs);

    define_class!(
        #[unsafe(super(NSObject))]
        #[thread_kind = MainThreadOnly]
        #[name = "OxideExternalDragSource"]
        struct OxideExternalDragSource;

        impl OxideExternalDragSource {
            #[unsafe(method(draggingSession:sourceOperationMaskForDraggingContext:))]
            fn source_operation_mask(
                &self,
                _session: &AnyObject,
                _context: NSDraggingContext,
            ) -> NSDragOperation {
                NSDragOperation::Copy
            }
        }
    );

    // SAFETY: `OxideExternalDragSource` is an `NSObject` subclass defined above.
    unsafe impl objc2::runtime::NSObjectProtocol for OxideExternalDragSource {}
    // SAFETY: `OxideExternalDragSource` implements the required
    // `draggingSession:sourceOperationMaskForDraggingContext:` selector above.
    unsafe impl NSDraggingSource for OxideExternalDragSource {}

    // SAFETY: `OxideExternalDragSource::alloc(main)` is initialized on the main thread, which the
    // class's `MainThreadOnly` kind requires.
    let source: Retained<OxideExternalDragSource> =
        unsafe { msg_send![OxideExternalDragSource::alloc(main), init] };
    let source = ProtocolObject::<dyn NSDraggingSource>::from_retained(source);

    // SAFETY: `content` is a valid `NSView` on the main thread, `items_array`, `event` and
    // `source` are valid objects that outlive the call, and `source` conforms to
    // `NSDraggingSource`. AppKit retains the session and source for the duration of the drag.
    let session: Option<Retained<NSObject>> = unsafe {
        msg_send![
            &*content,
            beginDraggingSessionWithItems: &*items_array,
            event: &*event,
            source: &*source
        ]
    };
    if session.is_none() {
        return Err(std::io::Error::other(
            "AppKit failed to begin the external file dragging session",
        ));
    }
    Ok(())
}

/// Shows the "Oxide Dev" icon in the Dock when running a bare development binary with no bundle,
/// so macOS does not show a generic icon and the dev build can be told from a release.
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

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Once, OnceLock};

use crate::system::{drops_dir, emit_dropped_paths, write_dropped_image_bytes};

static CUSTOM_DRAG_ACTIVE: AtomicBool = AtomicBool::new(false);

/// GPUI's main window class when `window` is one of its instances, never for a panel, popup or alert.
///
/// Asks for the kind and not for the name of the object's class: while something observes the
/// window (KVO), the system swaps that class for a subclass, `NSKVONotifying_GPUIWindow`.
fn gpui_window_class(
    window: &objc2::runtime::NSObject,
) -> Option<&'static objc2::runtime::AnyClass> {
    use objc2::runtime::{AnyClass, NSObjectProtocol as _};

    AnyClass::get(c"GPUIWindow").filter(|class| window.isKindOfClass(class))
}

/// Gives `window` the empty toolbar that places the window buttons, except in full screen: there
/// AppKit draws the toolbar in a window of its own, over Oxide's titlebar, and takes its clicks.
fn sync_titlebar_toolbar(window: &objc2_app_kit::NSWindow, main: objc2::MainThreadMarker) {
    use objc2::MainThreadOnly as _;
    use objc2_app_kit::{
        NSToolbar, NSWindowStyleMask, NSWindowTitleVisibility, NSWindowToolbarStyle,
    };

    if window.styleMask().contains(NSWindowStyleMask::FullScreen) {
        window.setToolbar(None);
    } else if window.toolbar().is_none() {
        let toolbar_id = NSString::from_str("oxide-main-toolbar");
        let toolbar = NSToolbar::initWithIdentifier(NSToolbar::alloc(main), &toolbar_id);
        window.setToolbar(Some(&toolbar));
        window.setToolbarStyle(NSWindowToolbarStyle::UnifiedCompact);
        window.setTitlebarAppearsTransparent(true);
        window.setTitleVisibility(NSWindowTitleVisibility::Hidden);
    }
}

/// Keeps the toolbar of every GPUI main window in step with full screen, for the life of the
/// process. It acts once a transition is over, so one that fails leaves the toolbar as it was.
fn follow_full_screen() {
    use objc2_app_kit::{
        NSWindow, NSWindowDidEnterFullScreenNotification, NSWindowDidExitFullScreenNotification,
    };
    use objc2_foundation::{NSNotification, NSNotificationCenter};

    static FOLLOW_ONCE: Once = Once::new();
    FOLLOW_ONCE.call_once(|| {
        let sync = block2::RcBlock::new(|notification: std::ptr::NonNull<NSNotification>| {
            // SAFETY: the notification center passes a live notification for the whole call.
            let window = unsafe { notification.as_ref() }.object();
            let window = window.and_then(|object| object.downcast::<NSWindow>().ok());
            if let (Some(window), Some(main)) = (window, objc2::MainThreadMarker::new())
                && gpui_window_class(&window).is_some()
            {
                sync_titlebar_toolbar(&window, main);
            }
        });
        let center = NSNotificationCenter::defaultCenter();
        // SAFETY: the names are AppKit's own constants, and the block captures nothing. The center
        // keeps each observer until it is removed, which never happens.
        unsafe {
            for name in [
                NSWindowDidEnterFullScreenNotification,
                NSWindowDidExitFullScreenNotification,
            ] {
                center.addObserverForName_object_queue_usingBlock(Some(name), None, None, &sync);
            }
        }
    });
}

pub fn configure_hybrid_window() {
    use objc2::MainThreadMarker;
    use objc2::rc::Retained;
    use objc2_app_kit::{
        NSApplication, NSFilePromiseReceiver, NSPasteboardTypeFileURL, NSPasteboardTypePNG,
        NSPasteboardTypeTIFF,
    };
    use objc2_foundation::{NSArray, NSCopying as _, NSString};

    let Some(main) = MainThreadMarker::new() else {
        return;
    };

    let app = NSApplication::sharedApplication(main);
    let windows = app.windows();
    for i in 0..windows.count() {
        let window = windows.objectAtIndex(i);
        let Some(gpui_window) = gpui_window_class(&window) else {
            continue;
        };

        sync_titlebar_toolbar(&window, main);
        follow_full_screen();
        install_drag_hooks(gpui_window);

        let mut types: Vec<Retained<NSString>> = Vec::new();
        types.push(NSString::from_str("NSFilenamesPboardType"));
        // SAFETY: NSPasteboardType* globals are valid static NSStrings provided by AppKit.
        unsafe {
            types.push(NSPasteboardTypeFileURL.copy());
            types.push(NSPasteboardTypePNG.copy());
            types.push(NSPasteboardTypeTIFF.copy());
        }
        types.push(NSString::from_str("public.jpeg"));
        types.push(NSString::from_str("public.webp"));
        let promise_types = NSFilePromiseReceiver::readableDraggedTypes();
        for j in 0..promise_types.count() {
            types.push(promise_types.objectAtIndex(j));
        }
        let type_refs: Vec<&NSString> = types.iter().map(|s| &**s).collect();
        let drag_types = NSArray::from_slice(&type_refs);
        window.registerForDraggedTypes(&drag_types);
    }
}

type DragEnteredFn = unsafe extern "C" fn(
    &objc2::runtime::AnyObject,
    objc2::runtime::Sel,
    *mut objc2::runtime::AnyObject,
) -> objc2_app_kit::NSDragOperation;
type DragUpdatedFn = unsafe extern "C" fn(
    &objc2::runtime::AnyObject,
    objc2::runtime::Sel,
    *mut objc2::runtime::AnyObject,
) -> objc2_app_kit::NSDragOperation;
type DragExitedFn = unsafe extern "C" fn(
    &objc2::runtime::AnyObject,
    objc2::runtime::Sel,
    *mut objc2::runtime::AnyObject,
);
type PerformDragFn = unsafe extern "C" fn(
    &objc2::runtime::AnyObject,
    objc2::runtime::Sel,
    *mut objc2::runtime::AnyObject,
) -> objc2::runtime::Bool;

static HOOK_ONCE: Once = Once::new();
static ORIG_DRAGGING_ENTERED: OnceLock<DragEnteredFn> = OnceLock::new();
static ORIG_DRAGGING_UPDATED: OnceLock<DragUpdatedFn> = OnceLock::new();
static ORIG_DRAGGING_EXITED: OnceLock<DragExitedFn> = OnceLock::new();
static ORIG_PERFORM_DRAG: OnceLock<PerformDragFn> = OnceLock::new();

fn install_drag_hooks(cls: &'static objc2::runtime::AnyClass) {
    use objc2::runtime::{AnyObject, Bool, Imp, Sel};
    use objc2::sel;
    use objc2_app_kit::NSDragOperation;

    HOOK_ONCE.call_once(|| {
        // SAFETY: We replace instance methods on `GPUIWindow` (the class the caller found), which
        // defines these four selectors itself, so no `NSWindow` method is replaced. The wrappers
        // have identical Objective-C ABI signatures and call through to the saved original IMPs.
        unsafe {
            if let Some(m) = cls.instance_method(sel!(draggingEntered:)) {
                let hook: DragEnteredFn = hooked_dragging_entered;
                let hook_imp: Imp = std::mem::transmute(hook);
                let orig = m.set_implementation(hook_imp);
                let orig_fn: DragEnteredFn = std::mem::transmute(orig);
                diag::best_effort(
                    "store original draggingEntered IMP",
                    ORIG_DRAGGING_ENTERED
                        .set(orig_fn)
                        .map_err(|_| "already set"),
                );
            }
            if let Some(m) = cls.instance_method(sel!(draggingUpdated:)) {
                let hook: DragUpdatedFn = hooked_dragging_updated;
                let hook_imp: Imp = std::mem::transmute(hook);
                let orig = m.set_implementation(hook_imp);
                let orig_fn: DragUpdatedFn = std::mem::transmute(orig);
                diag::best_effort(
                    "store original draggingUpdated IMP",
                    ORIG_DRAGGING_UPDATED
                        .set(orig_fn)
                        .map_err(|_| "already set"),
                );
            }
            if let Some(m) = cls.instance_method(sel!(draggingExited:)) {
                let hook: DragExitedFn = hooked_dragging_exited;
                let hook_imp: Imp = std::mem::transmute(hook);
                let orig = m.set_implementation(hook_imp);
                let orig_fn: DragExitedFn = std::mem::transmute(orig);
                diag::best_effort(
                    "store original draggingExited IMP",
                    ORIG_DRAGGING_EXITED.set(orig_fn).map_err(|_| "already set"),
                );
            }
            if let Some(m) = cls.instance_method(sel!(performDragOperation:)) {
                let hook: PerformDragFn = hooked_perform_drag;
                let hook_imp: Imp = std::mem::transmute(hook);
                let orig = m.set_implementation(hook_imp);
                let orig_fn: PerformDragFn = std::mem::transmute(orig);
                diag::best_effort(
                    "store original performDragOperation IMP",
                    ORIG_PERFORM_DRAG.set(orig_fn).map_err(|_| "already set"),
                );
            }
        }
    });

    extern "C" fn hooked_dragging_entered(
        this: &AnyObject,
        sel: Sel,
        dragging_info: *mut AnyObject,
    ) -> NSDragOperation {
        if let Some(orig) = ORIG_DRAGGING_ENTERED.get() {
            // SAFETY: `orig` is the original GPUIWindow `draggingEntered:` IMP with matching ABI.
            let op = unsafe { orig(this, sel, dragging_info) };
            if op != NSDragOperation::None {
                CUSTOM_DRAG_ACTIVE.store(false, Ordering::Release);
                return op;
            }
        }
        if pasteboard_supports_image_or_file(dragging_info) {
            CUSTOM_DRAG_ACTIVE.store(true, Ordering::Release);
            return NSDragOperation::Copy;
        }
        CUSTOM_DRAG_ACTIVE.store(false, Ordering::Release);
        NSDragOperation::None
    }

    extern "C" fn hooked_dragging_updated(
        this: &AnyObject,
        sel: Sel,
        dragging_info: *mut AnyObject,
    ) -> NSDragOperation {
        if CUSTOM_DRAG_ACTIVE.load(Ordering::Acquire) {
            return NSDragOperation::Copy;
        }
        if let Some(orig) = ORIG_DRAGGING_UPDATED.get() {
            // SAFETY: `orig` is the original GPUIWindow `draggingUpdated:` IMP with matching ABI.
            return unsafe { orig(this, sel, dragging_info) };
        }
        NSDragOperation::None
    }

    extern "C" fn hooked_dragging_exited(
        this: &AnyObject,
        sel: Sel,
        dragging_info: *mut AnyObject,
    ) {
        CUSTOM_DRAG_ACTIVE.store(false, Ordering::Release);
        if let Some(orig) = ORIG_DRAGGING_EXITED.get() {
            // SAFETY: `orig` is the original GPUIWindow `draggingExited:` IMP with matching ABI.
            unsafe { orig(this, sel, dragging_info) };
        }
    }

    extern "C" fn hooked_perform_drag(
        this: &AnyObject,
        sel: Sel,
        dragging_info: *mut AnyObject,
    ) -> Bool {
        if !CUSTOM_DRAG_ACTIVE.swap(false, Ordering::AcqRel) {
            if let Some(orig) = ORIG_PERFORM_DRAG.get() {
                // SAFETY: `orig` is the original GPUIWindow `performDragOperation:` IMP.
                return unsafe { orig(this, sel, dragging_info) };
            }
            return Bool::NO;
        }
        if handle_custom_drop(dragging_info) {
            Bool::YES
        } else {
            Bool::NO
        }
    }
}

fn pasteboard_from_dragging_info(
    dragging_info: *mut objc2::runtime::AnyObject,
) -> Option<Retained<objc2_app_kit::NSPasteboard>> {
    use objc2::msg_send;
    if dragging_info.is_null() {
        return None;
    }
    // SAFETY: AppKit passes a valid `id<NSDraggingInfo>` to `draggingEntered:`/`performDragOperation:`.
    unsafe { msg_send![dragging_info, draggingPasteboard] }
}

fn pasteboard_supports_image_or_file(dragging_info: *mut objc2::runtime::AnyObject) -> bool {
    use objc2_app_kit::{
        NSFilePromiseReceiver, NSPasteboardTypeFileURL, NSPasteboardTypePNG, NSPasteboardTypeTIFF,
    };
    use objc2_foundation::{NSArray, NSString};

    let Some(pb) = pasteboard_from_dragging_info(dragging_info) else {
        return false;
    };

    let jpeg_type = NSString::from_str("public.jpeg");
    let webp_type = NSString::from_str("public.webp");
    // SAFETY: Static NSPasteboardType* constants are valid for the lifetime of the process.
    let candidates: [&NSString; 5] = unsafe {
        [
            NSPasteboardTypeFileURL,
            NSPasteboardTypePNG,
            NSPasteboardTypeTIFF,
            &jpeg_type,
            &webp_type,
        ]
    };
    let candidate_array = NSArray::from_slice(&candidates);
    if pb.availableTypeFromArray(&candidate_array).is_some() {
        return true;
    }
    let promise_types = NSFilePromiseReceiver::readableDraggedTypes();
    pb.availableTypeFromArray(&promise_types).is_some()
}

fn handle_custom_drop(dragging_info: *mut objc2::runtime::AnyObject) -> bool {
    use objc2::ClassType as _;
    use objc2::rc::Retained;
    use objc2::runtime::AnyObject;
    use objc2_app_kit::{
        NSBitmapImageFileType, NSBitmapImageRep, NSFilePromiseReceiver, NSPasteboardTypePNG,
        NSPasteboardTypeTIFF, NSPasteboardURLReadingFileURLsOnlyKey,
    };
    use objc2_foundation::{
        NSArray, NSDictionary, NSError, NSNumber, NSOperationQueue, NSString, NSURL,
    };

    let Some(pb) = pasteboard_from_dragging_info(dragging_info) else {
        return false;
    };

    // 1. File URLs (`public.file-url`) without legacy `NSFilenamesPboardType`.
    // SAFETY: `NSURL` implements `NSPasteboardReading` and `options` uses the documented AppKit key.
    let urls: Option<Retained<NSArray<AnyObject>>> = unsafe {
        let classes = NSArray::from_slice(&[NSURL::class()]);
        let yes = NSNumber::new_bool(true);
        let opts = NSDictionary::from_slices(
            &[NSPasteboardURLReadingFileURLsOnlyKey],
            &[&*yes as &AnyObject],
        );
        pb.readObjectsForClasses_options(&classes, Some(&opts))
    };
    if let Some(urls) = urls {
        let mut paths = Vec::new();
        for i in 0..urls.count() {
            let obj = urls.objectAtIndex(i);
            if let Ok(url) = obj.downcast::<NSURL>()
                && let Some(path_str) = url.path()
            {
                paths.push(std::path::PathBuf::from(path_str.to_string()));
            }
        }
        if !paths.is_empty() {
            emit_dropped_paths(&paths);
            return true;
        }
    }

    // 2. Direct raster image bytes on the pasteboard (screenshots, browser/Preview drags).
    // SAFETY: `NSPasteboardTypePNG` is a valid static NSString.
    let png_type = unsafe { NSPasteboardTypePNG };
    if let Some(data) = pb.dataForType(png_type)
        && let Some(path) = write_dropped_image_bytes(&data.to_vec(), "png")
    {
        emit_dropped_paths(&[path]);
        return true;
    }

    let jpeg_type = NSString::from_str("public.jpeg");
    if let Some(data) = pb.dataForType(&jpeg_type)
        && let Some(path) = write_dropped_image_bytes(&data.to_vec(), "jpg")
    {
        emit_dropped_paths(&[path]);
        return true;
    }

    let webp_type = NSString::from_str("public.webp");
    if let Some(data) = pb.dataForType(&webp_type)
        && let Some(path) = write_dropped_image_bytes(&data.to_vec(), "webp")
    {
        emit_dropped_paths(&[path]);
        return true;
    }

    // SAFETY: `NSPasteboardTypeTIFF` is a valid static NSString.
    let tiff_type = unsafe { NSPasteboardTypeTIFF };
    if let Some(data) = pb.dataForType(tiff_type)
        && let Some(rep) = NSBitmapImageRep::imageRepWithData(&data)
    {
        let empty_props: Retained<NSDictionary<NSString, AnyObject>> = NSDictionary::new();
        // SAFETY: `NSBitmapImageFileType::PNG` requires no properties; `empty_props` is a valid empty dictionary.
        let png_data = unsafe {
            rep.representationUsingType_properties(
                NSBitmapImageFileType::PNG,
                empty_props.cast_unchecked(),
            )
        };
        if let Some(png_data) = png_data
            && let Some(path) = write_dropped_image_bytes(&png_data.to_vec(), "png")
        {
            emit_dropped_paths(&[path]);
            return true;
        }
    }

    // 3. File promises (e.g., macOS floating screenshot preview thumbnail before save completes).
    // SAFETY: `NSFilePromiseReceiver` implements `NSPasteboardReading`.
    let promises: Option<Retained<NSArray<AnyObject>>> = unsafe {
        let classes = NSArray::from_slice(&[NSFilePromiseReceiver::class()]);
        pb.readObjectsForClasses_options(&classes, None)
    };
    if let Some(promises) = promises
        && !promises.is_empty()
        && let Ok(dir) = drops_dir()
    {
        let dest_url =
            NSURL::fileURLWithPath_isDirectory(&NSString::from_str(&dir.to_string_lossy()), true);
        let queue = NSOperationQueue::mainQueue();
        let empty_opts: Retained<NSDictionary<AnyObject, AnyObject>> = NSDictionary::new();
        let mut started = false;
        for i in 0..promises.count() {
            let obj = promises.objectAtIndex(i);
            let Ok(receiver) = obj.downcast::<NSFilePromiseReceiver>() else {
                continue;
            };
            started = true;
            let block = block2::RcBlock::new(
                move |file_url: std::ptr::NonNull<NSURL>, error: *mut NSError| {
                    if !error.is_null() {
                        return;
                    }
                    // SAFETY: AppKit invokes the reader block with a valid non-null `NSURL` on success.
                    let url = unsafe { file_url.as_ref() };
                    if let Some(path) = url.path() {
                        emit_dropped_paths(&[std::path::PathBuf::from(path.to_string())]);
                    }
                },
            );
            // SAFETY: `dest_url` is a valid file directory URL, `empty_opts` is an empty NSDictionary,
            // `queue` is the main operation queue, and `block` matches AppKit's reader signature.
            unsafe {
                receiver.receivePromisedFilesAtDestination_options_operationQueue_reader(
                    &dest_url,
                    empty_opts.cast_unchecked(),
                    &queue,
                    &block,
                );
            }
        }
        if started {
            return true;
        }
    }

    false
}

pub fn flash_menu_bar_title(title: &str) {
    use objc2::rc::Retained;
    use objc2::runtime::{AnyObject, NSObject};
    use objc2::{MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
    use objc2_app_kit::{NSApplication, NSEvent, NSEventModifierFlags, NSEventType, NSMenuItem};
    use objc2_foundation::{NSPoint, NSString};
    use std::cell::OnceCell;

    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };

    define_class!(
        #[unsafe(super(NSObject))]
        #[thread_kind = MainThreadOnly]
        #[name = "OxideMenuFlashTarget"]
        struct OxideMenuFlashTarget;

        impl OxideMenuFlashTarget {
            #[unsafe(method(oxideFlashMenuNoop:))]
            fn noop(&self, _sender: Option<&AnyObject>) {}

            #[unsafe(method(validateMenuItem:))]
            fn validate_menu_item(&self, _item: &NSMenuItem) -> bool {
                true
            }
        }
    );

    thread_local! {
        static TARGET: OnceCell<Retained<OxideMenuFlashTarget>> = const { OnceCell::new() };
    }

    let app = NSApplication::sharedApplication(mtm);
    let Some(main_menu) = app.mainMenu() else {
        return;
    };
    let Some(top_item) = main_menu.itemWithTitle(&NSString::from_str(title)) else {
        return;
    };
    let Some(submenu) = top_item.submenu() else {
        return;
    };

    let mask = NSEventModifierFlags::Command
        | NSEventModifierFlags::Control
        | NSEventModifierFlags::Option
        | NSEventModifierFlags::Shift;
    let key = NSString::from_str("f");

    // SAFETY: `NSMenuItem::alloc(mtm)` is initialized with a valid title, selector, and key equivalent.
    let dummy = unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(
            NSMenuItem::alloc(mtm),
            &NSString::from_str(""),
            Some(sel!(oxideFlashMenuNoop:)),
            &key,
        )
    };
    dummy.setKeyEquivalentModifierMask(mask);

    TARGET.with(|cell| {
        let target = cell.get_or_init(|| {
            // SAFETY: `OxideMenuFlashTarget` inherits from `NSObject` with no extra ivars.
            unsafe { msg_send![OxideMenuFlashTarget::alloc(mtm), init] }
        });
        // SAFETY: `OxideMenuFlashTarget` is a valid `NSObject` subclass on the main thread.
        unsafe { dummy.setTarget(Some(target.as_ref())) };

        submenu.addItem(&dummy);
        let event = NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
            NSEventType::KeyDown,
            NSPoint::ZERO,
            mask,
            0.0,
            0,
            None,
            &key,
            &key,
            false,
            3,
        );
        if let Some(event) = event {
            let _ = main_menu.performKeyEquivalent(&event);
        }
        submenu.removeItem(&dummy);
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use objc2::runtime::{AnyClass, ClassBuilder, NSObject};
    use objc2::{ClassType as _, msg_send};
    use objc2_foundation::NSOperation;

    fn instance_of(class: &AnyClass) -> Retained<NSObject> {
        // SAFETY: every class passed here descends from `NSObject` and adds nothing to `init`.
        unsafe { msg_send![class, new] }
    }

    #[test]
    fn a_gpui_window_is_recognized_while_the_system_observes_it() {
        // Stand-ins that need no main thread; `NSOperation` has a `name` that can be observed.
        let gpui_window = ClassBuilder::new(c"GPUIWindow", NSOperation::class())
            .expect("GPUIWindow is not registered yet")
            .register();
        let gpui_panel = ClassBuilder::new(c"GPUIPanel", NSOperation::class())
            .expect("GPUIPanel is not registered yet")
            .register();

        let window = instance_of(gpui_window);
        assert_eq!(gpui_window_class(&window), Some(gpui_window));
        assert_eq!(gpui_window_class(&instance_of(gpui_panel)), None);

        let observer = NSObject::new();
        let key = NSString::from_str("name");
        // SAFETY: both objects outlive the observation, which is removed below, and `name` never
        // changes, so the observer is never called.
        unsafe {
            let _: () = msg_send![
                &*window,
                addObserver: &*observer,
                forKeyPath: &*key,
                options: 0usize,
                context: std::ptr::null_mut::<std::ffi::c_void>(),
            ];
        }
        let observed_class = window.class();
        let recognized = gpui_window_class(&window);
        // SAFETY: removes the observation added above.
        unsafe {
            let _: () = msg_send![&*window, removeObserver: &*observer, forKeyPath: &*key];
        }

        assert_ne!(observed_class, gpui_window, "observing swaps the class");
        assert_eq!(recognized, Some(gpui_window));
    }
}
