//! Windows OLE drag-out (Explorer semantics).
//!
//! `start()` hands a Shell-created `IDataObject` (CF_HDROP) to `DoDragDrop`,
//! so Windows Explorer and any other drop target can accept the files. A
//! custom layered window follows the cursor with a real file icon, the
//! action/count text and a coloured frame (green = move, blue = copy).
//! OLE runs a nested message loop, so this call is BLOCKING and is made once
//! from the UI thread when the drag leaves our window.

use std::path::PathBuf;

/// On-screen (PHYSICAL PIXEL) geometry shared by the OLE layered window and
/// the in-window egui ghost. The egui side divides these by
/// `pixels_per_point`, so both render exactly the same size on any DPI.
pub const DRAG_W: f32 = 96.0;
pub const DRAG_H: f32 = 92.0;
pub const DRAG_ICON: f32 = 40.0;
/// Overall fade applied to both drag images (Windows-like translucent ghost).
pub const DRAG_OPACITY: f32 = 0.62;

/// Pre-rendered RGBA icon from the SAME Fluent glyph set the shell uses, so
/// the in-window ghost and the OLE image never show different artwork.
#[derive(Clone, Debug)]
pub struct DragIcon {
    pub rgba: Vec<u8>,
    pub w: u32,
    pub h: u32,
}

#[derive(Clone, Debug)]
pub struct ExternalDrop {
    pub paths: Vec<PathBuf>,
    pub screen: (i32, i32),
    pub copy: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct DragResult {
    /// True when the user released the button; false on Escape/cancel.
    pub dropped: bool,
    /// Effective mode at the drop: initial copy, Shift or right-button drag.
    pub copy: bool,
    /// `DROPEFFECT_*` reported by OLE, 0 when nothing accepted the drop.
    pub effect: u32,
    /// PHYSICAL screen pixel position captured on the drop frame.
    pub screen: (i32, i32),
}

#[cfg(not(windows))]
pub fn start(_paths: &[PathBuf], _initial_copy: bool, _icon: Option<DragIcon>) -> DragResult {
    DragResult { dropped: false, copy: false, effect: 0, screen: (0, 0) }
}

#[cfg(windows)]
mod win {
    use super::*;
    use std::cell::Cell;
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;
    use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
    use std::sync::OnceLock;
    use windows_sys::core::GUID;
    use windows_sys::Win32::Foundation::{HWND, POINT, RECT, SIZE};
    use windows_sys::Win32::Graphics::Gdi::{
        CreateBitmap, CreateCompatibleDC, CreateDIBSection, CreateFontW, CreatePen,
        CreateSolidBrush, DeleteDC, DeleteObject, DrawTextW, FillRect, GetDC,
        ReleaseDC, RoundRect, SelectObject, SetBkMode, SetTextColor, BITMAPINFO,
        BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION, DIB_RGB_COLORS,
        DT_END_ELLIPSIS, DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER, PS_SOLID,
        RGBQUAD, TRANSPARENT,
    };
    use windows_sys::Win32::System::Ole::{
        DoDragDrop, RegisterDragDrop, RevokeDragDrop,
        DROPEFFECT_COPY, DROPEFFECT_MOVE,
    };
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
    use windows_sys::Win32::UI::Shell::{
        CIDLData_CreateFromIDArray, ILFree, SHGetFileInfoW, SHParseDisplayName,
        SHFILEINFOW, SHGFI_ICON, SHGFI_LARGEICON,
    };
    use windows_sys::Win32::UI::Shell::Common::ITEMIDLIST;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateIconIndirect, CreateWindowExW, DestroyIcon, DestroyWindow, DrawIconEx,
        EnumWindows, GetCursorPos, GetParent, GetWindowRect, GetWindowTextW,
        GetWindowThreadProcessId, IsWindow, IsWindowVisible, ShowWindow, UpdateLayeredWindow,
        WindowFromPoint, DI_NORMAL, HICON,
        ICONINFO, WINDOW_EX_STYLE, WINDOW_STYLE,
    };

    const S_OK: i32 = 0;
    const E_NOINTERFACE: i32 = 0x8000_4002u32 as i32;
    const E_INVALIDARG: i32 = 0x8007_0057u32 as i32;
    const DRAGDROP_S_DROP: i32 = 0x0004_0100;
    const DRAGDROP_S_CANCEL: i32 = 0x0004_0101;
    const DRAGDROP_S_USEDEFAULTCURSORS: i32 = 0x0004_0102;
    const MK_LBUTTON: u32 = 0x1;
    const MK_RBUTTON: u32 = 0x2;
    const MK_SHIFT: u32 = 0x4;
    const VK_SHIFT: i32 = 0x10;
    const VK_ESCAPE: i32 = 0x1B;
    const WS_EX_LAYERED: WINDOW_EX_STYLE = 0x0008_0000;
    const WS_EX_TRANSPARENT: WINDOW_EX_STYLE = 0x0000_0020;
    const WS_EX_NOACTIVATE: WINDOW_EX_STYLE = 0x0800_0000;
    const WS_EX_TOOLWINDOW: WINDOW_EX_STYLE = 0x0000_0080;
    const WS_POPUP: WINDOW_STYLE = 0x8000_0000u32;
    const IMG_W: i32 = DRAG_W as i32;
    const IMG_H: i32 = DRAG_H as i32;
    const ICON_PX: i32 = DRAG_ICON as i32;
    const DROPEFFECT_NONE: u32 = 0;
    /// Transparent backdrop. Two extra marker colours become a soft shadow
    /// in `alphaize()`: the DIB is presented with ULW_ALPHA, so every pixel
    /// carries real per-pixel alpha instead of a single hard colour key.
    const KEY_COLOR: u32 = 0x00FF_00FF;
    // GDI writes a COLORREF into a 32-bit DIB with R and B swapped, so the
    // marker read back from DIB memory only equals the brush colour when
    // R == B. Both markers are deliberately palindromic for that reason.
    const SH_OUT: u32 = 0x0012_3412;
    const SH_IN: u32 = 0x0056_7856;
    const WS_EX_TOPMOST: WINDOW_EX_STYLE = 0x0000_0008;
    const SW_SHOW: i32 = 5;
    const ULW_ALPHA: u32 = 0x0000_0002;
    const AC_SRC_ALPHA: u8 = 0x01;
    const DT_CENTER: u32 = 0x0000_0001;

    const IID_IUNKNOWN: GUID = GUID::from_u128(0x00000000_0000_0000_C000_000000000046);
    const IID_IDROPSOURCE: GUID = GUID::from_u128(0x00000121_0000_0000_C000_000000000046);

    fn rgb(r: u8, g: u8, b: u8) -> u32 { (r as u32) | ((g as u32) << 8) | ((b as u32) << 16) }

    // `windows-sys` does not expose mouse capture in this version, but these
    // two Win32 calls are the linchpin of dragging a file/tab out of the
    // window, so declare them directly.
    extern "system" {
        fn SetCapture(h: HWND) -> HWND;
        fn ReleaseCapture() -> i32;
    }
    fn guid_eq(a: &GUID, b: &GUID) -> bool {
        a.data1 == b.data1 && a.data2 == b.data2 && a.data3 == b.data3 && a.data4 == b.data4
    }
    fn wide(s: &std::ffi::OsStr) -> Vec<u16> {
        s.encode_wide().chain(std::iter::once(0)).collect()
    }
    pub(super) fn cursor() -> (i32, i32) {
        let mut p = POINT { x: 0, y: 0 };
        unsafe { GetCursorPos(&mut p); }
        (p.x, p.y)
    }

    /// OS-level button state. Works while the pointer is outside our window;
    /// egui's own pointer state does not.
    pub(super) fn pointer_down() -> bool {
        const VK_LBUTTON: i32 = 0x01;
        const VK_RBUTTON: i32 = 0x02;
        unsafe {
            (GetAsyncKeyState(VK_LBUTTON) as u16 & 0x8000) != 0
                || (GetAsyncKeyState(VK_RBUTTON) as u16 & 0x8000) != 0
        }
    }

    /// 只认右键。分屏拖拽是右键手势，左键按住不能算数。
    pub(super) fn secondary_down() -> bool {
        const VK_RBUTTON: i32 = 0x02;
        unsafe { (GetAsyncKeyState(VK_RBUTTON) as u16 & 0x8000) != 0 }
    }

    /// CF_HDROP payload, kept as a documented reference and covered by unit
    /// tests. The live drag uses the Shell's own data object instead.
    #[allow(dead_code)]
    fn build_hdrop(paths: &[PathBuf]) -> Vec<u8> {
        let mut words: Vec<u16> = Vec::new();
        for p in paths { words.extend_from_slice(&wide(p.as_os_str())); }
        words.push(0);
        let tail: Vec<u8> = words.iter().flat_map(|u| u.to_le_bytes()).collect();
        let header = 20usize;
        let mut out = vec![0u8; header + tail.len()];
        out[0..4].copy_from_slice(&(header as u32).to_le_bytes());
        out[16..20].copy_from_slice(&1u32.to_le_bytes());
        out[header..].copy_from_slice(&tail);
        out
    }

    fn parse_hdrop_bytes(bytes: &[u8]) -> Vec<PathBuf> {
        if bytes.len() < 20 { return Vec::new(); }
        let header = u32::from_le_bytes(bytes[0..4].try_into().unwrap()) as usize;
        if header < 20 || header > bytes.len() { return Vec::new(); }
        let wide: Vec<u16> = bytes[header..].as_chunks::<2>().0.iter()
            .map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        let end = wide.windows(2).position(|w| w == [0, 0]).unwrap_or(wide.len());
        let text = String::from_utf16_lossy(&wide[..end]);
        text.split('\0').filter(|s| !s.is_empty()).map(PathBuf::from).collect()
    }

    fn external_drop_effect(valid_target: bool, copy: bool, allowed: bool) -> u32 {
        if !valid_target || !allowed { return DROPEFFECT_NONE; }
        if copy { DROPEFFECT_COPY } else { DROPEFFECT_MOVE }
    }

    fn clipboard_effect(cut: bool) -> u32 {
        if cut { DROPEFFECT_MOVE } else { DROPEFFECT_COPY }
    }

    fn clipboard_is_cut(effect: u32) -> bool {
        effect & DROPEFFECT_MOVE != 0
    }

    // ---------------------------------------------------------------------
    // System clipboard (CF_HDROP + Preferred DropEffect)
    // ---------------------------------------------------------------------

    const PREFERRED_DROP_EFFECT: &[u16] = &[
        b'P' as u16, b'r' as u16, b'e' as u16, b'f' as u16, b'e' as u16,
        b'r' as u16, b'r' as u16, b'e' as u16, b'd' as u16, b' ' as u16,
        b'D' as u16, b'r' as u16, b'o' as u16, b'p' as u16, b'E' as u16,
        b'f' as u16, b'f' as u16, b'e' as u16, b'c' as u16, b't' as u16, 0,
    ];

    pub(super) fn write_clipboard(paths: &[PathBuf], cut: bool) -> bool {
        use windows_sys::Win32::System::DataExchange::{
            CloseClipboard, EmptyClipboard, OpenClipboard, RegisterClipboardFormatW,
            SetClipboardData,
        };
        use windows_sys::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock};
        if paths.is_empty() { return false; }
        let hdrop = build_hdrop(paths);
        let effect = clipboard_effect(cut);
        unsafe {
            if OpenClipboard(std::ptr::null_mut()) == 0 { return false; }
            let _ = EmptyClipboard();
            let mem = GlobalAlloc(GMEM_FLAGS, hdrop.len());
            if mem.is_null() { CloseClipboard(); return false; }
            let p = GlobalLock(mem) as *mut u8;
            if p.is_null() { CloseClipboard(); return false; }
            std::ptr::copy_nonoverlapping(hdrop.as_ptr(), p, hdrop.len());
            GlobalUnlock(mem);
            if SetClipboardData(CF_HDROP as u32, mem).is_null() { CloseClipboard(); return false; }

            let fmt = RegisterClipboardFormatW(PREFERRED_DROP_EFFECT.as_ptr());
            if fmt != 0 {
                let mem = GlobalAlloc(GMEM_FLAGS, 4);
                if !mem.is_null() {
                    let p = GlobalLock(mem) as *mut u32;
                    if !p.is_null() {
                        *p = effect;
                        GlobalUnlock(mem);
                        SetClipboardData(fmt, mem);
                    }
                }
            }
            CloseClipboard();
        }
        true
    }

    pub(super) fn read_clipboard() -> Option<(Vec<PathBuf>, bool)> {
        use windows_sys::Win32::System::DataExchange::{
            CloseClipboard, GetClipboardData, IsClipboardFormatAvailable, OpenClipboard,
            RegisterClipboardFormatW,
        };
        unsafe {
            if IsClipboardFormatAvailable(CF_HDROP as u32) == 0 { return None; }
            if OpenClipboard(std::ptr::null_mut()) == 0 { return None; }
            let handle = GetClipboardData(CF_HDROP as u32);
            let paths = if handle.is_null() {
                Vec::new()
            } else {
                let p = GlobalLock(handle) as *const u8;
                if p.is_null() {
                    Vec::new()
                } else {
                    let n = windows_sys::Win32::System::Memory::GlobalSize(handle);
                    let out = parse_hdrop_bytes(std::slice::from_raw_parts(p, n));
                    GlobalUnlock(handle);
                    out
                }
            };
            let fmt = RegisterClipboardFormatW(PREFERRED_DROP_EFFECT.as_ptr());
            let cut = if fmt != 0 {
                let h = GetClipboardData(fmt);
                if h.is_null() { false } else {
                    let p = GlobalLock(h) as *const u32;
                    let v = if p.is_null() { 0 } else { *p };
                    if !p.is_null() { GlobalUnlock(h); }
                    clipboard_is_cut(v)
                }
            } else { false };
            CloseClipboard();
            if paths.is_empty() { None } else { Some((paths, cut)) }
        }
    }

    // ---------------------------------------------------------------------
    // External drop target (Explorer -> ZenFile)
    // ---------------------------------------------------------------------

    #[derive(Clone, Debug, Default)]
    struct ExternalDragState {
        paths: Vec<PathBuf>,
    }

    static EXTERNAL_DROPS: OnceLock<std::sync::Mutex<Vec<ExternalDrop>>> = OnceLock::new();
    static EXTERNAL_HOVER: OnceLock<AtomicI64> = OnceLock::new();
    static EXTERNAL_HOVER_VALID: AtomicBool = AtomicBool::new(false);
    static EXTERNAL_DRAG: OnceLock<std::sync::Mutex<Option<ExternalDragState>>> = OnceLock::new();
    static EXTERNAL_DRAG_VALID: AtomicBool = AtomicBool::new(false);
    static EXTERNAL_DROP_OK: AtomicBool = AtomicBool::new(false);
/// 本模块是否抓过窗口捕获；只在自己抓过时才允许释放。
static CAPTURED: AtomicBool = AtomicBool::new(false);
    static EXTERNAL_TARGET: std::sync::Mutex<Option<(isize, u32, usize)>> =
        std::sync::Mutex::new(None);

    fn external_queue() -> &'static std::sync::Mutex<Vec<ExternalDrop>> {
        EXTERNAL_DROPS.get_or_init(|| std::sync::Mutex::new(Vec::new()))
    }
    fn external_hover() -> &'static AtomicI64 {
        EXTERNAL_HOVER.get_or_init(|| AtomicI64::new(0))
    }
    fn set_external_hover(point: Option<(i32, i32)>) -> bool {
        if let Some((x, y)) = point {
            let packed = ((y as i64) << 32) | (x as u32 as i64);
            let changed = !EXTERNAL_HOVER_VALID.load(Ordering::Relaxed)
                || external_hover().load(Ordering::Relaxed) != packed;
            external_hover().store(packed, Ordering::Relaxed);
            EXTERNAL_HOVER_VALID.store(true, Ordering::Relaxed);
            changed
        } else {
            EXTERNAL_HOVER_VALID.swap(false, Ordering::Relaxed)
        }
    }
    fn external_drag() -> &'static std::sync::Mutex<Option<ExternalDragState>> {
        EXTERNAL_DRAG.get_or_init(|| std::sync::Mutex::new(None))
    }
    fn external_drag_valid() -> bool {
        EXTERNAL_DRAG_VALID.load(Ordering::Relaxed)
    }

    pub fn take_external_drops() -> Vec<ExternalDrop> {
        external_queue().lock().map(|mut q| std::mem::take(&mut *q)).unwrap_or_default()
    }

    pub fn external_hover_point() -> Option<(i32, i32)> {
        if !EXTERNAL_HOVER_VALID.load(Ordering::Relaxed) { return None; }
        let packed = external_hover().load(Ordering::Relaxed);
        Some((packed as u32 as i32, (packed >> 32) as u32 as i32))
    }

    pub fn set_external_drop_ok(ok: bool) {
        EXTERNAL_DROP_OK.store(ok, Ordering::Relaxed);
    }
    fn external_drop_ok() -> bool {
        EXTERNAL_DROP_OK.load(Ordering::Relaxed)
    }

    thread_local! {
        static OLE_READY: Cell<bool> = const { Cell::new(false) };
    }

    fn ensure_ole_initialized() -> Result<(), String> {
        OLE_READY.with(|ready| {
            if ready.get() { return Ok(()); }
            let hr = unsafe { windows_sys::Win32::System::Ole::OleInitialize(std::ptr::null()) };
            if hr < 0 {
                Err(format!("OleInitialize failed: 0x{:08X}", hr as u32))
            } else {
                ready.set(true);
                Ok(())
            }
        })
    }

    fn drop_diag(stage: &str, detail: impl FnOnce() -> String) {
        static PATH: OnceLock<Option<std::path::PathBuf>> = OnceLock::new();
        let Some(path) = PATH.get_or_init(|| {
            std::env::var_os("ZF_DROP_DIAG")
                .map(|_| std::env::temp_dir().join("zenfile-drop-diag.log"))
        }) else { return; };
        use std::io::Write as _;
        if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
            let _ = writeln!(file, "pid={} {stage} {}", std::process::id(), detail());
        }
    }

    #[repr(C)]
    struct DropTarget {
        vtbl: *const DropTargetVtbl,
        refs: u32,
    }
    #[repr(C)]
    struct DropTargetVtbl {
        qi: unsafe extern "system" fn(*mut DropTarget, *const GUID, *mut *mut c_void) -> i32,
        add_ref: unsafe extern "system" fn(*mut DropTarget) -> u32,
        release: unsafe extern "system" fn(*mut DropTarget) -> u32,
        drag_enter: unsafe extern "system" fn(
            *mut DropTarget, *mut c_void, u32, *const windows_sys::Win32::Foundation::POINTL,
            *mut u32) -> i32,
        drag_over: unsafe extern "system" fn(
            *mut DropTarget, u32, *const windows_sys::Win32::Foundation::POINTL,
            *mut u32) -> i32,
        drag_leave: unsafe extern "system" fn(*mut DropTarget) -> i32,
        drop: unsafe extern "system" fn(
            *mut DropTarget, *mut c_void, u32, *const windows_sys::Win32::Foundation::POINTL,
            *mut u32) -> i32,
    }

    const IID_IDROPTARGET: GUID = GUID::from_u128(0x00000122_0000_0000_C000_000000000046);

    unsafe fn read_hdrop(data_obj: *mut c_void) -> Option<Vec<PathBuf>> {
        use windows_sys::Win32::System::Com::STGMEDIUM;
        use windows_sys::Win32::System::Ole::ReleaseStgMedium;
        if data_obj.is_null() { return None; }
        let fmt = hdrop_formatetc();
        let mut medium: STGMEDIUM = std::mem::zeroed();
        let vtbl = *(data_obj as *mut *const DataObjectVtbl);
        let get_data = (*vtbl).get_data;
        if get_data(data_obj as *mut DataObject, &fmt, &mut medium) < 0 { return None; }
        let p = GlobalLock(medium.u.hGlobal) as *const u8;
        let paths = if p.is_null() {
            Vec::new()
        } else {
            let n = windows_sys::Win32::System::Memory::GlobalSize(medium.u.hGlobal);
            let bytes = std::slice::from_raw_parts(p, n);
            let out = parse_hdrop_bytes(bytes);
            GlobalUnlock(medium.u.hGlobal);
            out
        };
        ReleaseStgMedium(&mut medium);
        if paths.is_empty() { None } else { Some(paths) }
    }

    unsafe extern "system" fn target_qi(
        this: *mut DropTarget, iid: *const GUID, out: *mut *mut c_void,
    ) -> i32 {
        if out.is_null() { return E_INVALIDARG; }
        *out = std::ptr::null_mut();
        if this.is_null() || iid.is_null() { return E_INVALIDARG; }
        if guid_eq(&*iid, &IID_IUNKNOWN) || guid_eq(&*iid, &IID_IDROPTARGET) {
            *out = this as *mut c_void;
            (*this).refs = (*this).refs.wrapping_add(1);
            return S_OK;
        }
        E_NOINTERFACE
    }
    unsafe extern "system" fn target_add_ref(this: *mut DropTarget) -> u32 {
        if this.is_null() { return 0; }
        (*this).refs = (*this).refs.wrapping_add(1);
        (*this).refs
    }
    unsafe extern "system" fn target_release(this: *mut DropTarget) -> u32 {
        if this.is_null() { return 0; }
        (*this).refs = (*this).refs.saturating_sub(1);
        (*this).refs
    }

    fn key_state_copy(keys: u32) -> bool {
        // MK_CONTROL = 8, MK_SHIFT = 4. Shift means copy for a cross-volume
        // shell drag; Ctrl is the explicit copy modifier.
        keys & (4 | 8) != 0
    }

    unsafe extern "system" fn target_drag_enter(
        this: *mut DropTarget, data_obj: *mut c_void, keys: u32,
        pt: *const windows_sys::Win32::Foundation::POINTL, effect: *mut u32,
    ) -> i32 {
        if this.is_null() || effect.is_null() { return E_INVALIDARG; }
        if !pt.is_null() && set_external_hover(Some(((*pt).x, (*pt).y))) {
            crate::tray::wake_ui();
        }
        let paths = read_hdrop(data_obj);
        let valid = paths.is_some();
        let count = paths.as_ref().map_or(0, Vec::len);
        EXTERNAL_DRAG_VALID.store(valid, Ordering::Relaxed);
        set_external_drop_ok(valid);
        if let Ok(mut state) = external_drag().lock() {
            *state = Some(ExternalDragState { paths: paths.unwrap_or_default() });
        }
        *effect = external_drop_effect(valid, key_state_copy(keys), true);
        drop_diag("enter", || format!("valid={valid} files={count}"));
        S_OK
    }
    unsafe extern "system" fn target_drag_over(
        this: *mut DropTarget, _keys: u32,
        pt: *const windows_sys::Win32::Foundation::POINTL, effect: *mut u32,
    ) -> i32 {
        if this.is_null() || effect.is_null() { return E_INVALIDARG; }
        if !pt.is_null() && set_external_hover(Some(((*pt).x, (*pt).y))) {
            crate::tray::wake_ui();
        }
        *effect = external_drop_effect(
            external_drag_valid(), key_state_copy(_keys), external_drop_ok());
        drop_diag("over", || format!("effect={}", *effect));
        S_OK
    }
    unsafe extern "system" fn target_drag_leave(this: *mut DropTarget) -> i32 {
        if this.is_null() { return E_INVALIDARG; }
        set_external_hover(None);
        EXTERNAL_DRAG_VALID.store(false, Ordering::Relaxed);
        if let Ok(mut state) = external_drag().lock() { *state = None; }
        set_external_drop_ok(false);
        drop_diag("leave", || "cancelled".into());
        S_OK
    }
    unsafe extern "system" fn target_drop(
        this: *mut DropTarget, data_obj: *mut c_void, keys: u32,
        pt: *const windows_sys::Win32::Foundation::POINTL, effect: *mut u32,
    ) -> i32 {
        if this.is_null() || effect.is_null() { return E_INVALIDARG; }
        let paths = read_hdrop(data_obj).or_else(|| {
            external_drag().lock().ok().and_then(|s| s.as_ref().map(|d| d.paths.clone()))
        }).filter(|p| !p.is_empty());
        let screen = if pt.is_null() { cursor() } else { ((*pt).x, (*pt).y) };
        let valid = paths.is_some();
        let count = paths.as_ref().map_or(0, Vec::len);
        let allowed = external_drop_ok();
        if let Some(paths) = paths {
            if let Ok(mut q) = external_queue().lock() {
                q.push(ExternalDrop { paths, screen, copy: key_state_copy(keys) });
            }
        }
        set_external_hover(None);
        EXTERNAL_DRAG_VALID.store(false, Ordering::Relaxed);
        if let Ok(mut state) = external_drag().lock() { *state = None; }
        set_external_drop_ok(false);
        *effect = external_drop_effect(valid, key_state_copy(keys), allowed);
        drop_diag("drop", || format!("valid={valid} files={count} allowed={allowed}"));
        S_OK
    }

    static DROP_TARGET_VTBL: DropTargetVtbl = DropTargetVtbl {
        qi: target_qi, add_ref: target_add_ref, release: target_release,
        drag_enter: target_drag_enter, drag_over: target_drag_over,
        drag_leave: target_drag_leave, drop: target_drop,
    };

    /// Whether the previous target can be released and replaced. A failed
    /// revoke is safe to ignore only after the HWND was destroyed or reused by
    /// another owner; a live same-owner registration still owns its target.
    fn should_replace_drop_target(
        revoked_ok: bool,
        window_exists: bool,
        same_owner_pid: bool,
    ) -> bool {
        revoked_ok || !window_exists || !same_owner_pid
    }

    /// Register once on the root HWND. winit's own target is revoked first
    /// because its QueryInterface panics; ours answers IUnknown/IDropTarget.
    pub(super) fn install_drop_target(hwnd: HWND) -> Result<(), String> {
        const DRAGDROP_E_NOTREGISTERED: i32 = 0x8004_0100u32 as i32;
        if hwnd.is_null() { return Err("null drop-target HWND".into()); }
        ensure_ole_initialized()?;
        let mut slot = EXTERNAL_TARGET.lock()
            .map_err(|_| "drop-target slot mutex poisoned".to_owned())?;
        if let Some((registered_hwnd, owner_pid, _)) = *slot {
            if registered_hwnd == hwnd as isize { return Ok(()); }
            let old = registered_hwnd as HWND;
            let revoke_hr = unsafe { RevokeDragDrop(old) };
            let revoked = revoke_hr >= 0;
            let window_alive = unsafe { IsWindow(old) } != 0;
            let mut current_pid = 0u32;
            unsafe { GetWindowThreadProcessId(old, &mut current_pid); }
            if !should_replace_drop_target(revoked, window_alive, current_pid == owner_pid) {
                return Err(format!("cannot replace live drop target: 0x{:08X}", revoke_hr as u32));
            }
            if let Some((_, _, obj)) = slot.take() {
                // SAFETY: revoke succeeded, or the old HWND was destroyed or
                // reused by another owner, so the old registration is gone.
                unsafe { drop(Box::from_raw(obj as *mut DropTarget)); }
            }
        }
        let revoke_hr = unsafe { RevokeDragDrop(hwnd) };
        if revoke_hr < 0 && revoke_hr != DRAGDROP_E_NOTREGISTERED {
            return Err(format!("RevokeDragDrop failed: 0x{:08X}", revoke_hr as u32));
        }
        let mut owner_pid = 0u32;
        unsafe { GetWindowThreadProcessId(hwnd, &mut owner_pid); }
        if owner_pid == 0 { return Err("drop-target HWND has no owner".into()); }
        let obj = Box::into_raw(Box::new(DropTarget {
            vtbl: &DROP_TARGET_VTBL, refs: 1,
        }));
        let hr = unsafe { RegisterDragDrop(hwnd, obj as *mut c_void) };
        if hr < 0 {
            // SAFETY: failed registration did not take an OLE reference.
            unsafe { drop(Box::from_raw(obj)); }
            drop_diag("register_failed", || format!("hr=0x{:08X}", hr as u32));
            return Err(format!("RegisterDragDrop failed: 0x{:08X}", hr as u32));
        }
        *slot = Some((hwnd as isize, owner_pid, obj as usize));
        drop_diag("register_ok", || format!("hwnd={:#x} pid={owner_pid}", hwnd as isize));
        Ok(())
    }

    // ---------------------------------------------------------------------
    // Shell IDataObject
    // ---------------------------------------------------------------------
    /// Reference implementation kept for diagnostics. The live drag uses
    /// `hdrop_data_object` below, which serves CF_HDROP directly.
    #[allow(dead_code)]
    fn shell_data_object(paths: &[PathBuf]) -> Option<*mut c_void> {
        let mut pidls: Vec<*mut ITEMIDLIST> = Vec::new();
        for p in paths {
            let w = wide(p.as_os_str());
            let mut pidl: *mut ITEMIDLIST = std::ptr::null_mut();
            let hr = unsafe {
                SHParseDisplayName(w.as_ptr(), std::ptr::null_mut(), &mut pidl, 0,
                                   std::ptr::null_mut())
            };
            if hr != S_OK || pidl.is_null() {
                for q in &pidls { unsafe { ILFree(*q); } }
                return None;
            }
            pidls.push(pidl);
        }
        let mut obj: *mut c_void = std::ptr::null_mut();
        let hr = unsafe {
            CIDLData_CreateFromIDArray(
                std::ptr::null(), pidls.len() as u32,
                pidls.as_ptr() as *const *const ITEMIDLIST, &mut obj)
        };
        for q in &pidls { unsafe { ILFree(*q); } }
        if hr == S_OK && !obj.is_null() { Some(obj) } else { None }
    }

    // ---------------------------------------------------------------------
    // Explicit CF_HDROP IDataObject
    //
    // `CIDLData_CreateFromIDArray(NULL, ...)` exposes Shell PIDL formats but
    // its delayed CF_HDROP rendering is not reliably marshalled to another
    // process, so Explorer / the desktop answer DROPEFFECT_NONE (the "no
    // drop" cursor). A real CF_HDROP payload is what every shell-style drop
    // target accepts, so we serve it directly from an HGLOBAL.
    // ---------------------------------------------------------------------
    const IID_IDATAOBJECT: GUID = GUID::from_u128(0x0000010e_0000_0000_c000_000000000046);
    const IID_IENUMFORMATETC: GUID = GUID::from_u128(0x00000103_0000_0000_C000_000000000046);
    const E_NOTIMPL: i32 = 0x8000_4001u32 as i32;
    const E_OUTOFMEMORY: i32 = 0x8007_000Eu32 as i32;
    const DV_E_FORMATETC: i32 = 0x8004_0064u32 as i32;
    const DATA_S_SAMEFORMATETC: i32 = 0x0004_0130;
    const OLE_E_ADVISENOTSUPPORTED: i32 = 0x8004_0003u32 as i32;
    const S_FALSE: i32 = 1;
    const GMEM_FLAGS: u32 = 0x0002 | 0x0040; // MOVEABLE | ZEROINIT

    use windows_sys::Win32::Foundation::{GlobalFree, HGLOBAL};
    use windows_sys::Win32::System::Com::{
        DVASPECT_CONTENT, FORMATETC, STGMEDIUM, TYMED_HGLOBAL,
    };
    use windows_sys::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock};
    use windows_sys::Win32::System::Ole::CF_HDROP;

    fn hdrop_formatetc() -> FORMATETC {
        FORMATETC {
            cfFormat: CF_HDROP,
            ptd: std::ptr::null_mut(),
            dwAspect: DVASPECT_CONTENT,
            lindex: -1,
            tymed: TYMED_HGLOBAL as u32,
        }
    }

    #[repr(C)]
    struct DataObject {
        vtbl: *const DataObjectVtbl,
        refs: u32,
        hdrop: Vec<u8>,
    }
    #[repr(C)]
    struct DataObjectVtbl {
        qi: unsafe extern "system" fn(*mut DataObject, *const GUID, *mut *mut c_void) -> i32,
        add_ref: unsafe extern "system" fn(*mut DataObject) -> u32,
        release: unsafe extern "system" fn(*mut DataObject) -> u32,
        get_data: unsafe extern "system" fn(*mut DataObject, *const FORMATETC, *mut STGMEDIUM) -> i32,
        get_data_here: unsafe extern "system" fn(*mut DataObject, *const FORMATETC, *mut STGMEDIUM) -> i32,
        query_get_data: unsafe extern "system" fn(*mut DataObject, *const FORMATETC) -> i32,
        canonical: unsafe extern "system" fn(*mut DataObject, *const FORMATETC, *mut FORMATETC) -> i32,
        set_data: unsafe extern "system" fn(*mut DataObject, *const FORMATETC, *mut STGMEDIUM, i32) -> i32,
        enum_format: unsafe extern "system" fn(*mut DataObject, u32, *mut *mut c_void) -> i32,
        dadvise: unsafe extern "system" fn(*mut DataObject, *const FORMATETC, u32, *mut c_void, *mut u32) -> i32,
        dunadvise: unsafe extern "system" fn(*mut DataObject, u32) -> i32,
        enum_dadvise: unsafe extern "system" fn(*mut DataObject, *mut *mut c_void) -> i32,
    }

    unsafe extern "system" fn data_qi(
        this: *mut DataObject, iid: *const GUID, out: *mut *mut c_void,
    ) -> i32 {
        if out.is_null() { return E_INVALIDARG; }
        *out = std::ptr::null_mut();
        if this.is_null() || iid.is_null() { return E_INVALIDARG; }
        if guid_eq(&*iid, &IID_IUNKNOWN) || guid_eq(&*iid, &IID_IDATAOBJECT) {
            *out = this as *mut c_void;
            (*this).refs = (*this).refs.wrapping_add(1);
            return S_OK;
        }
        E_NOINTERFACE
    }
    unsafe extern "system" fn data_add_ref(this: *mut DataObject) -> u32 {
        if this.is_null() { return 0; }
        (*this).refs = (*this).refs.wrapping_add(1);
        (*this).refs
    }
    // `run()` owns the box; Release never frees (avoids a UAF inside OLE's
    // nested loop).
    unsafe extern "system" fn data_release(this: *mut DataObject) -> u32 {
        if this.is_null() { return 0; }
        (*this).refs = (*this).refs.saturating_sub(1).max(1);
        (*this).refs
    }
    unsafe extern "system" fn data_get_data(
        this: *mut DataObject, fmt: *const FORMATETC, medium: *mut STGMEDIUM,
    ) -> i32 {
        if this.is_null() || fmt.is_null() || medium.is_null() { return E_INVALIDARG; }
        let f = &*fmt;
        if f.cfFormat != CF_HDROP || (f.tymed & TYMED_HGLOBAL as u32) == 0 {
            return DV_E_FORMATETC;
        }
        let bytes = &(*this).hdrop;
        let h: HGLOBAL = GlobalAlloc(GMEM_FLAGS, bytes.len());
        if h.is_null() { return E_OUTOFMEMORY; }
        let ptr = GlobalLock(h) as *mut u8;
        if ptr.is_null() {
            GlobalFree(h);
            return E_OUTOFMEMORY;
        }
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr, bytes.len());
        GlobalUnlock(h);
        (*medium).tymed = TYMED_HGLOBAL as u32;
        (*medium).u.hGlobal = h;
        (*medium).pUnkForRelease = std::ptr::null_mut();
        S_OK
    }
    unsafe extern "system" fn data_query_get_data(
        _this: *mut DataObject, fmt: *const FORMATETC,
    ) -> i32 {
        if fmt.is_null() { return E_INVALIDARG; }
        let f = &*fmt;
        if f.cfFormat == CF_HDROP && (f.tymed & TYMED_HGLOBAL as u32) != 0 {
            S_OK
        } else {
            DV_E_FORMATETC
        }
    }
    unsafe extern "system" fn data_canonical(
        _this: *mut DataObject, fmt: *const FORMATETC, out: *mut FORMATETC,
    ) -> i32 {
        if fmt.is_null() || out.is_null() { return E_INVALIDARG; }
        *out = hdrop_formatetc();
        DATA_S_SAMEFORMATETC
    }
    unsafe extern "system" fn data_get_data_here(
        _this: *mut DataObject, _fmt: *const FORMATETC, _medium: *mut STGMEDIUM,
    ) -> i32 { E_NOTIMPL }
    unsafe extern "system" fn data_set_data(
        _this: *mut DataObject, _fmt: *const FORMATETC, _medium: *mut STGMEDIUM, _release: i32,
    ) -> i32 { E_NOTIMPL }
    unsafe extern "system" fn data_enum_format(
        _this: *mut DataObject, dir: u32, out: *mut *mut c_void,
    ) -> i32 {
        if out.is_null() { return E_INVALIDARG; }
        *out = std::ptr::null_mut();
        // DATADIR_GET = 1. Anything else has no formats to enumerate.
        if dir != 1 { return E_NOTIMPL; }
        let e = Box::into_raw(Box::new(EnumFormat {
            vtbl: &ENUM_VTBL, refs: 1, index: 0,
        }));
        *out = e as *mut c_void;
        S_OK
    }
    unsafe extern "system" fn data_dadvise(
        _this: *mut DataObject, _fmt: *const FORMATETC, _advf: u32,
        _sink: *mut c_void, _conn: *mut u32,
    ) -> i32 { OLE_E_ADVISENOTSUPPORTED }
    unsafe extern "system" fn data_dunadvise(_this: *mut DataObject, _conn: u32) -> i32 {
        OLE_E_ADVISENOTSUPPORTED
    }
    unsafe extern "system" fn data_enum_dadvise(
        _this: *mut DataObject, out: *mut *mut c_void,
    ) -> i32 {
        if !out.is_null() { *out = std::ptr::null_mut(); }
        OLE_E_ADVISENOTSUPPORTED
    }

    static DATA_VTBL: DataObjectVtbl = DataObjectVtbl {
        qi: data_qi, add_ref: data_add_ref, release: data_release,
        get_data: data_get_data, get_data_here: data_get_data_here,
        query_get_data: data_query_get_data, canonical: data_canonical,
        set_data: data_set_data, enum_format: data_enum_format,
        dadvise: data_dadvise, dunadvise: data_dunadvise,
        enum_dadvise: data_enum_dadvise,
    };

    fn hdrop_data_object(paths: &[PathBuf]) -> *mut c_void {
        let obj = Box::into_raw(Box::new(DataObject {
            vtbl: &DATA_VTBL, refs: 1, hdrop: build_hdrop(paths),
        }));
        obj as *mut c_void
    }

    // One-element IEnumFORMATETC so a drop target can discover CF_HDROP
    // instead of having to guess and call QueryGetData directly.
    #[repr(C)]
    struct EnumFormat { vtbl: *const EnumVtbl, refs: u32, index: u32 }
    #[repr(C)]
    struct EnumVtbl {
        qi: unsafe extern "system" fn(*mut EnumFormat, *const GUID, *mut *mut c_void) -> i32,
        add_ref: unsafe extern "system" fn(*mut EnumFormat) -> u32,
        release: unsafe extern "system" fn(*mut EnumFormat) -> u32,
        next: unsafe extern "system" fn(*mut EnumFormat, u32, *mut FORMATETC, *mut u32) -> i32,
        skip: unsafe extern "system" fn(*mut EnumFormat, u32) -> i32,
        reset: unsafe extern "system" fn(*mut EnumFormat) -> i32,
        clone: unsafe extern "system" fn(*mut EnumFormat, *mut *mut c_void) -> i32,
    }
    unsafe extern "system" fn enum_qi(
        this: *mut EnumFormat, iid: *const GUID, out: *mut *mut c_void,
    ) -> i32 {
        if out.is_null() { return E_INVALIDARG; }
        *out = std::ptr::null_mut();
        if this.is_null() || iid.is_null() { return E_INVALIDARG; }
        if guid_eq(&*iid, &IID_IUNKNOWN) || guid_eq(&*iid, &IID_IENUMFORMATETC) {
            *out = this as *mut c_void;
            (*this).refs = (*this).refs.wrapping_add(1);
            return S_OK;
        }
        E_NOINTERFACE
    }
    unsafe extern "system" fn enum_add_ref(this: *mut EnumFormat) -> u32 {
        if this.is_null() { return 0; }
        (*this).refs = (*this).refs.wrapping_add(1);
        (*this).refs
    }
    unsafe extern "system" fn enum_release(this: *mut EnumFormat) -> u32 {
        if this.is_null() { return 0; }
        (*this).refs = (*this).refs.saturating_sub(1);
        let n = (*this).refs;
        if n == 0 { drop(Box::from_raw(this)); }
        n
    }
    unsafe extern "system" fn enum_next(
        this: *mut EnumFormat, celt: u32, rgelt: *mut FORMATETC, fetched: *mut u32,
    ) -> i32 {
        if this.is_null() || rgelt.is_null() { return E_INVALIDARG; }
        if !fetched.is_null() { *fetched = 0; }
        if (*this).index == 0 && celt >= 1 {
            *rgelt = hdrop_formatetc();
            (*this).index = 1;
            if !fetched.is_null() { *fetched = 1; }
            return S_OK;
        }
        S_FALSE
    }
    unsafe extern "system" fn enum_skip(this: *mut EnumFormat, celt: u32) -> i32 {
        if this.is_null() { return E_INVALIDARG; }
        (*this).index = ((*this).index as u64 + celt as u64).min(1) as u32;
        if (*this).index == 1 && celt > 0 { S_FALSE } else { S_OK }
    }
    unsafe extern "system" fn enum_reset(this: *mut EnumFormat) -> i32 {
        if this.is_null() { return E_INVALIDARG; }
        (*this).index = 0;
        S_OK
    }
    unsafe extern "system" fn enum_clone(
        this: *mut EnumFormat, out: *mut *mut c_void,
    ) -> i32 {
        if out.is_null() { return E_INVALIDARG; }
        *out = std::ptr::null_mut();
        if this.is_null() { return E_INVALIDARG; }
        let e = Box::into_raw(Box::new(EnumFormat {
            vtbl: &ENUM_VTBL, refs: 1, index: (*this).index,
        }));
        *out = e as *mut c_void;
        S_OK
    }
    static ENUM_VTBL: EnumVtbl = EnumVtbl {
        qi: enum_qi, add_ref: enum_add_ref, release: enum_release,
        next: enum_next, skip: enum_skip, reset: enum_reset, clone: enum_clone,
    };

    /// Locate this process's largest visible top-level window without sending
    /// cross-process `WM_GETTEXT` messages.
    #[repr(C)]
    struct FindState { pid: u32, hwnd: HWND, area: i64 }
    unsafe extern "system" fn find_main(h: HWND, l: isize) -> i32 {
        let st = &mut *(l as *mut FindState);
        let mut pid = 0u32;
        GetWindowThreadProcessId(h, &mut pid);
        if pid == st.pid && IsWindowVisible(h) != 0 {
            let mut r: RECT = std::mem::zeroed();
            if GetWindowRect(h, &mut r) != 0 {
                // 辅助消息窗 / tooltip 只有 16x16，不能当根窗口。
                if (r.right - r.left) < 200 || (r.bottom - r.top) < 150 { return 1; }
                let a = (r.right - r.left) as i64 * (r.bottom - r.top) as i64;
                if a > st.area { st.area = a; st.hwnd = h; }
            }
        }
        1
    }
    // 多开窗口 = 多个独立进程，每个进程都有自己的根窗口；辅助消息窗口
    // 只有 16x16，App 启动早期根窗口可能还没显示。OnceLock 缓存会把一个
    // 错的 / 空的句柄锁死，导致 SetCapture 与 cursor_outside_window 长期
    // 失效，标签拖不出新窗口、跨窗口投送也失效。改为按 pid 实时枚举。
    fn main_hwnd() -> HWND {
        unsafe {
            let mut st = FindState {
                pid: windows_sys::Win32::System::Threading::GetCurrentProcessId(),
                hwnd: std::ptr::null_mut(), area: 0,
            };
            EnumWindows(Some(find_main), &mut st as *mut FindState as isize);
            st.hwnd
        }
    }

    /// 物理屏幕坐标处是否落在「另一个 ZenFile 进程」的顶层窗口上。
    /// 返回那个进程的 pid，用于把拖出的标签投送成它的新标签。
    pub fn other_zenfile_window_at(x: i32, y: i32) -> Option<u32> {
        unsafe {
            let pt = POINT { x, y };
            let mut h = WindowFromPoint(pt);
            if h.is_null() { return None; }
            // 上升到顶层窗口（WindowFromPoint 可能返回子窗口）。
            for _ in 0..8 {
                let parent = GetParent(h);
                if parent.is_null() { break; }
                h = parent;
            }
            let mut pid = 0u32;
            GetWindowThreadProcessId(h, &mut pid);
            let me = windows_sys::Win32::System::Threading::GetCurrentProcessId();
            if pid == 0 || pid == me { return None; }
            let mut buf = [0u16; 128];
            let n = GetWindowTextW(h, buf.as_mut_ptr(), buf.len() as i32);
            if n <= 0 { return None; }
            let title = String::from_utf16_lossy(&buf[..n as usize]);
            // 主窗口标题是 "ZenFile"，拖出来的独立窗口是
            // "ZenFile — <目录名>"（App::new 里按 detached 路径改标题）。
            // 只认全等会把所有 detached 窗口漏掉，跨窗口标签投送因此
            // 永远失败；这里按前缀匹配，同时排除菜单等其它 ZenFile 窗口。
            if !crate::edition::owns_title(&title) {
                return None;
            }
            Some(pid)
        }
    }

    /// Physical-screen test: independent of egui's logical coordinate space
    /// and DPI scaling. True once the pointer leaves our main window.
    pub(super) fn cursor_outside_window() -> bool {
        unsafe {
            let h = main_hwnd();
            if h.is_null() { return false; }
            let mut r: RECT = std::mem::zeroed();
            if GetWindowRect(h, &mut r) == 0 { return false; }
            let mut p = POINT { x: 0, y: 0 };
            GetCursorPos(&mut p);
            p.x < r.left || p.x > r.right || p.y < r.top || p.y > r.bottom
        }
    }

    /// Capture the main window so Windows keeps delivering mouse-move events
    /// (with positions outside the window rect) even after the pointer leaves
    /// the client area. Without this, winit stops forwarding CursorMoved at
    /// the boundary, egui's pointer state freezes, and the OLE handoff / tab
    /// tear-off can never observe the crossing — files and tabs then cannot be
    /// dragged out of the window at all.
    pub(super) fn set_capture() {
        unsafe {
            let h = main_hwnd();
            if !h.is_null() { SetCapture(h); }
        }
        CAPTURED.store(true, std::sync::atomic::Ordering::SeqCst);
    }
    /// 只在自己确实抓过鼠标时才释放。系统移动 / 缩放模态循环也靠窗口捕获
    /// 跟踪鼠标，无条件的 `ReleaseCapture` 会当场把它掐断（表现为标题栏
    /// 拖不动、边缘拉不动，但命中码完全正确）。
    pub(super) fn release_capture() {
        if !CAPTURED.swap(false, std::sync::atomic::Ordering::SeqCst) {
            return;
        }
        unsafe { ReleaseCapture(); }
    }

    // ---------------------------------------------------------------------
    /// Build an HICON from the shell's Fluent RGBA glyph so the OLE image and
    /// the in-window egui ghost show exactly the same artwork.
    fn hicon_from_rgba(icon: &DragIcon) -> Option<HICON> {
        let (w, h) = (icon.w as i32, icon.h as i32);
        if w <= 0 || h <= 0 || icon.rgba.len() < (w * h * 4) as usize { return None; }
        unsafe {
            let screen = GetDC(std::ptr::null_mut());
            let bi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w, biHeight: -h, biPlanes: 1, biBitCount: 32,
                    biCompression: BI_RGB, biSizeImage: 0,
                    biXPelsPerMeter: 0, biYPelsPerMeter: 0, biClrUsed: 0,
                    biClrImportant: 0,
                },
                bmiColors: [RGBQUAD { rgbBlue: 0, rgbGreen: 0, rgbRed: 0, rgbReserved: 0 }],
            };
            let mut bits: *mut c_void = std::ptr::null_mut();
            let color = CreateDIBSection(screen, &bi, DIB_RGB_COLORS, &mut bits,
                                         std::ptr::null_mut(), 0);
            if color.is_null() || bits.is_null() {
                if !screen.is_null() { ReleaseDC(std::ptr::null_mut(), screen); }
                return None;
            }
            let px = std::slice::from_raw_parts_mut(bits as *mut u8, (w * h * 4) as usize);
            for i in 0..(w * h) as usize {
                let s = i * 4;
                // CreateIconIndirect wants BGRA (not premultiplied).
                px[s] = icon.rgba[s + 2];
                px[s + 1] = icon.rgba[s + 1];
                px[s + 2] = icon.rgba[s];
                px[s + 3] = icon.rgba[s + 3];
            }
            // An explicit all-zero 1bpp mask: with 32bpp alpha icons Windows
            // ignores the mask, but leaving it uninitialised can punch random
            // transparent holes into the glyph.
            let stride = ((w + 31) / 32) * 4;
            let mask_bits = vec![0u8; (stride * h) as usize];
            let mask = CreateBitmap(w, h, 1, 1, mask_bits.as_ptr() as *const c_void);
            let info = ICONINFO {
                fIcon: 1, xHotspot: 0, yHotspot: 0,
                hbmMask: mask, hbmColor: color,
            };
            let hicon = CreateIconIndirect(&info);
            if !mask.is_null() { DeleteObject(mask); }
            DeleteObject(color);
            if !screen.is_null() { ReleaseDC(std::ptr::null_mut(), screen); }
            if hicon.is_null() { None } else { Some(hicon) }
        }
    }

    // Layered drag image: compact translucent icon + state text
    // ---------------------------------------------------------------------
    struct DragImage {
        hwnd: HWND,
        dc: windows_sys::Win32::Graphics::Gdi::HDC,
        bmp: windows_sys::Win32::Graphics::Gdi::HBITMAP,
        bits: *mut u32,
        old_bmp: windows_sys::Win32::Graphics::Gdi::HGDIOBJ,
        font_big: windows_sys::Win32::Graphics::Gdi::HFONT,
        font_small: windows_sys::Win32::Graphics::Gdi::HFONT,
        old_font: windows_sys::Win32::Graphics::Gdi::HGDIOBJ,
        icon: HICON,
        key_brush: windows_sys::Win32::Graphics::Gdi::HBRUSH,
        card_brush: windows_sys::Win32::Graphics::Gdi::HBRUSH,
        pill_brush: windows_sys::Win32::Graphics::Gdi::HBRUSH,
        sh_out_brush: windows_sys::Win32::Graphics::Gdi::HBRUSH,
        sh_in_brush: windows_sys::Win32::Graphics::Gdi::HBRUSH,
        name: Vec<u16>,
        count: usize,
        verb: String,
        copy: bool,
        drawn: bool,
    }

    impl DragImage {
        fn new(paths: &[PathBuf], copy: bool, shell_icon: Option<DragIcon>) -> Option<Self> {
            unsafe {
                let class = wide(std::ffi::OsStr::new("STATIC"));
                let title = wide(std::ffi::OsStr::new("ZenFileDrag"));
                // TOPMOST is required: an OLE drag image must stay above
                // every other application's window, not just our own.
                let ex = WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE
                       | WS_EX_TOOLWINDOW | WS_EX_TOPMOST;
                let hwnd = CreateWindowExW(
                    ex, class.as_ptr(), title.as_ptr(), WS_POPUP,
                    0, 0, IMG_W, IMG_H,
                    std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(),
                    std::ptr::null(),
                );
                if hwnd.is_null() { return None; }
                let dc = CreateCompatibleDC(std::ptr::null_mut());
                if dc.is_null() { DestroyWindow(hwnd); return None; }
                let bi = BITMAPINFO {
                    bmiHeader: BITMAPINFOHEADER {
                        biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                        biWidth: IMG_W, biHeight: -IMG_H, biPlanes: 1, biBitCount: 32,
                        biCompression: BI_RGB, biSizeImage: 0,
                        biXPelsPerMeter: 0, biYPelsPerMeter: 0, biClrUsed: 0,
                        biClrImportant: 0,
                    },
                    bmiColors: [RGBQUAD { rgbBlue: 0, rgbGreen: 0, rgbRed: 0, rgbReserved: 0 }],
                };
                let mut bits: *mut c_void = std::ptr::null_mut();
                let bmp = CreateDIBSection(
                    std::ptr::null_mut(), &bi, DIB_RGB_COLORS, &mut bits,
                    std::ptr::null_mut(), 0,
                );
                if bmp.is_null() { DeleteDC(dc); DestroyWindow(hwnd); return None; }
                let old_bmp = SelectObject(dc, bmp);

                // Prefer the SAME Fluent glyph the in-window ghost renders.
                // Only fall back to the Shell icon if no RGBA was supplied.
                let mut icon: HICON = shell_icon.as_ref()
                    .and_then(hicon_from_rgba).unwrap_or(std::ptr::null_mut());
                if icon.is_null() {
                    if let Some(first) = paths.first() {
                        let w = wide(first.as_os_str());
                        let mut sfi: SHFILEINFOW = std::mem::zeroed();
                        if SHGetFileInfoW(w.as_ptr(), 0, &mut sfi,
                                          std::mem::size_of::<SHFILEINFOW>() as u32,
                                          SHGFI_ICON | SHGFI_LARGEICON) != 0 {
                            icon = sfi.hIcon;
                        }
                    }
                }
                let font_name = wide(std::ffi::OsStr::new("Segoe UI"));
                let font_big = CreateFontW(-12, 0, 0, 0, 600, 0, 0, 0, 1, 0, 0, 5, 0,
                                           font_name.as_ptr());
                let font_small = CreateFontW(-10, 0, 0, 0, 500, 0, 0, 0, 1, 0, 0, 5, 0,
                                             font_name.as_ptr());
                let old_font = SelectObject(dc, font_big);
                let key_brush = CreateSolidBrush(KEY_COLOR);
                let card_brush = CreateSolidBrush(rgb(30, 30, 34));
                let pill_brush = CreateSolidBrush(rgb(44, 48, 58));
                let sh_out_brush = CreateSolidBrush(SH_OUT);
                let sh_in_brush = CreateSolidBrush(SH_IN);

                let name = paths.first().and_then(|p| p.file_name())
                    .map(|x| x.to_string_lossy().into_owned()).unwrap_or_default();
                let label = wide(std::ffi::OsStr::new(&name));

                Some(Self {
                    hwnd, dc, bmp, bits: bits as *mut u32, old_bmp,
                    font_big, font_small, old_font, icon,
                    key_brush, card_brush, pill_brush, sh_out_brush, sh_in_brush,
                    name: label, count: paths.len(),
                    verb: if copy { "复制".into() } else { "移动".into() },
                    copy, drawn: false,
                })
            }
        }

        /// Turn the GDI drawing into a real per-pixel-alpha bitmap: the
        /// magenta backdrop vanishes, the two shadow markers become a soft
        /// black penumbra, and everything else becomes fully opaque.
        fn alphaize(&self) {
            if self.bits.is_null() { return; }
            unsafe {
                let px = std::slice::from_raw_parts_mut(
                    self.bits, (IMG_W * IMG_H) as usize);
                for v in px.iter_mut() {
                    let c = *v & 0x00FF_FFFF;
                    *v = if c == KEY_COLOR { 0 }
                         else if c == SH_OUT { 0x1E00_0000 }
                         else if c == SH_IN { 0x3600_0000 }
                         else { c | 0xFF00_0000 };
                }
            }
        }

        /// Compact, Windows-like translucent tile: one faded icon, a state
        /// line and the filename. No oversized card, rail or mode pill.
        fn paint(&mut self, verb: &str, copy: bool) {
            if self.drawn && self.copy == copy && self.verb == verb { return; }
            self.copy = copy;
            self.verb = verb.to_owned();
            self.drawn = true;
            unsafe {
                let frame = match verb {
                    "不可用" => rgb(0x90, 0x94, 0x9E),
                    "无权限" => rgb(0xE0, 0x70, 0x70),
                    // 与窗口内拖影一致：移动=强调蓝，复制=绿色。
                    // 原来这里 copy=蓝 / move=绿，和 ui.rs 恰好相反。
                    _ => if copy { rgb(0x4C, 0xC2, 0x6D) } else { rgb(0x60, 0xCD, 0xFF) },
                };
                let full = RECT { left: 0, top: 0, right: IMG_W, bottom: IMG_H };
                FillRect(self.dc, &full, self.key_brush);

                let pen_sh = CreatePen(PS_SOLID, 1, SH_OUT);
                let pen_frame = CreatePen(PS_SOLID, 1, frame);
                let old_pen = SelectObject(self.dc, pen_sh);
                let old_brush = SelectObject(self.dc, self.sh_out_brush);
                // 卡片铺满整张位图：窗口内拖影画的是完整的 96x92 圆角块，
                // 这里内缩 2..W-6 会让拖出窗口的一瞬间框明显变小。
                RoundRect(self.dc, 1, 2, IMG_W, IMG_H, 10, 10);
                SelectObject(self.dc, pen_frame);
                SelectObject(self.dc, self.card_brush);
                RoundRect(self.dc, 0, 0, IMG_W, IMG_H, 9, 9);

                // Opaque plate under the icon so its alpha mask does not leak
                // into the DIB's alpha channel.
                let ix = (IMG_W - ICON_PX) / 2;
                let ibg = RECT {
                    left: ix - 2, top: 6, right: ix + ICON_PX + 2,
                    bottom: 6 + ICON_PX + 4,
                };
                FillRect(self.dc, &ibg, self.card_brush);
                if !self.icon.is_null() {
                    DrawIconEx(self.dc, ix, 8, self.icon, ICON_PX, ICON_PX, 0,
                               std::ptr::null_mut(), DI_NORMAL);
                }

                SetBkMode(self.dc, TRANSPARENT as i32);
                let head = if verb == "不可用" || verb == "无权限" {
                    verb.to_owned()
                } else {
                    format!("{} {} 个项目", verb, self.count)
                };
                let head_w = wide(std::ffi::OsStr::new(&head));
                SelectObject(self.dc, self.font_big);
                SetTextColor(self.dc, if verb == "不可用" || verb == "无权限" {
                    frame
                } else { rgb(240, 240, 245) });
                let mut r1 = RECT { left: 6, top: 56, right: IMG_W - 6, bottom: 74 };
                DrawTextW(self.dc, head_w.as_ptr(), -1, &mut r1,
                          DT_SINGLELINE | DT_VCENTER | DT_CENTER | DT_NOPREFIX
                          | DT_END_ELLIPSIS);
                SelectObject(self.dc, self.font_small);
                SetTextColor(self.dc, rgb(186, 189, 200));
                let mut r2 = RECT { left: 6, top: 74, right: IMG_W - 6, bottom: 90 };
                DrawTextW(self.dc, self.name.as_ptr(), -1, &mut r2,
                          DT_SINGLELINE | DT_VCENTER | DT_CENTER | DT_NOPREFIX
                          | DT_END_ELLIPSIS);

                SelectObject(self.dc, old_pen);
                SelectObject(self.dc, old_brush);
                DeleteObject(pen_sh);
                DeleteObject(pen_frame);
            }
            self.alphaize();
        }

        /// `rise` is a short entrance offset, decayed by the caller over the
        /// first few feedback frames (OLE has no timer while OLE loops).
        fn present(&self, x: i32, y: i32, rise: i32) {
            unsafe {
                let dst = POINT { x, y: y + rise };
                let size = SIZE { cx: IMG_W, cy: IMG_H };
                let src = POINT { x: 0, y: 0 };
                let blend = BLENDFUNCTION {
                    BlendOp: 0, BlendFlags: 0,
                    // System-like faded ghost: the whole image is translucent,
                    // while per-pixel alpha still keeps the backdrop invisible.
                    SourceConstantAlpha: (255.0 * DRAG_OPACITY).round() as u8,
                    AlphaFormat: AC_SRC_ALPHA,
                };
                let screen_dc = GetDC(std::ptr::null_mut());
                UpdateLayeredWindow(self.hwnd, screen_dc, &dst, &size,
                                    self.dc, &src, 0, &blend, ULW_ALPHA);
                if !screen_dc.is_null() { ReleaseDC(std::ptr::null_mut(), screen_dc); }
            }
        }

        /// `UpdateLayeredWindow` publishes pixels but does NOT make the
        /// window visible. Show it only after the first fully painted frame
        /// so there is never an empty black/magenta flash.
        fn show(&self) {
            unsafe { ShowWindow(self.hwnd, SW_SHOW); }
        }

        fn cleanup(&mut self) {
            unsafe {
                if !self.old_font.is_null() { SelectObject(self.dc, self.old_font); }
                if !self.old_bmp.is_null() { SelectObject(self.dc, self.old_bmp); }
                DeleteObject(self.font_big);
                DeleteObject(self.font_small);
                DeleteObject(self.bmp);
                DeleteObject(self.key_brush);
                DeleteObject(self.card_brush);
                DeleteObject(self.pill_brush);
                DeleteObject(self.sh_out_brush);
                DeleteObject(self.sh_in_brush);
                if !self.icon.is_null() { DestroyIcon(self.icon); }
                DeleteDC(self.dc);
                DestroyWindow(self.hwnd);
                self.hwnd = std::ptr::null_mut();
            }
        }
    }

    // ---------------------------------------------------------------------
    // IDropSource. MUST be #[repr(C)]: COM expects lpVtbl at offset 0, and
    // Rust's default layout may reorder fields, which makes OLE jump through
    // a garbage vtable and fast-fail (0xC0000409).
    // ---------------------------------------------------------------------
    #[repr(C)]
    struct DropSource {
        vtbl: *const SourceVtbl,
        refs: u32,
        initial_copy: bool,
        copy: bool,
        dropped: bool,
        screen: (i32, i32),
        /// Presented card position (spring-follows the cursor) and a small
        /// frame counter used for the 8px rise-in entrance.
        shown: (i32, i32),
        frames: u32,
        img: Option<DragImage>,
    }

    #[repr(C)]
    struct SourceVtbl {
        qi: unsafe extern "system" fn(*mut DropSource, *const GUID, *mut *mut c_void) -> i32,
        add_ref: unsafe extern "system" fn(*mut DropSource) -> u32,
        release: unsafe extern "system" fn(*mut DropSource) -> u32,
        query_continue: unsafe extern "system" fn(*mut DropSource, i32, u32) -> i32,
        give_feedback: unsafe extern "system" fn(*mut DropSource, u32) -> i32,
    }

    unsafe extern "system" fn src_qi(
        this: *mut DropSource, iid: *const GUID, out: *mut *mut c_void,
    ) -> i32 {
        if out.is_null() { return E_INVALIDARG; }
        *out = std::ptr::null_mut();
        if this.is_null() || iid.is_null() { return E_INVALIDARG; }
        let id = *iid;
        if guid_eq(&id, &IID_IUNKNOWN) || guid_eq(&id, &IID_IDROPSOURCE) {
            *out = this as *mut c_void;
            (*this).refs = (*this).refs.wrapping_add(1);
            return S_OK;
        }
        E_NOINTERFACE
    }
    unsafe extern "system" fn src_add_ref(this: *mut DropSource) -> u32 {
        if this.is_null() { return 0; }
        (*this).refs = (*this).refs.wrapping_add(1);
        (*this).refs
    }
    // `run()` owns the box; Release only decrements and NEVER frees, so a
    // post-call read can never be a use-after-free during OLE's nested loop.
    unsafe extern "system" fn src_release(this: *mut DropSource) -> u32 {
        if this.is_null() { return 0; }
        (*this).refs = (*this).refs.saturating_sub(1).max(1);
        (*this).refs
    }
    unsafe extern "system" fn src_query_continue(
        this: *mut DropSource, escape: i32, keys: u32,
    ) -> i32 {
        if this.is_null() { return DRAGDROP_S_CANCEL; }
        let s = &mut *this;
        s.screen = cursor();
        let shift = (keys & MK_SHIFT) != 0
            || (GetAsyncKeyState(VK_SHIFT) as u16 & 0x8000) != 0;
        // 右键标志在 OLE 嵌套消息循环结束后可能残留，不能继续当复制
        // 修饰键，否则「拖出去再拖回来」会在没按任何键时变成复制。
        // 只认实时按下的 Ctrl / Shift。
        let ctrl = (GetAsyncKeyState(0x11) as u16 & 0x8000) != 0;
        s.copy = s.initial_copy || shift || ctrl;
        if escape != 0 || (GetAsyncKeyState(VK_ESCAPE) as u16 & 0x8000) != 0 {
            return DRAGDROP_S_CANCEL;
        }
        let any_button = (keys & (MK_LBUTTON | MK_RBUTTON)) != 0
            || (GetAsyncKeyState(0x01) as u16 & 0x8000) != 0
            || (GetAsyncKeyState(0x02) as u16 & 0x8000) != 0;
        if !any_button {
            s.dropped = true;
            return DRAGDROP_S_DROP;
        }
        S_OK
    }
    unsafe extern "system" fn src_give_feedback(this: *mut DropSource, effect: u32) -> i32 {
        if this.is_null() { return DRAGDROP_S_USEDEFAULTCURSORS; }
        let s = &mut *this;
        let (x, y) = cursor();
        // 1:1 cursor tracking. The old 0.45 exponential follower and the
        // 6 px entrance rise added visible latency to the OLE drag image.
        s.shown = (x + 12, y + 12);
        let rise = 0;
        // OLE reports DROPEFFECT_NONE when no target accepts the files. Show
        // an explicit state instead of a blank drag image.
        // 动词必须跟随「用户的修饰键 + 手势起始状态」(s.copy)，不能盲从
        // OLE 的 effect：目标窗口常常默认回 DROPEFFECT_COPY，于是没按任何
        // 键把文件拖回窗口内时，拖影会从「移动」突然变成「复制」，与
        // resolve_ole_drop 实际执行的动作也不一致。
        let verb: &'static str = if effect == DROPEFFECT_NONE {
            if cursor_outside_window() { "不可用" } else { "无权限" }
        } else if s.copy { "复制" } else { "移动" };
        if let Some(img) = s.img.as_mut() {
            img.paint(verb, s.copy);
            img.present(s.shown.0, s.shown.1, rise);
        }
        s.frames = s.frames.saturating_add(1);
        DRAGDROP_S_USEDEFAULTCURSORS
    }

    static SOURCE_VTBL: SourceVtbl = SourceVtbl {
        qi: src_qi, add_ref: src_add_ref, release: src_release,
        query_continue: src_query_continue, give_feedback: src_give_feedback,
    };
    pub(super) fn run(paths: &[PathBuf], initial_copy: bool, icon: Option<DragIcon>) -> DragResult {
        let mut result = DragResult {
            dropped: false, copy: initial_copy, effect: 0, screen: cursor(),
        };
        if paths.is_empty() { return result; }
        if let Err(error) = ensure_ole_initialized() {
            eprintln!("ZenFile: drag-out unavailable: {error}");
            return result;
        }

        // An explicit CF_HDROP object: Explorer / the desktop accept this
        // format directly, unlike the Shell PIDL object's delayed rendering.
        let data = hdrop_data_object(paths);
        let start = cursor();
        let source = Box::into_raw(Box::new(DropSource {
            vtbl: &SOURCE_VTBL, refs: 1, initial_copy,
            copy: initial_copy, dropped: false, screen: start,
            shown: (start.0 + 12, start.1 + 12), frames: 0,
            img: DragImage::new(paths, initial_copy, icon),
        }));

        unsafe {
            if let Some(img) = (*source).img.as_mut() {
                img.paint(if initial_copy { "复制" } else { "移动" }, initial_copy);
                img.present(start.0 + 12, start.1 + 12, 0);
                img.show();
            }
            let mut effect: u32 = 0;
            let hr = DoDragDrop(
                data, source as *mut c_void,
                DROPEFFECT_COPY | DROPEFFECT_MOVE, &mut effect,
            );
            if hr == S_OK || hr == DRAGDROP_S_DROP { result.effect = effect; }
            result.dropped = (*source).dropped;
            result.copy = (*source).copy;
            result.screen = (*source).screen;

            if let Some(img) = (*source).img.as_mut() { img.cleanup(); }
            drop(Box::from_raw(source));
            // `Release` deliberately never frees; the box is owned here.
            drop(Box::from_raw(data as *mut DataObject));
        }
        result
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use windows_sys::Win32::System::Ole::OleUninitialize;

        #[test]
        fn hdrop_is_wide_and_double_nul_terminated() {
            let paths = vec![PathBuf::from(r"C:\Windows\notepad.exe"), PathBuf::from(r"D:\a.txt")];
            let b = build_hdrop(&paths);
            assert!(b.len() > 20);
            assert_eq!(u32::from_le_bytes(b[0..4].try_into().unwrap()), 20);
            assert_eq!(u32::from_le_bytes(b[16..20].try_into().unwrap()), 1);
            let units: Vec<u16> = b[20..].as_chunks::<2>().0.iter()
                .map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
            assert_eq!(units.last(), Some(&0));
            let text = String::from_utf16_lossy(&units[..units.len() - 1]);
            assert!(text.contains("notepad.exe"));
            assert!(text.contains("a.txt"));
        }

        #[test]
        fn hdrop_with_no_paths_is_still_well_formed() {
            assert_eq!(build_hdrop(&[]).len(), 22);
        }

        #[test]
        fn parses_the_same_hdrop_payload_it_writes() {
            let paths = vec![PathBuf::from(r"C:\Windows\notepad.exe"),
                             PathBuf::from(r"D:\a.txt")];
            assert_eq!(parse_hdrop_bytes(&build_hdrop(&paths)), paths);
        }

        #[test]
        fn rejects_truncated_and_wrong_header_payloads() {
            assert!(parse_hdrop_bytes(&[]).is_empty());
            assert!(parse_hdrop_bytes(&[0u8; 8]).is_empty());
            let mut bad = build_hdrop(&[PathBuf::from(r"D:\a.txt")]);
            bad[0..4].copy_from_slice(&999u32.to_le_bytes());
            assert!(parse_hdrop_bytes(&bad).is_empty());
        }

        #[test]
        fn move_is_only_advertised_for_a_valid_target() {
            assert_eq!(external_drop_effect(true, false, true), DROPEFFECT_MOVE);
            assert_eq!(external_drop_effect(true, true, true), DROPEFFECT_COPY);
            assert_eq!(external_drop_effect(false, false, true), DROPEFFECT_NONE);
            assert_eq!(external_drop_effect(true, false, false), DROPEFFECT_NONE);
        }

        #[test]
        fn failed_revoke_keeps_drop_target_while_same_owner_window_is_alive() {
            assert!(!should_replace_drop_target(false, true, true));
        }

        #[test]
        fn successful_revoke_allows_drop_target_replacement() {
            assert!(should_replace_drop_target(true, true, true));
            assert!(should_replace_drop_target(true, false, false));
        }

        #[test]
        fn failed_revoke_allows_replacement_after_window_destruction_or_owner_change() {
            assert!(should_replace_drop_target(false, false, false));
            assert!(should_replace_drop_target(false, true, false));
        }

        #[test]
        fn dragover_without_a_cached_data_object_is_not_a_valid_target() {
            assert_eq!(external_drop_effect(false, false, true), DROPEFFECT_NONE);
            assert_eq!(external_drop_effect(true, false, true), DROPEFFECT_MOVE);
        }

        #[test]
        fn hover_point_round_trips_signed_screen_coordinates() {
            let _lock = OLE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            set_external_hover(Some((-1920, 1080)));
            assert_eq!(external_hover_point(), Some((-1920, 1080)));
            set_external_hover(None);
            assert_eq!(external_hover_point(), None);
        }

        #[test]
        fn dragover_does_not_wait_for_the_drag_state_mutex() {
            let _lock = OLE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            let state = external_drag();
            let guard = state.lock().unwrap();
            EXTERNAL_DRAG_VALID.store(true, Ordering::Relaxed);
            let target = Box::into_raw(Box::new(DropTarget {
                vtbl: &DROP_TARGET_VTBL,
                refs: 1,
            }));
            let target_addr = target as usize;
            let (tx, rx) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let point = windows_sys::Win32::Foundation::POINTL { x: 10, y: 20 };
                let mut effect = 0;
                unsafe { target_drag_over(target_addr as *mut DropTarget, 0, &point, &mut effect); }
                let _ = tx.send(effect);
            });
            assert_eq!(rx.recv_timeout(std::time::Duration::from_secs(1)).unwrap(), 0);
            unsafe { drop(Box::from_raw(target)); }
            drop(guard);
            EXTERNAL_DRAG_VALID.store(false, Ordering::Relaxed);
        }

        #[test]
        fn drag_enter_publishes_the_drop_coordinate() {
            let _lock = OLE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            set_external_drop_ok(false);
            set_external_hover(None);
            let paths = vec![PathBuf::from(r"C:\Windows\notepad.exe")];
            let data = hdrop_data_object(&paths);
            let target = Box::into_raw(Box::new(DropTarget {
                vtbl: &DROP_TARGET_VTBL,
                refs: 1,
            }));
            let point = windows_sys::Win32::Foundation::POINTL { x: 640, y: 480 };
            let mut effect = 0;
            unsafe {
                target_drag_enter(target, data, 0, &point, &mut effect);
            }
            let hover = external_hover_point();
            unsafe {
                target_drag_leave(target);
                drop(Box::from_raw(target));
                drop(Box::from_raw(data as *mut DataObject));
            }
            assert_eq!(hover, Some((640, 480)));
            assert_ne!(effect, 0);
        }

        #[test]
        fn quick_drop_returns_an_effect_before_the_ui_repaints() {
            let _lock = OLE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            set_external_drop_ok(false);
            let _ = take_external_drops();
            let paths = vec![PathBuf::from(r"C:\Windows\notepad.exe")];
            let data = hdrop_data_object(&paths);
            let target = Box::into_raw(Box::new(DropTarget {
                vtbl: &DROP_TARGET_VTBL,
                refs: 1,
            }));
            let point = windows_sys::Win32::Foundation::POINTL { x: 700, y: 500 };
            let mut enter_effect = 0;
            let mut drop_effect = 0;
            unsafe {
                target_drag_enter(target, data, 0, &point, &mut enter_effect);
                target_drop(target, data, 0, &point, &mut drop_effect);
            }
            let drops = take_external_drops();
            unsafe {
                drop(Box::from_raw(target));
                drop(Box::from_raw(data as *mut DataObject));
            }
            assert_ne!(enter_effect, 0);
            assert_ne!(drop_effect, 0);
            assert_eq!(drops.len(), 1);
            assert_eq!(drops[0].paths, paths);
            assert_eq!(drops[0].screen, (700, 500));
        }

        #[test]
        fn clipboard_drop_effect_round_trips() {
            assert_eq!(clipboard_effect(true), DROPEFFECT_MOVE);
            assert_eq!(clipboard_effect(false), DROPEFFECT_COPY);
            assert!(clipboard_is_cut(DROPEFFECT_MOVE));
            assert!(!clipboard_is_cut(DROPEFFECT_COPY));
            assert!(!clipboard_is_cut(DROPEFFECT_NONE));
        }

        #[test]
        fn system_clipboard_round_trips_hdrop_and_cut_flag() {
            let paths = vec![PathBuf::from(r"C:\Windows\notepad.exe")];
            assert!(write_clipboard(&paths, true));
            assert_eq!(read_clipboard(), Some((paths.clone(), true)));
            assert!(write_clipboard(&paths, false));
            assert_eq!(read_clipboard(), Some((paths, false)));
        }

        static OLE_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

        struct OleWindow {
            hwnd: HWND,
            existing: Option<*mut DropTarget>,
        }

        impl OleWindow {
            fn new_hidden() -> Self {
                unsafe {
                    assert!(windows_sys::Win32::System::Ole::OleInitialize(std::ptr::null()) >= 0, "OleInitialize failed");
                    let mut window = Self { hwnd: std::ptr::null_mut(), existing: None };
                    let class = wide(std::ffi::OsStr::new("STATIC"));
                    let title = wide(std::ffi::OsStr::new("ZenFileDropTargetTest"));
                    window.hwnd = CreateWindowExW(
                        0,
                        class.as_ptr(),
                        title.as_ptr(),
                        WS_POPUP,
                        0,
                        0,
                        320,
                        240,
                        std::ptr::null_mut(),
                        std::ptr::null_mut(),
                        std::ptr::null_mut(),
                        std::ptr::null(),
                    );
                    assert!(!window.hwnd.is_null(), "CreateWindowExW failed");
                    assert_eq!(IsWindowVisible(window.hwnd), 0);
                    window
                }
            }
        }

        impl Drop for OleWindow {
            fn drop(&mut self) {
                unsafe {
                    if !self.hwnd.is_null() {
                        // Revoke whichever target is currently registered before
                        // destroying its HWND. A missing target is harmless.
                        let _ = RevokeDragDrop(self.hwnd);
                    }
                    if let Some(existing) = self.existing.take() {
                        // SAFETY: RevokeDragDrop unregistered the target; this
                        // allocation is owned by the test guard.
                        drop(Box::from_raw(existing));
                    }
                    if let Ok(mut slot) = EXTERNAL_TARGET.lock() {
                        let owns_target = slot.as_ref()
                            .map(|(hwnd, _, _)| *hwnd == self.hwnd as isize)
                            .unwrap_or(false);
                        if owns_target {
                            if let Some((_, _, obj)) = slot.take() {
                                // SAFETY: the slot owns this allocation and its
                                // HWND was unregistered by RevokeDragDrop above.
                                drop(Box::from_raw(obj as *mut DropTarget));
                            }
                        }
                    }
                    if !self.hwnd.is_null() {
                        DestroyWindow(self.hwnd);
                    }
                    OleUninitialize();
                }
            }
        }

        #[test]
        fn install_drop_target_replaces_an_existing_ole_target() {
            let _ole = OLE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            let mut window = OleWindow::new_hidden();
            let existing = Box::into_raw(Box::new(DropTarget {
                vtbl: &DROP_TARGET_VTBL,
                refs: 1,
            }));
            window.existing = Some(existing);
            unsafe {
                assert!(RegisterDragDrop(window.hwnd, existing as *mut c_void) >= 0);
            }

            assert!(install_drop_target(window.hwnd).is_ok());
            let mut expected_pid = 0u32;
            unsafe { GetWindowThreadProcessId(window.hwnd, &mut expected_pid); }
            assert_ne!(expected_pid, 0);
            {
                let slot = EXTERNAL_TARGET.lock().unwrap();
                let (registered_hwnd, owner_pid, _) = slot.unwrap();
                assert_eq!(registered_hwnd, window.hwnd as isize);
                assert_eq!(owner_pid, expected_pid, "the slot must record the registering owner");
            }
            // Repeated installation on the same frame/HWND stays idempotent.
            assert!(install_drop_target(window.hwnd).is_ok());
            assert!(unsafe { RevokeDragDrop(window.hwnd) } >= 0);
        }

        #[test]
        fn failed_drop_target_registration_leaves_no_cached_object() {
            let _ole = OLE_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            let mut window = OleWindow::new_hidden();
            let stale = window.hwnd;
            unsafe { DestroyWindow(stale); }
            window.hwnd = std::ptr::null_mut();

            assert!(install_drop_target(stale).is_err());
            assert!(EXTERNAL_TARGET.lock().unwrap().is_none());
        }

        /// Explorer / the desktop only accept CF_HDROP. Verify the COM object
        /// actually serves a valid DROPFILES HGLOBAL through GetData.
        #[test]
        fn data_object_serves_cf_hdrop() {
            let paths = vec![
                PathBuf::from(r"C:\Windows\notepad.exe"),
                PathBuf::from(r"D:\a.txt"),
            ];
            let expected = build_hdrop(&paths);
            let obj = hdrop_data_object(&paths) as *mut DataObject;
            unsafe {
                let fmt = hdrop_formatetc();
                assert_eq!(data_query_get_data(obj, &fmt), S_OK);
                let mut medium: STGMEDIUM = std::mem::zeroed();
                assert_eq!(data_get_data(obj, &fmt, &mut medium), S_OK);
                assert_eq!(medium.tymed, TYMED_HGLOBAL as u32);
                let p = GlobalLock(medium.u.hGlobal) as *const u8;
                assert!(!p.is_null());
                let bytes = std::slice::from_raw_parts(p, expected.len());
                assert_eq!(bytes, expected.as_slice());
                GlobalUnlock(medium.u.hGlobal);
                GlobalFree(medium.u.hGlobal);

                let mut en: *mut c_void = std::ptr::null_mut();
                assert_eq!(data_enum_format(obj, 1, &mut en), S_OK);
                let mut got: FORMATETC = std::mem::zeroed();
                let mut fetched: u32 = 0;
                assert_eq!(enum_next(en as *mut EnumFormat, 1, &mut got, &mut fetched), S_OK);
                assert_eq!(fetched, 1);
                assert_eq!(got.cfFormat, CF_HDROP);
                enum_release(en as *mut EnumFormat);

                drop(Box::from_raw(obj));
            }
        }
    }
}


// ---------------------------------------------------------------------------
// Window-level helpers: dialog dragging, a cross-window tab ghost and file
// attribute probing. These live outside `win` so they can be added without
// touching the OLE drag state machine.
// ---------------------------------------------------------------------------
#[cfg(windows)]
mod extras {
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;
    use std::sync::Mutex;
    use windows_sys::Win32::Foundation::{HWND, POINT, RECT, SIZE};
    use windows_sys::Win32::Graphics::Gdi::{
        CreateCompatibleDC, CreateDIBSection, CreateFontW, CreateSolidBrush,
        DeleteDC, DrawTextW, FillRect, GetDC, ReleaseDC,
        SelectObject, SetBkMode, SetTextColor, BITMAPINFO, BITMAPINFOHEADER,
        BI_RGB, BLENDFUNCTION, DIB_RGB_COLORS, DT_END_ELLIPSIS, DT_NOPREFIX,
        DT_SINGLELINE, DT_VCENTER, HBRUSH, HBITMAP, HDC, HGDIOBJ, HFONT,
        RGBQUAD, TRANSPARENT,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        GetFileAttributesW, FILE_ATTRIBUTE_HIDDEN, FILE_ATTRIBUTE_SYSTEM,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, GetCursorPos, GetParent, GetWindowRect,
        SetWindowPos, ShowWindow, UpdateLayeredWindow, WindowFromPoint,
        SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER, ULW_ALPHA,
    };

    const WS_EX_LAYERED: u32 = 0x0008_0000;
    const WS_EX_TRANSPARENT: u32 = 0x0000_0020;
    const WS_EX_NOACTIVATE: u32 = 0x0800_0000;
    const WS_EX_TOOLWINDOW: u32 = 0x0000_0080;
    const WS_EX_TOPMOST: u32 = 0x0000_0008;
    const WS_POPUP: u32 = 0x8000_0000;
    const SW_SHOW: i32 = 5;
    const SW_HIDE: i32 = 0;
    const AC_SRC_ALPHA: u8 = 0x01;
    const GHOST_W: i32 = 220;
    const GHOST_H: i32 = 38;

    fn rgb(r: u32, g: u32, b: u32) -> u32 { r | (g << 8) | (b << 16) }
    fn wide(s: &str) -> Vec<u16> {
        std::ffi::OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
    }
    fn cursor() -> (i32, i32) {
        let mut p = POINT { x: 0, y: 0 };
        unsafe { GetCursorPos(&mut p); }
        (p.x, p.y)
    }

    /// 光标相对「它此刻所在的那个 OS 窗口」左上角的逻辑坐标。
    /// immediate viewport / Foreground Area 的 egui input 坐标空间与
    /// Response.rect 有时不一致，用物理窗口矩形换算可以稳定命中。
    pub fn local_cursor(ppp: f32) -> Option<(f32, f32)> {
        unsafe {
            let mut p = POINT { x: 0, y: 0 };
            GetCursorPos(&mut p);
            let h = WindowFromPoint(p);
            if h.is_null() { return None; }
            let mut r: RECT = std::mem::zeroed();
            if GetWindowRect(h, &mut r) == 0 { return None; }
            Some(((p.x - r.left) as f32 / ppp.max(0.01),
                  (p.y - r.top) as f32 / ppp.max(0.01)))
        }
    }

    // ---- A) independent dialog windows ----------------------------------
    // egui's ViewportCommand::StartDrag is not honoured by immediate
    // viewports, so a properties window could never be moved. Track the OS
    // window under the cursor and move it directly while the title bar drag
    // is live.
    /// `key` identifies the drag surface (viewport id + a small salt). Several
    /// independent dialogs are painted in the same frame; with a single global
    /// slot the idle ones called `dialog_drag_end()` every frame and cancelled
    /// the one window that was actually being dragged - the window looked
    /// immovable. Each surface now owns its own slot.
    struct DlgDrag { key: u64, hwnd: HWND, start: (i32, i32), origin: (i32, i32) }
    // HWND/HDC are raw OS handles: they stay valid for the process lifetime
    // and are only touched from the UI thread behind the mutex.
    unsafe impl Send for DlgDrag {}
    static DLG: Mutex<Option<DlgDrag>> = Mutex::new(None);

    pub fn dialog_drag_step(key: u64) {
        unsafe {
            let (cx, cy) = cursor();
            let mut g = DLG.lock().unwrap();
            if g.as_ref().map(|d| d.key) != Some(key) {
                let mut h: HWND = WindowFromPoint(POINT { x: cx, y: cy });
                if h.is_null() { return; }
                for _ in 0..8 {
                    let parent = GetParent(h);
                    if parent.is_null() { break; }
                    h = parent;
                }
                let mut r: RECT = std::mem::zeroed();
                if GetWindowRect(h, &mut r) == 0 { return; }
                *g = Some(DlgDrag { key, hwnd: h, start: (cx, cy),
                                    origin: (r.left, r.top) });
            }
            let d = g.as_ref().unwrap();
            SetWindowPos(d.hwnd, std::ptr::null_mut(),
                         d.origin.0 + cx - d.start.0,
                         d.origin.1 + cy - d.start.1,
                         0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
        }
    }
    /// Only the surface that owns the live drag may clear it.
    pub fn dialog_drag_end(key: u64) {
        let mut g = DLG.lock().unwrap();
        if g.as_ref().map(|d| d.key) == Some(key) { *g = None; }
    }

    // ---- B) tab ghost that can leave the OS window -----------------------
    // An egui layer painter is clipped by the OS window, so a tab dragged
    // past the edge simply vanished. A TOPMOST layered window follows the
    // physical cursor and is therefore visible anywhere on screen.
    struct TabGhost {
        hwnd: HWND, dc: HDC, bmp: HBITMAP, bits: *mut u32,
        old_bmp: HGDIOBJ, font: HFONT, old_font: HGDIOBJ, brush: HBRUSH,
        text: String,
    }
    static GHOST: Mutex<Option<TabGhost>> = Mutex::new(None);

    impl TabGhost {
        fn new() -> Option<Self> {
            unsafe {
                let class = wide("STATIC");
                let title = wide("ZenFileTabGhost");
                let hwnd = CreateWindowExW(
                    WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE
                        | WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
                    class.as_ptr(), title.as_ptr(), WS_POPUP,
                    0, 0, GHOST_W, GHOST_H,
                    std::ptr::null_mut(), std::ptr::null_mut(),
                    std::ptr::null_mut(), std::ptr::null(),
                );
                if hwnd.is_null() { return None; }
                let dc = CreateCompatibleDC(std::ptr::null_mut());
                if dc.is_null() { DestroyWindow(hwnd); return None; }
                let bi = BITMAPINFO {
                    bmiHeader: BITMAPINFOHEADER {
                        biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                        biWidth: GHOST_W, biHeight: -GHOST_H, biPlanes: 1,
                        biBitCount: 32, biCompression: BI_RGB,
                        biSizeImage: 0, biXPelsPerMeter: 0, biYPelsPerMeter: 0,
                        biClrUsed: 0, biClrImportant: 0,
                    },
                    bmiColors: [RGBQUAD { rgbBlue: 0, rgbGreen: 0,
                                          rgbRed: 0, rgbReserved: 0 }],
                };
                let mut bits: *mut c_void = std::ptr::null_mut();
                let bmp = CreateDIBSection(std::ptr::null_mut(), &bi,
                                           DIB_RGB_COLORS, &mut bits,
                                           std::ptr::null_mut(), 0);
                if bmp.is_null() { DeleteDC(dc); DestroyWindow(hwnd); return None; }
                let old_bmp = SelectObject(dc, bmp);
                let face = wide("Segoe UI");
                let font = CreateFontW(-13, 0, 0, 0, 500, 0, 0, 0, 1, 0, 0, 5,
                                       0, face.as_ptr());
                let old_font = SelectObject(dc, font);
                let brush = CreateSolidBrush(rgb(48, 56, 72));
                Some(Self { hwnd, dc, bmp, bits: bits as *mut u32,
                            old_bmp, font, old_font, brush, text: String::new() })
            }
        }
        fn paint(&mut self, text: &str) {
            if self.text == text { return; }
            self.text = text.to_owned();
            unsafe {
                let full = RECT { left: 0, top: 0, right: GHOST_W,
                                  bottom: GHOST_H };
                FillRect(self.dc, &full, self.brush);
                SetBkMode(self.dc, TRANSPARENT as i32);
                SetTextColor(self.dc, rgb(238, 241, 248));
                let t = wide(text);
                let mut r = RECT { left: 14, top: 0, right: GHOST_W - 10,
                                   bottom: GHOST_H };
                DrawTextW(self.dc, t.as_ptr(), -1, &mut r,
                          DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS
                              | DT_NOPREFIX);
                // GDI leaves the high byte of every DIB pixel at zero; force
                // full alpha so ULW_ALPHA does not blend the card away.
                if !self.bits.is_null() {
                    let px = std::slice::from_raw_parts_mut(
                        self.bits, (GHOST_W * GHOST_H) as usize);
                    for v in px.iter_mut() { *v |= 0xFF00_0000; }
                }
            }
        }
        fn present(&self, x: i32, y: i32) {
            unsafe {
                let dst = POINT { x, y };
                let size = SIZE { cx: GHOST_W, cy: GHOST_H };
                let src = POINT { x: 0, y: 0 };
                let blend = BLENDFUNCTION {
                    BlendOp: 0, BlendFlags: 0,
                    SourceConstantAlpha: 240, AlphaFormat: AC_SRC_ALPHA,
                };
                let screen = GetDC(std::ptr::null_mut());
                UpdateLayeredWindow(self.hwnd, screen, &dst, &size,
                                    self.dc, &src, 0, &blend, ULW_ALPHA);
                if !screen.is_null() { ReleaseDC(std::ptr::null_mut(), screen); }
                ShowWindow(self.hwnd, SW_SHOW);
            }
        }
        fn hide(&self) { unsafe { ShowWindow(self.hwnd, SW_HIDE); } }
    }
    unsafe impl Send for TabGhost {}

    pub fn tab_ghost_show(text: &str, x: i32, y: i32) {
        let mut g = GHOST.lock().unwrap();
        if g.is_none() { *g = TabGhost::new(); }
        let Some(gt) = g.as_mut() else { return; };
        gt.paint(text);
        gt.present(x, y);
    }
    pub fn tab_ghost_hide() {
        if let Some(gt) = GHOST.lock().unwrap().as_ref() { gt.hide(); }
    }

    // ---- C) Windows hidden / system attributes ---------------------------
    pub fn file_flags(path: &std::path::Path) -> (bool, bool) {
        let w: Vec<u16> = path.as_os_str().encode_wide()
            .chain(std::iter::once(0)).collect();
        let a = unsafe { GetFileAttributesW(w.as_ptr()) };
        if a == u32::MAX { return (false, false); }
        (a & FILE_ATTRIBUTE_HIDDEN != 0, a & FILE_ATTRIBUTE_SYSTEM != 0)
    }
}

/// Move the independent dialog window under the cursor (called every frame
/// while its title bar drag is live).
pub fn dialog_drag_step(key: u64) {
    #[cfg(windows)] { extras::dialog_drag_step(key) }
    #[cfg(not(windows))] { let _ = key; }
}
pub fn dialog_drag_end(key: u64) {
    #[cfg(windows)] { extras::dialog_drag_end(key) }
    #[cfg(not(windows))] { let _ = key; }
}

/// Show / hide a TOPMOST layered tab preview that is NOT clipped by the main
/// OS window, so a tab being torn out remains visible outside the window.
pub fn tab_ghost_show(text: &str, x: i32, y: i32) {
    #[cfg(windows)] { extras::tab_ghost_show(text, x, y) }
    #[cfg(not(windows))] { let _ = (text, x, y); }
}
pub fn tab_ghost_hide() {
    #[cfg(windows)] { extras::tab_ghost_hide() }
}

/// (hidden, system) file attributes, used by the breadcrumb dropdown filter.
pub fn file_flags(path: &std::path::Path) -> (bool, bool) {
    #[cfg(windows)] { extras::file_flags(path) }
    #[cfg(not(windows))] { let _ = path; (false, false) }
}

#[cfg(windows)]
pub fn start(paths: &[PathBuf], initial_copy: bool, icon: Option<DragIcon>) -> DragResult {
    win::run(paths, initial_copy, icon)
}

/// 物理光标相对当前所在 OS 窗口客户区的坐标，用于弹层点击判定的兜底。
pub fn window_local_cursor(ctx: &egui::Context) -> Option<egui::Pos2> {
    #[cfg(windows)] {
        extras::local_cursor(ctx.pixels_per_point())
            .map(|(x, y)| egui::pos2(x, y))
    }
    #[cfg(not(windows))] { let _ = ctx; None }
}

/// Current physical screen cursor position (for callers converting
/// `DragResult.screen` back into egui's logical coordinate space).
pub fn screen_cursor() -> (i32, i32) {
    #[cfg(windows)] { win::cursor() }
    #[cfg(not(windows))] { (0, 0) }
}

/// Install the Explorer -> ZenFile drop target on the main window. Idempotent.
pub fn install_drop_target(hwnd: isize) -> Result<(), String> {
    #[cfg(windows)]
    {
        win::install_drop_target(hwnd as windows_sys::Win32::Foundation::HWND)
    }
    #[cfg(not(windows))]
    {
        let _ = hwnd;
        Ok(())
    }
}

pub fn take_external_drops() -> Vec<ExternalDrop> {
    #[cfg(windows)]
    { win::take_external_drops() }
    #[cfg(not(windows))]
    { Vec::new() }
}

pub fn external_hover_point() -> Option<(i32, i32)> {
    #[cfg(windows)]
    { win::external_hover_point() }
    #[cfg(not(windows))]
    { None }
}

pub fn set_external_drop_ok(ok: bool) {
    #[cfg(windows)]
    { win::set_external_drop_ok(ok); }
    #[cfg(not(windows))]
    { let _ = ok; }
}

/// Publish a file clipboard for other ZenFile windows and Explorer.
pub fn write_file_clipboard(paths: &[PathBuf], cut: bool) -> bool {
    #[cfg(windows)]
    { win::write_clipboard(paths, cut) }
    #[cfg(not(windows))]
    { let _ = (paths, cut); false }
}

/// Read a file clipboard written by ZenFile or Explorer.
pub fn read_file_clipboard() -> Option<(Vec<PathBuf>, bool)> {
    #[cfg(windows)]
    { win::read_clipboard() }
    #[cfg(not(windows))]
    { None }
}

/// True when the physical cursor has left ZenFile's main window. The UI uses
/// this to hand a drag over to Windows OLE.
pub fn cursor_outside_window() -> bool {
    #[cfg(windows)] { win::cursor_outside_window() }
    #[cfg(not(windows))] { false }
}

/// 拖出的标签若落在另一个 ZenFile 窗口上，返回那个进程的 pid。
pub fn other_zenfile_window_at(x: i32, y: i32) -> Option<u32> {
    #[cfg(windows)] { win::other_zenfile_window_at(x, y) }
    #[cfg(not(windows))] { let _ = (x, y); None }
}

/// Capture the main window so mouse events keep flowing when the pointer
/// leaves the client area (see `win::set_capture`). Call this the moment a
/// file/tab drag becomes active and release it on every drag-end path.
pub fn set_capture() {
    #[cfg(windows)] { win::set_capture(); }
    #[cfg(not(windows))] {}
}
pub fn release_capture() {
    #[cfg(windows)] { win::release_capture(); }
    #[cfg(not(windows))] {}
}

/// Physical mouse-button state, read straight from the OS.
///
/// Once the pointer leaves our window, winit stops delivering `CursorMoved`
/// and can report the button as released even though the user is still
/// holding it. Every "is the drag still alive / has it crossed the window
/// edge" decision MUST use this instead of egui's `pointer.primary_down()`
/// and `latest_pos()`, otherwise the OLE handoff (and tab tear-off) never
/// fires and the ghost stays pinned inside the window.
pub fn pointer_down() -> bool {
    #[cfg(windows)] { win::pointer_down() }
    #[cfg(not(windows))] { false }
}

/// OS-level RIGHT-button state. Used by the right-drag split gesture, which
/// must not be confused with the left-button press state.
pub fn secondary_down() -> bool {
    #[cfg(windows)] { win::secondary_down() }
    #[cfg(not(windows))] { false }
}

/// Physical cursor in *egui logical* window coordinates. Unlike
/// `Context::input(|i| i.pointer.latest_pos())` this keeps updating while the
/// pointer is outside the window (values simply go beyond the rect).
pub fn pointer_pos(ctx: &egui::Context) -> Option<egui::Pos2> {
    let (x, y) = screen_cursor();
    let ppp = ctx.pixels_per_point().max(0.01);
    let r = ctx.input(|i| i.viewport().outer_rect).unwrap_or(egui::Rect::ZERO);
    // `outer_rect` is in logical points on the virtual screen; the cursor is
    // in physical pixels. Convert both into the same logical window space.
    Some(egui::pos2(x as f32 / ppp - r.left(), y as f32 / ppp - r.top()))
}
