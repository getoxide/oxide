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
/// Windows drag-out runs through OLE: this builds a minimal `IDataObject` that serves `CF_HDROP`
/// (a `DROPFILES` payload in a `GlobalAlloc` handle) and an `IDropSource` that only continues or
/// cancels the drag, then runs `DoDragDrop` on the calling thread. The call blocks in OLE's modal
/// drag loop until the user drops or cancels, just as the macOS AppKit session does.
pub fn start_external_file_drag(paths: &[std::path::PathBuf]) -> std::io::Result<()> {
    hdrop_drag::run(paths)
}

/// The OLE drag-and-drop machinery that hands `CF_HDROP` file lists to other applications.
mod hdrop_drag {
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU32, Ordering};
    use windows_sys::Win32::Foundation::{
        DRAGDROP_S_CANCEL, DRAGDROP_S_DROP, DRAGDROP_S_USEDEFAULTCURSORS, E_FAIL, E_INVALIDARG,
        E_NOINTERFACE, E_NOTIMPL, E_OUTOFMEMORY, GlobalFree, S_FALSE, S_OK,
    };
    use windows_sys::Win32::System::Com::{FORMATETC, STGMEDIUM, TYMED_HGLOBAL};
    use windows_sys::Win32::System::Memory::{
        GMEM_MOVEABLE, GMEM_ZEROINIT, GlobalAlloc, GlobalLock, GlobalUnlock,
    };
    use windows_sys::Win32::System::Ole::{
        CF_HDROP, DROPEFFECT, DROPEFFECT_COPY, DROPEFFECT_NONE, DoDragDrop, OleInitialize,
        OleUninitialize,
    };
    use windows_sys::core::{BOOL, GUID, HRESULT};

    /// `MK_LBUTTON` (`winuser.h`): the left-button bit of `QueryContinueDrag`'s key state.
    /// `windows-sys` only exposes it behind `Win32_System_SystemServices`, which this crate does
    /// not enable, so the documented value is kept here.
    const MK_LBUTTON: u32 = 0x0001;

    /// `DATA_E_FORMATETC`: the data object does not serve the requested format.
    const DATA_E_FORMATETC: HRESULT = 0x8004_0064_u32 as HRESULT;

    /// Byte length of the `DROPFILES` header (`pFiles`, `pt`, `fNC`, `fWide`).
    const DROPFILES_HEADER_LEN: usize = 20;

    const IID_UNKNOWN: GUID = GUID {
        data1: 0x0000_0000,
        data2: 0x0000,
        data3: 0x0000,
        data4: [0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46],
    };
    const IID_IDATAOBJECT: GUID = GUID {
        data1: 0x0000_010e,
        data2: 0x0000,
        data3: 0x0000,
        data4: [0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46],
    };
    const IID_IDROPSOURCE: GUID = GUID {
        data1: 0x0000_0113,
        data2: 0x0000,
        data3: 0x0000,
        data4: [0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46],
    };

    fn guid_eq(a: &GUID, b: &GUID) -> bool {
        a.data1 == b.data1 && a.data2 == b.data2 && a.data3 == b.data3 && a.data4 == b.data4
    }

    /// Encodes `paths` as the `CF_HDROP` payload OLE expects: a 20-byte `DROPFILES` header
    /// (`pFiles = 20`, `pt`/`fNC` zero, `fWide = 1`) followed by each path as a NUL-terminated
    /// UTF-16LE string and one final trailing NUL — the doubly terminated list `DragQueryFile`
    /// reads. Pure and allocation-only, so its layout is unit-tested without a desktop.
    fn encode_hdrop_bytes(paths: &[PathBuf]) -> Vec<u8> {
        let mut out: Vec<u8> = Vec::with_capacity(DROPFILES_HEADER_LEN + paths.len() * 8 + 8);
        out.extend_from_slice(&(DROPFILES_HEADER_LEN as u32).to_le_bytes()); // pFiles
        out.extend_from_slice(&0i32.to_le_bytes()); // pt.x
        out.extend_from_slice(&0i32.to_le_bytes()); // pt.y
        out.extend_from_slice(&0i32.to_le_bytes()); // fNC
        out.extend_from_slice(&1i32.to_le_bytes()); // fWide
        for path in paths {
            for unit in path.as_os_str().encode_wide() {
                out.extend_from_slice(&unit.to_le_bytes());
            }
            out.extend_from_slice(&0u16.to_le_bytes()); // NUL-terminate each path.
        }
        out.extend_from_slice(&0u16.to_le_bytes()); // final trailing NUL.
        out
    }

    // ---- IDataObject ----

    #[repr(C)]
    struct HdropDataObject {
        vtable: *const DataObjectVTable,
        refs: AtomicU32,
        payload: Vec<u8>,
    }

    #[repr(C)]
    struct DataObjectVTable {
        query_interface: unsafe extern "system" fn(
            *mut HdropDataObject,
            *const GUID,
            *mut *mut c_void,
        ) -> HRESULT,
        add_ref: unsafe extern "system" fn(*mut HdropDataObject) -> u32,
        release: unsafe extern "system" fn(*mut HdropDataObject) -> u32,
        get_data: unsafe extern "system" fn(
            *mut HdropDataObject,
            *const FORMATETC,
            *mut STGMEDIUM,
        ) -> HRESULT,
        get_data_here: unsafe extern "system" fn(
            *mut HdropDataObject,
            *const FORMATETC,
            *mut STGMEDIUM,
        ) -> HRESULT,
        query_get_data:
            unsafe extern "system" fn(*mut HdropDataObject, *const FORMATETC) -> HRESULT,
        get_canonical_format_etc: unsafe extern "system" fn(
            *mut HdropDataObject,
            *const FORMATETC,
            *mut FORMATETC,
        ) -> HRESULT,
        set_data: unsafe extern "system" fn(
            *mut HdropDataObject,
            *const FORMATETC,
            *const STGMEDIUM,
            BOOL,
        ) -> HRESULT,
        enum_format_etc:
            unsafe extern "system" fn(*mut HdropDataObject, u32, *mut *mut c_void) -> HRESULT,
        d_advise: unsafe extern "system" fn(
            *mut HdropDataObject,
            *const FORMATETC,
            u32,
            *mut c_void,
            *mut u32,
        ) -> HRESULT,
        d_unadvise: unsafe extern "system" fn(*mut HdropDataObject, u32) -> HRESULT,
        enum_d_advise: unsafe extern "system" fn(*mut HdropDataObject, *mut *mut c_void) -> HRESULT,
    }

    unsafe extern "system" fn hdrop_add_ref(this: *mut HdropDataObject) -> u32 {
        // SAFETY: `this` points to a `HdropDataObject` this module created with `Box::into_raw`
        // and keeps alive until its reference count reaches zero.
        unsafe { (*this).refs.fetch_add(1, Ordering::Relaxed) + 1 }
    }

    unsafe extern "system" fn hdrop_release(this: *mut HdropDataObject) -> u32 {
        // SAFETY: `this` points to a live `HdropDataObject`. The count only reaches zero once,
        // and the matching `Box::from_raw` frees exactly the allocation `Box::into_raw` made.
        unsafe {
            let previous = (*this).refs.fetch_sub(1, Ordering::AcqRel);
            if previous == 1 {
                drop(Box::from_raw(this));
            }
            previous.wrapping_sub(1)
        }
    }

    unsafe extern "system" fn hdrop_query_interface(
        this: *mut HdropDataObject,
        iid: *const GUID,
        out: *mut *mut c_void,
    ) -> HRESULT {
        // SAFETY: OLE only calls QueryInterface with valid `iid` and `out` pointers; the
        // dereferences read a GUID and store the interface pointer. `this` is a live object and
        // AddRef runs before the pointer escapes to the caller.
        unsafe {
            if iid.is_null() || out.is_null() {
                return E_INVALIDARG;
            }
            let requested = &*iid;
            if !guid_eq(requested, &IID_UNKNOWN) && !guid_eq(requested, &IID_IDATAOBJECT) {
                return E_NOINTERFACE;
            }
            (*this).refs.fetch_add(1, Ordering::Relaxed);
            *out = this as *mut c_void;
            S_OK
        }
    }

    unsafe extern "system" fn hdrop_get_data(
        this: *mut HdropDataObject,
        format_etc: *const FORMATETC,
        medium: *mut STGMEDIUM,
    ) -> HRESULT {
        // SAFETY: OLE passes valid `format_etc` and `medium` pointers. The payload is read from
        // `this`; a freshly allocated `GlobalAlloc` block is handed to the caller, which owns and
        // frees it, so no block is shared or freed twice.
        unsafe {
            if format_etc.is_null() || medium.is_null() {
                return E_INVALIDARG;
            }
            if (*format_etc).cfFormat != CF_HDROP {
                return DATA_E_FORMATETC;
            }
            let payload = &(*this).payload;
            let handle = GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, payload.len());
            if handle.is_null() {
                return E_OUTOFMEMORY;
            }
            let block = GlobalLock(handle);
            if block.is_null() {
                GlobalFree(handle);
                return E_FAIL;
            }
            std::ptr::copy_nonoverlapping(payload.as_ptr(), block as *mut u8, payload.len());
            GlobalUnlock(handle);
            (*medium).tymed = TYMED_HGLOBAL as u32;
            (*medium).u.hGlobal = handle;
            (*medium).pUnkForRelease = std::ptr::null_mut();
            S_OK
        }
    }

    unsafe extern "system" fn hdrop_query_get_data(
        _this: *mut HdropDataObject,
        format_etc: *const FORMATETC,
    ) -> HRESULT {
        // SAFETY: OLE passes a valid `format_etc`; the dereference only reads `cfFormat`.
        unsafe {
            if format_etc.is_null() {
                return E_INVALIDARG;
            }
            if (*format_etc).cfFormat == CF_HDROP {
                S_OK
            } else {
                DATA_E_FORMATETC
            }
        }
    }

    unsafe extern "system" fn hdrop_get_data_here(
        _this: *mut HdropDataObject,
        _format_etc: *const FORMATETC,
        _medium: *mut STGMEDIUM,
    ) -> HRESULT {
        E_NOTIMPL
    }

    unsafe extern "system" fn hdrop_get_canonical_format_etc(
        _this: *mut HdropDataObject,
        _format_etc_in: *const FORMATETC,
        _format_etc_out: *mut FORMATETC,
    ) -> HRESULT {
        E_NOTIMPL
    }

    unsafe extern "system" fn hdrop_set_data(
        _this: *mut HdropDataObject,
        _format_etc: *const FORMATETC,
        _medium: *const STGMEDIUM,
        _f_release: BOOL,
    ) -> HRESULT {
        E_NOTIMPL
    }

    unsafe extern "system" fn hdrop_enum_format_etc(
        _this: *mut HdropDataObject,
        _direction: u32,
        _enum_format_etc_out: *mut *mut c_void,
    ) -> HRESULT {
        E_NOTIMPL
    }

    unsafe extern "system" fn hdrop_d_advise(
        _this: *mut HdropDataObject,
        _format_etc: *const FORMATETC,
        _f_advice: u32,
        _p_notify: *mut c_void,
        _pdw_advice: *mut u32,
    ) -> HRESULT {
        E_NOTIMPL
    }

    unsafe extern "system" fn hdrop_d_unadvise(
        _this: *mut HdropDataObject,
        _dw_advice: u32,
    ) -> HRESULT {
        E_NOTIMPL
    }

    unsafe extern "system" fn hdrop_enum_d_advise(
        _this: *mut HdropDataObject,
        _enum_advise_out: *mut *mut c_void,
    ) -> HRESULT {
        E_NOTIMPL
    }

    static DATA_OBJECT_VTABLE: DataObjectVTable = DataObjectVTable {
        query_interface: hdrop_query_interface,
        add_ref: hdrop_add_ref,
        release: hdrop_release,
        get_data: hdrop_get_data,
        get_data_here: hdrop_get_data_here,
        query_get_data: hdrop_query_get_data,
        get_canonical_format_etc: hdrop_get_canonical_format_etc,
        set_data: hdrop_set_data,
        enum_format_etc: hdrop_enum_format_etc,
        d_advise: hdrop_d_advise,
        d_unadvise: hdrop_d_unadvise,
        enum_d_advise: hdrop_enum_d_advise,
    };

    // ---- IDropSource ----

    #[repr(C)]
    struct CopyDropSource {
        vtable: *const DropSourceVTable,
        refs: AtomicU32,
    }

    #[repr(C)]
    struct DropSourceVTable {
        query_interface: unsafe extern "system" fn(
            *mut CopyDropSource,
            *const GUID,
            *mut *mut c_void,
        ) -> HRESULT,
        add_ref: unsafe extern "system" fn(*mut CopyDropSource) -> u32,
        release: unsafe extern "system" fn(*mut CopyDropSource) -> u32,
        query_continue_drag: unsafe extern "system" fn(*mut CopyDropSource, BOOL, u32) -> HRESULT,
        give_feedback: unsafe extern "system" fn(*mut CopyDropSource, u32, u32) -> HRESULT,
    }

    unsafe extern "system" fn drop_source_add_ref(this: *mut CopyDropSource) -> u32 {
        // SAFETY: `this` points to a `CopyDropSource` this module created with `Box::into_raw`
        // and keeps alive until its reference count reaches zero.
        unsafe { (*this).refs.fetch_add(1, Ordering::Relaxed) + 1 }
    }

    unsafe extern "system" fn drop_source_release(this: *mut CopyDropSource) -> u32 {
        // SAFETY: `this` points to a live `CopyDropSource`. The count only reaches zero once,
        // and the matching `Box::from_raw` frees exactly the allocation `Box::into_raw` made.
        unsafe {
            let previous = (*this).refs.fetch_sub(1, Ordering::AcqRel);
            if previous == 1 {
                drop(Box::from_raw(this));
            }
            previous.wrapping_sub(1)
        }
    }

    unsafe extern "system" fn drop_source_query_interface(
        this: *mut CopyDropSource,
        iid: *const GUID,
        out: *mut *mut c_void,
    ) -> HRESULT {
        // SAFETY: OLE only calls QueryInterface with valid `iid` and `out` pointers; the
        // dereferences read a GUID and store the interface pointer. `this` is a live object and
        // AddRef runs before the pointer escapes to the caller.
        unsafe {
            if iid.is_null() || out.is_null() {
                return E_INVALIDARG;
            }
            let requested = &*iid;
            if !guid_eq(requested, &IID_UNKNOWN) && !guid_eq(requested, &IID_IDROPSOURCE) {
                return E_NOINTERFACE;
            }
            (*this).refs.fetch_add(1, Ordering::Relaxed);
            *out = this as *mut c_void;
            S_OK
        }
    }

    unsafe extern "system" fn drop_source_query_continue_drag(
        _this: *mut CopyDropSource,
        f_escape: BOOL,
        grf_key_state: u32,
    ) -> HRESULT {
        if f_escape != 0 {
            return DRAGDROP_S_CANCEL;
        }
        if grf_key_state & MK_LBUTTON == 0 {
            return DRAGDROP_S_DROP;
        }
        S_OK
    }

    unsafe extern "system" fn drop_source_give_feedback(
        _this: *mut CopyDropSource,
        _effect: u32,
        _default_effect: u32,
    ) -> HRESULT {
        DRAGDROP_S_USEDEFAULTCURSORS
    }

    static DROP_SOURCE_VTABLE: DropSourceVTable = DropSourceVTable {
        query_interface: drop_source_query_interface,
        add_ref: drop_source_add_ref,
        release: drop_source_release,
        query_continue_drag: drop_source_query_continue_drag,
        give_feedback: drop_source_give_feedback,
    };

    /// Runs the OLE drag-and-drop session: builds the `IDataObject`/`IDropSource`, calls
    /// `DoDragDrop`, and releases everything. Blocks until the user drops or cancels.
    pub(super) fn run(paths: &[PathBuf]) -> std::io::Result<()> {
        let payload = encode_hdrop_bytes(paths);

        // SAFETY: `OleInitialize` is called once on this thread with a null reserved pointer.
        // `OleUninitialize` below is paired with it only when it returns `S_OK`.
        let ole_init = unsafe { OleInitialize(std::ptr::null()) };
        if ole_init != S_OK && ole_init != S_FALSE {
            return Err(std::io::Error::other(format!(
                "OleInitialize failed (HRESULT {:#x})",
                ole_init
            )));
        }

        let result = run_do_drag_drop(&payload);

        if ole_init == S_OK {
            // SAFETY: pairs with the successful `OleInitialize` on this same thread.
            unsafe { OleUninitialize() };
        }
        result
    }

    fn run_do_drag_drop(payload: &[u8]) -> std::io::Result<()> {
        // SAFETY: `Box::into_raw` yields valid `*mut` COM objects whose vtables keep them alive
        // through AddRef/Release; `DoDragDrop` only borrows them during the synchronous call, and
        // the final Release below drops this function's own reference.
        let data_object = Box::into_raw(Box::new(HdropDataObject {
            vtable: &raw const DATA_OBJECT_VTABLE,
            refs: AtomicU32::new(1),
            payload: payload.to_vec(),
        }));
        let drop_source = Box::into_raw(Box::new(CopyDropSource {
            vtable: &raw const DROP_SOURCE_VTABLE,
            refs: AtomicU32::new(1),
        }));

        let mut effect: DROPEFFECT = DROPEFFECT_NONE;
        // SAFETY: both pointers are live COM objects with initialized vtables, and `effect` is a
        // valid out parameter. `DoDragDrop` runs the modal drag loop on this thread.
        let hr = unsafe {
            DoDragDrop(
                data_object as *mut c_void,
                drop_source as *mut c_void,
                DROPEFFECT_COPY,
                &mut effect,
            )
        };

        // SAFETY: drop this function's reference to each object; the vtable's Release frees them
        // once the count reaches zero (OLE's own AddRef/Release are balanced by the drag loop).
        unsafe {
            hdrop_release(data_object);
            drop_source_release(drop_source);
        }

        if hr == DRAGDROP_S_CANCEL || hr < 0 {
            return Err(std::io::Error::other(format!(
                "DoDragDrop did not complete (HRESULT {:#x})",
                hr
            )));
        }
        Ok(())
    }

    #[cfg(test)]
    mod tests {
        use super::encode_hdrop_bytes;
        use std::ffi::OsStr;
        use std::os::windows::ffi::OsStrExt;
        use std::path::PathBuf;

        /// The UTF-16LE bytes of `text` followed by one NUL unit.
        fn wide(text: &str) -> Vec<u8> {
            let mut out = Vec::new();
            for unit in OsStr::new(text).encode_wide() {
                out.extend_from_slice(&unit.to_le_bytes());
            }
            out.extend_from_slice(&0u16.to_le_bytes());
            out
        }

        #[test]
        fn encode_hdrop_bytes_writes_dropfiles_header_then_wide_paths() {
            let paths = [PathBuf::from("C:\\Users\\me\\a b.txt")];
            let bytes = encode_hdrop_bytes(&paths);

            // 20-byte DROPFILES header: pFiles = 20, pt/fNC zero, fWide = 1.
            assert_eq!(&bytes[0..4], &20u32.to_le_bytes());
            assert_eq!(&bytes[4..12], &[0u8; 8]);
            assert_eq!(&bytes[12..16], &[0u8; 4]);
            assert_eq!(&bytes[16..20], &1u32.to_le_bytes());

            // Then the path as UTF-16LE + NUL, plus the final trailing NUL.
            let mut expected = Vec::new();
            expected.extend_from_slice(&wide("C:\\Users\\me\\a b.txt"));
            expected.extend_from_slice(&0u16.to_le_bytes());
            assert_eq!(bytes[20..], expected[..]);
            assert_eq!(bytes.len(), 20 + expected.len());
        }

        #[test]
        fn encode_hdrop_bytes_terminates_each_path_and_ends_with_a_nul() {
            let paths = [PathBuf::from("/tmp/one.txt"), PathBuf::from("/tmp/two.txt")];
            let bytes = encode_hdrop_bytes(&paths);

            let mut expected = Vec::new();
            expected.extend_from_slice(&wide("/tmp/one.txt"));
            expected.extend_from_slice(&wide("/tmp/two.txt"));
            expected.extend_from_slice(&0u16.to_le_bytes()); // final trailing NUL
            assert_eq!(bytes[20..], expected[..]);
        }

        #[test]
        fn encode_hdrop_bytes_encodes_non_ascii_as_utf16() {
            let paths = [PathBuf::from("/tmp/naïve ☃.txt")];
            let bytes = encode_hdrop_bytes(&paths);

            let mut expected = Vec::new();
            expected.extend_from_slice(&wide("/tmp/naïve ☃.txt"));
            expected.extend_from_slice(&0u16.to_le_bytes());
            assert_eq!(bytes[20..], expected[..]);
        }

        #[test]
        fn encode_hdrop_bytes_with_no_paths_is_just_the_header_and_nul() {
            let bytes = encode_hdrop_bytes(&[]);
            assert_eq!(bytes.len(), 22);
            assert_eq!(&bytes[0..4], &20u32.to_le_bytes());
            assert_eq!(&bytes[16..20], &1u32.to_le_bytes());
            assert_eq!(&bytes[20..22], &0u16.to_le_bytes()); // final trailing NUL
        }
    }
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
