#[cfg(windows)]
mod extras {
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;
    use std::sync::Mutex;
    use windows_sys::Win32::Foundation::{HWND, POINT, RECT, SIZE};
    use windows_sys::Win32::Graphics::Gdi::{
        CreateCompatibleDC, CreateDIBSection, CreateFontW, CreateSolidBrush,
        DeleteDC, DeleteObject, DrawTextW, FillRect, GetDC, ReleaseDC,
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
    impl Drop for TabGhost {
        fn drop(&mut self) {
            unsafe {
                if !self.dc.is_null() {
                    if !self.old_bmp.is_null() { SelectObject(self.dc, self.old_bmp); }
                    if !self.old_font.is_null() { SelectObject(self.dc, self.old_font); }
                }
                if !self.bmp.is_null() { DeleteObject(self.bmp); }
                if !self.font.is_null() { DeleteObject(self.font); }
                if !self.brush.is_null() { DeleteObject(self.brush); }
                if !self.dc.is_null() { DeleteDC(self.dc); }
                if !self.hwnd.is_null() { DestroyWindow(self.hwnd); }
            }
        }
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
        tab_ghost_dispose();
    }
    /// static 永不析构，Drop 不会自己跑：显式置 None 才真正释放 GDI 句柄。
    /// 下次 show 会走 `TabGhost::new()` 重建，因此隐藏时释放是安全的。
    pub fn tab_ghost_dispose() {
        if let Ok(mut g) = GHOST.lock() { *g = None; }
    }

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

/// 系统剪贴板的变更序号：每次有程序改内容它都会变。0 表示查询失败。
pub fn clipboard_sequence() -> u32 {
    #[cfg(windows)]
    { win::clipboard_sequence() }
    #[cfg(not(windows))]
    { 0 }
}

/// 系统剪贴板自 `last`（本窗口写入后记下的序号）之后是否被别人改过。
/// 查询失败按「改过」处理，沿用旧的同步行为。
pub fn clipboard_changed(last: Option<u32>, now: u32) -> bool {
    now == 0 || last != Some(now)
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

#[cfg(test)]
mod clipboard_seq_tests {
    use super::clipboard_changed;

    #[test]
    fn own_write_is_not_superseded_by_the_system_clipboard() {
        // 本窗口写完剪贴板后序号记成 7：序号没变就不能让系统内容盖掉。
        assert!(!clipboard_changed(Some(7), 7));
        // 别的程序改过（序号跳了）就要改用它的内容。
        assert!(clipboard_changed(Some(7), 8));
        // 从没写过：系统内容可以直接用。
        assert!(clipboard_changed(None, 8));
        // 查询失败按「被改过」处理，保持旧的同步行为。
        assert!(clipboard_changed(Some(7), 0));
    }
}
