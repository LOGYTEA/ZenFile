//! Windows system-tray icon, context menu and Run-key autostart helpers.
//!
//! The tray lives on a dedicated background thread with its own message-only
//! window and message loop; events are handed back to the UI thread through a
//! non-blocking queue. Everything Win32-specific is behind `#[cfg(windows)]`
//! with an inert `#[cfg(not(windows))]` stub of identical signature.

use std::collections::VecDeque;
use std::sync::Mutex;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrayEvent {
    Show,
    Hide,
    Settings,
    Quit,
    /// Single left click on the tray icon.
    LeftClick,
    /// Right click: ABSOLUTE screen coordinates for the themed popup viewport.
    ContextMenu { x: i32, y: i32 },
}

/// State shared between the UI thread and the tray thread.
struct Shared {
    events: Mutex<VecDeque<TrayEvent>>,
    pending_tooltip: Mutex<Option<String>>,
}

/// Root egui context, registered once by the UI thread. The tray owns its own
/// Win32 message loop and cannot consume its own queue: after the shell window
/// is hidden, eframe has no redraw events, so a right-click would otherwise
/// sit in `Shared::events` forever. Requesting a repaint from the tray thread
/// wakes the event loop through eframe's repaint proxy.
static UI_CONTEXT: std::sync::OnceLock<egui::Context> = std::sync::OnceLock::new();

/// 级联落点的纯计算（全部是 egui 逻辑点）。
///
/// `base` = 已有窗口正常态的左上角，`count` = 已开窗口数（至少 1），
/// `size` = 新窗口尺寸，`work` = 目标显示器工作区 `(left, top, right, bottom)`。
///
/// 结果夹在工作区内；正向空间不足时改用反向偏移，避免贴边窗口被夹回原位。
pub(crate) fn cascade_place(base: (f32, f32), count: usize, size: (f32, f32),
                            work: Option<(f32, f32, f32, f32)>) -> (f32, f32) {
    let step = 32.0 * count.max(1) as f32;
    let mut x = base.0 + step;
    let mut y = base.1 + step;
    if let Some((l, t, r, b)) = work {
        let max_x = (r - size.0).max(l);
        let max_y = (b - size.1).max(t);
        x = cascade_axis(base.0, step, l, max_x);
        y = cascade_axis(base.1, step, t, max_y);
    }
    (x, y)
}

fn cascade_axis(base: f32, step: f32, min: f32, max: f32) -> f32 {
    let forward = (base + step).clamp(min, max);
    if forward >= base + step { forward } else { (base - step).clamp(min, max) }
}

#[derive(Default)]
struct ParkedWindowState {
    window: Option<(isize, isize)>,
}

impl ParkedWindowState {
    const fn new() -> Self {
        Self { window: None }
    }

    fn remember(&mut self, hwnd: isize, exstyle: isize) {
        self.window = Some((hwnd, exstyle));
    }

    fn take(&mut self, hwnd: isize) -> Option<isize> {
        let (owner, exstyle) = self.window?;
        if owner != hwnd {
            return None;
        }
        self.window = None;
        Some(exstyle)
    }

    fn clear(&mut self) {
        self.window = None;
    }

    fn is_empty(&self) -> bool {
        self.window.is_none()
    }
}

pub fn bind_ui_context(ctx: &egui::Context) {
    let _ = UI_CONTEXT.set(ctx.clone());
}

pub(crate) fn wake_ui() {
    if let Some(ctx) = UI_CONTEXT.get() {
        ctx.request_repaint();
    }
}

#[cfg(windows)]
mod platform {
    use super::{ParkedWindowState, Shared, TrayEvent};
    use std::collections::{HashMap, VecDeque};
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
    use std::sync::mpsc::SyncSender;
    use std::sync::{Arc, Mutex, OnceLock, Weak};
    use windows_sys::Win32::Foundation::{
        CloseHandle, GetLastError, SetLastError, ERROR_ALREADY_EXISTS, ERROR_FILE_NOT_FOUND,
        ERROR_SUCCESS, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM,
    };    // SetWindowRgn lives in Graphics::Gdi in windows-sys 0.59 (linked to
    // user32.dll), not in UI::WindowsAndMessaging.
    use windows_sys::Win32::Graphics::Gdi::{
        CombineRgn, CreatePolygonRgn, CreateRectRgn, CreateRoundRectRgn, DeleteObject,
        SetWindowRgn, HRGN, RGN_OR, WINDING,
    };
    use windows_sys::Win32::System::LibraryLoader::{
        GetModuleHandleW, GetProcAddress, LoadLibraryW,
    };
    use windows_sys::Win32::System::Threading::{
        CreateMutexW, GetCurrentProcessId,
    };
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
    use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
        HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_SZ,
    };
    use windows_sys::Win32::UI::Shell::{
        DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass,
        Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY,
        NOTIFYICONDATAW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyIcon, DestroyWindow, DispatchMessageW,
        EnumWindows, FindWindowW, GetCursorPos, GetForegroundWindow,
        GetLayeredWindowAttributes,
        GetMessageW, GetWindow, GetWindowLongPtrW,
        GetWindowRect, GetWindowThreadProcessId,
        IsWindowVisible, LoadIconW, LoadImageW,
        PeekMessageW, PostThreadMessageW, RegisterClassW, RegisterWindowMessageW,
        SetForegroundWindow, SetLayeredWindowAttributes, SetWindowLongPtrW, SetWindowPos,
        ShowWindow, TranslateMessage, IsWindow, GetClientRect, SetWindowTextW,
        BringWindowToTop, IsIconic,
        GWL_EXSTYLE, GWLP_HWNDPARENT, GWLP_USERDATA, GW_OWNER, HICON, HWND_MESSAGE, IDI_APPLICATION, IMAGE_ICON,
        LWA_ALPHA, LWA_COLORKEY, LR_LOADFROMFILE, MSG, PM_NOREMOVE, SWP_FRAMECHANGED, SWP_NOACTIVATE,
        SWP_ASYNCWINDOWPOS, SWP_NOCOPYBITS, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER,
        SW_HIDE, SW_RESTORE, SW_SHOW, SW_SHOWNOACTIVATE,
        WM_APP, WM_LBUTTONUP, WM_NCDESTROY, WM_RBUTTONUP, WM_SHOWWINDOW, WM_STYLECHANGED,
        WM_WINDOWPOSCHANGED, WNDCLASSW, WS_EX_APPWINDOW, WS_EX_LAYERED, WS_EX_TOOLWINDOW,
        WS_EX_TRANSPARENT,
    };

    const RUN_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
    const RUN_VALUE: &str = crate::edition::RUN_VALUE;
    const MUTEX_NAME: &str = crate::edition::SINGLE_INSTANCE_MUTEX;

    const TRAY_UID: u32 = 1;
    const WM_TRAY_MSG: u32 = WM_APP + 1; // icon -> window callback
    const WM_APP_QUIT: u32 = WM_APP + 2; // Drop -> thread
    const WM_APP_TOOLTIP: u32 = WM_APP + 3; // set_tooltip -> thread

    /// The live icon registration, kept as plain integers so it can sit in a
    /// `static`. The exit watchdog deletes the icon from its own thread when
    /// the tray message loop never gets to run its teardown; without it a hard
    /// exit leaves a ghost icon in the notification area until Explorer is
    /// hovered.
    static LIVE_ICON: std::sync::Mutex<Option<(isize, u32)>> = std::sync::Mutex::new(None);

    /// Best-effort icon removal from any thread.
    pub fn remove_icon_now() {
        let Ok(guard) = LIVE_ICON.lock() else { return };
        let Some((hwnd, uid)) = *guard else { return };
        unsafe {
            let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
            nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
            nid.hWnd = hwnd as HWND;
            nid.uID = uid;
            Shell_NotifyIconW(NIM_DELETE, &nid);
        }
    }

    /// Gives each concurrent tray instance a unique window class name so that
    /// `RegisterClassW` never collides with an already-registered class.
    static CLASS_SEQ: AtomicU32 = AtomicU32::new(0);

    /// Data reachable from the (capture-less) window procedure via
    /// `GWLP_USERDATA`. All accesses are shared/immutable, so the raw pointer
    /// never violates aliasing rules.
    struct State {
        shared: Arc<Shared>,
        nid: NOTIFYICONDATAW,
        taskbar_created_msg: u32,
    }

    pub struct Tray {
        shared: Arc<Shared>,
        /// 工作线程就绪后写入；启动阶段不等它，避免把建窗 + 加图标的
        /// 十几毫秒算进首帧前的启动时间。必须与工作线程写入的是同一个
        /// 槽位，否则 tooltip/退出消息永远发不出去。
        thread_id: Arc<Mutex<Option<u32>>>,
    }

    impl Tray {
        pub fn start(icon_path: &Path, tooltip: &str) -> Tray {
            let shared = Arc::new(Shared {
                events: Mutex::new(VecDeque::new()),
                pending_tooltip: Mutex::new(None),
            });

            // 异步就绪：工作线程建好窗口和图标后把 tid 写回来，主线程
            // 立刻返回（实测同步等待要 13~14ms，是构造期最大的一笔）。
            let ip = icon_path.to_path_buf();
            let tip = tooltip.to_string();
            let sh = Arc::clone(&shared);
            let slot = Arc::new(Mutex::new(None::<u32>));
            let slot2 = Arc::clone(&slot);

            let _ = std::thread::Builder::new()
                .name("zenfile-tray".to_string())
                .spawn(move || {
                    let (ready_tx, ready_rx) = std::sync::mpsc::sync_channel::<Option<u32>>(0);
                    // worker 在同一线程里先报告 tid，再进入消息循环。
                    let inner_slot = Arc::clone(&slot2);
                    let reporter = std::thread::Builder::new()
                        .name("zenfile-tray-ready".to_string())
                        .spawn(move || {
                            if let Ok(Some(tid)) = ready_rx.recv() {
                                if let Ok(mut g) = inner_slot.lock() { *g = Some(tid); }
                            }
                        });
                    tray_worker(ip, tip, sh, ready_tx);
                    if let Ok(h) = reporter { let _ = h.join(); }
                });

            Tray { shared, thread_id: slot }
        }

        fn tid(&self) -> Option<u32> {
            self.thread_id.lock().ok().and_then(|g| *g)
        }

        pub fn poll(&self) -> Option<TrayEvent> {
            match self.shared.events.try_lock() {
                Ok(mut q) => q.pop_front(),
                Err(_) => None,
            }
        }

        pub fn set_tooltip(&self, text: &str) {
            if let Some(tid) = self.tid() {
                if let Ok(mut slot) = self.shared.pending_tooltip.lock() {
                    *slot = Some(text.to_string());
                }
                unsafe {
                    PostThreadMessageW(tid, WM_APP_TOOLTIP, 0, 0);
                }
            }
        }
    }

    impl Drop for Tray {
        fn drop(&mut self) {
            if let Some(tid) = self.tid() {
                unsafe {
                    PostThreadMessageW(tid, WM_APP_QUIT, 0, 0);
                }
            }
        }
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// Read a top-level window caption without sending `WM_GETTEXT` to another
    /// process. `GetWindowTextW` cross-process calls can block indefinitely when
    /// the target window's thread is hung; `EnumWindows` then pins the ZenFile
    /// UI thread during cascade positioning. `InternalGetWindowText` reads the
    /// caption directly and is available on every supported Windows release.
    fn window_text_nonblocking(hwnd: HWND) -> String {
        type GetText = unsafe extern "system" fn(HWND, *mut u16, i32) -> i32;
        static GET_TEXT: OnceLock<Option<GetText>> = OnceLock::new();
        let Some(get_text) = GET_TEXT.get_or_init(|| {
            let module = wide("user32.dll");
            unsafe {
                let user32 = GetModuleHandleW(module.as_ptr());
                if user32.is_null() {
                    return None;
                }
                GetProcAddress(user32, c"InternalGetWindowText".as_ptr().cast::<u8>())
                    .map(|proc| std::mem::transmute::<_, GetText>(proc))
            }
        }) else {
            return String::new();
        };
        let mut buf = [0u16; 256];
        // SAFETY: the dynamically resolved function has the same signature as
        // GetWindowTextW; `buf` remains valid for the duration of the call.
        let len = unsafe { get_text(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
        if len <= 0 {
            return String::new();
        }
        String::from_utf16_lossy(&buf[..len as usize])
    }

    /// Classic Win32 popup menus ignore egui's palette. Opt the process into
    /// the immersive dark/light menu theme so the native tray menu matches the
    /// shell. Ordinals 135/136 of uxtheme.dll are `SetPreferredAppMode` and
    /// `FlushMenuThemes`; on builds where they are absent this is a no-op.
    pub fn set_menu_theme(dark: bool) {
        unsafe {
            let name = wide("uxtheme.dll");
            let lib = LoadLibraryW(name.as_ptr());
            if lib.is_null() { return; }
            if let Some(set) = GetProcAddress(lib, 135usize as *const u8) {
                let set: unsafe extern "system" fn(i32) -> i32 = std::mem::transmute(set);
                // PreferredAppMode: ForceDark = 2, ForceLight = 3.
                set(if dark { 2 } else { 3 });
            }
            if let Some(flush) = GetProcAddress(lib, 136usize as *const u8) {
                let flush: unsafe extern "system" fn() = std::mem::transmute(flush);
                flush();
            }
            // uxtheme stays loaded for the process lifetime; do not free it.
        }
    }

    fn make_tip(text: &str) -> [u16; 128] {
        let mut tip = [0u16; 128];
        for (i, c) in text.encode_utf16().take(127).enumerate() {
            tip[i] = c;
        }
        tip
    }

    fn push_event(state: &State, ev: TrayEvent) {
        if let Ok(mut q) = state.shared.events.lock() {
            q.push_back(ev);
        }
    }

    /// Load `icon_path` as an icon; on failure fall back to the stock
    /// application icon. The second return value says whether we own the icon
    /// (and therefore must `DestroyIcon` it on teardown).
    /// One main window + one tray: a named mutex is held for the whole process
    /// lifetime. `--detached` child windows deliberately bypass this check.
    pub fn claim_single_instance() -> bool {
        try_claim_single_instance().unwrap_or(true)
    }

    /// Strict query: `None` means Win32 could not answer, so a handed-off
    /// hot window must stay detached rather than gain state-file write access.
    pub fn try_claim_single_instance() -> Option<bool> {
        claim_single_instance_named(MUTEX_NAME)
    }

    fn claim_single_instance_named(name: &str) -> Option<bool> {
        unsafe {
            let name = wide(name);
            // CreateMutexW does not clear a previous thread-local error on
            // success. Reset it first so ERROR_ALREADY_EXISTS can only describe
            // this call and cannot be inherited from earlier Win32 work.
            SetLastError(ERROR_SUCCESS);
            let h = CreateMutexW(std::ptr::null(), 1, name.as_ptr());
            if h.is_null() {
                return None;
            }
            if GetLastError() == ERROR_ALREADY_EXISTS {
                CloseHandle(h);
                return Some(false);
            }
            // HANDLE is a raw pointer: simply not calling CloseHandle keeps
            // the mutex owned by this process until the OS tears it down.
            let _ = h;
            Some(true)
        }
    }

    /// 把回收站等虚拟路径投送给已经运行的主实例（复用标签投送 IPC）。
    pub fn send_path_to_existing(path: &Path) {
        unsafe {
            let title = wide(crate::edition::PRODUCT);
            let hwnd = FindWindowW(std::ptr::null(), title.as_ptr());
            if hwnd.is_null() { return; }
            let mut pid: u32 = 0;
            GetWindowThreadProcessId(hwnd, &mut pid);
            if pid != 0 { crate::app::ipc_send_tab(pid, path); }
        }
    }

    /// Bring the already-running main window forward instead of starting a
    /// second shell with a second tray icon.
    pub fn activate_existing() {
        unsafe {
            let title = wide(crate::edition::PRODUCT);
            let hwnd = FindWindowW(std::ptr::null(), title.as_ptr());
            if !hwnd.is_null() {
                ShowWindow(hwnd, 9); // SW_RESTORE
                SetForegroundWindow(hwnd);
            }
        }
    }

    /// 同 `activate_existing`，但返回是否真的找到了主窗口。
    /// Win+E 接管用它区分「唤醒已有窗口」和「启动新进程」。
    pub fn try_activate_existing() -> bool {
        unsafe {
            let title = wide(crate::edition::PRODUCT);
            let hwnd = FindWindowW(std::ptr::null(), title.as_ptr());
            if hwnd.is_null() { return false; }
            ShowWindow(hwnd, 9);
            SetForegroundWindow(hwnd);
            true
        }
    }

    /// `collect_zenfile_windows` 的跨 FFI 状态。只统计「用户看得见」的窗口，
    /// 基准取第一个带可用几何的窗口。
    struct CascadeState {
        count: usize,
        base_hwnd: HWND,
        base: RECT,
    }

    /// 窗口「正常状态」下的外框（物理像素）。
    ///
    /// 最小化窗口的 `GetWindowRect` 返回 (-32000, -32000) 哨兵坐标（实测：
    /// 普通窗口 (100,100) 最小化后读回 (-32000,-32000)，还原后回到 (100,100)）。
    /// 级联若拿它当基准，新窗口会被直接摆到屏幕外——用户看到的就是一个
    /// 「存在、可见、但根本用不了」的僵尸窗口，而且再开一次又从前一个
    /// 屏幕外窗口继续偏移。`rcNormalPosition` 始终是还原后应处的位置，
    /// 最小化/最大化时都有效。
    unsafe fn normal_rect(hwnd: HWND) -> Option<RECT> {
        use windows_sys::Win32::UI::WindowsAndMessaging::{GetWindowPlacement, WINDOWPLACEMENT};
        let mut wp: WINDOWPLACEMENT = std::mem::zeroed();
        wp.length = std::mem::size_of::<WINDOWPLACEMENT>() as u32;
        if GetWindowPlacement(hwnd, &mut wp) == 0 { return None; }
        let r = wp.rcNormalPosition;
        if r.right - r.left < 200 || r.bottom - r.top < 150 { return None; }
        Some(r)
    }

    /// 矩形是否与虚拟屏幕（所有显示器合起来）有交集。屏幕外的僵尸窗口
    /// 既不该当级联基准，也不该推进偏移量。
    unsafe fn on_screen(r: &RECT) -> bool {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            GetSystemMetrics, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN,
            SM_YVIRTUALSCREEN,
        };
        let (vx, vy) = (GetSystemMetrics(SM_XVIRTUALSCREEN), GetSystemMetrics(SM_YVIRTUALSCREEN));
        let (vw, vh) = (GetSystemMetrics(SM_CXVIRTUALSCREEN), GetSystemMetrics(SM_CYVIRTUALSCREEN));
        if vw <= 0 || vh <= 0 { return true; }
        r.right > vx && r.left < vx + vw && r.bottom > vy && r.top < vy + vh
    }

    unsafe extern "system" fn collect_zenfile_windows(hwnd: HWND, lparam: LPARAM) -> i32 {
        let title = window_text_nonblocking(hwnd);
        if !title.is_empty() {
            // 只数真正的 shell 窗口：托盘菜单弹窗叫「ZenFile 菜单」，不算。
            if crate::edition::owns_title(&title) {
                let Some(r) = normal_rect(hwnd) else { return 1 };
                if !on_screen(&r) { return 1; }
                let st = &mut *(lparam as *mut CascadeState);
                st.count += 1;
                if st.base_hwnd.is_null() {
                    st.base_hwnd = hwnd;
                    st.base = r;
                }
            }
        }
        1
    }

    /// 主显示器工作区（物理像素）。进程还没有自己的窗口时 `work_area(0)`
    /// 拿不到 HWND，用 `SPI_GETWORKAREA` 直接问系统。
    unsafe fn primary_work_area() -> Option<[i32; 4]> {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            SystemParametersInfoW, SPI_GETWORKAREA,
        };
        let mut r: RECT = std::mem::zeroed();
        if SystemParametersInfoW(SPI_GETWORKAREA, 0, &mut r as *mut _ as *mut _ as *mut _, 0) == 0 {
            return None;
        }
        Some([r.left, r.top, r.right, r.bottom])
    }

    /// 第二个及以后实例的落点（egui 逻辑点，与 `ViewportBuilder::with_position`
    /// 的单位一致）。基准取已有窗口的**正常**矩形（不是最小化时的 -32000），
    /// 结果再夹到该显示器工作区内，保证新窗口一定整窗可见。
    pub fn cascade_pos() -> Option<(f32, f32)> {
        unsafe {
            let mut st: CascadeState = std::mem::zeroed();
            EnumWindows(Some(collect_zenfile_windows), &mut st as *mut _ as LPARAM);
            if st.count == 0 { return None; }
            let no_base = st.base_hwnd.is_null();
            let scale = {
                use windows_sys::Win32::UI::HiDpi::GetDpiForSystem;
                let dpi = if no_base { GetDpiForSystem() } else { GetDpiForWindow(st.base_hwnd) };
                if dpi == 0 { 1.0 } else { dpi as f32 / 96.0 }
            };
            let to_pt = |v: i32| v as f32 / scale;
            let size = if no_base { (1320.0, 840.0) } else {
                (to_pt(st.base.right - st.base.left), to_pt(st.base.bottom - st.base.top))
            };
            let area = if no_base {
                primary_work_area()
            } else {
                work_area(st.base_hwnd as isize)
            };
            // 没有可用的基准窗口（全是屏幕外僵尸）时从工作区左上角起算。
            let base = if no_base {
                area.map(|[l, t, ..]| (to_pt(l), to_pt(t))).unwrap_or((0.0, 0.0))
            } else {
                (to_pt(st.base.left), to_pt(st.base.top))
            };
            let work = area.map(|[l, t, r, b]| (to_pt(l), to_pt(t), to_pt(r), to_pt(b)));
            Some(super::cascade_place(base, st.count, size, work))
        }
    }

    /// Resource id of the icon compiled into `ZenFile.exe`
    /// (`assets/zenfile.rc` declares `1 ICON "assets\\zenfile.ico"`).
    const ICON_RESOURCE_ID: usize = 1;

    /// Resolve the notification-area icon. The embedded resource is the primary
    /// source: it survives a user who moved the loose `assets/` folder. A
    /// `MAKEINTRESOURCE` id is a pointer whose low word *is* the id, so the id
    /// has to be built from the real constant — a dangling pointer to some other
    /// integer silently asks for a resource that does not exist.
    fn load_icon(path: &Path) -> (HICON, bool) {
        let candidates: [&Path; 2] = [path, Path::new("zenfile.ico")];
        unsafe {
            let hinst = GetModuleHandleW(std::ptr::null());
            for (w, h) in [(32, 32), (16, 16)] {
                let res = LoadImageW(
                    hinst,
                    ICON_RESOURCE_ID as *const u16,
                    IMAGE_ICON,
                    w,
                    h,
                    0,
                );
                if !res.is_null() {
                    return (res, true);
                }
            }
            // HANDLE and HICON are both `*mut c_void` in windows-sys 0.59.
            for candidate in candidates {
                let wp = wide(&candidate.to_string_lossy());
                let h = LoadImageW(
                    std::ptr::null_mut(),
                    wp.as_ptr(),
                    IMAGE_ICON,
                    0,
                    0,
                    LR_LOADFROMFILE,
                );
                if !h.is_null() {
                    return (h, true);
                }
            }
            let stock = LoadIconW(std::ptr::null_mut(), IDI_APPLICATION);
            if !stock.is_null() {
                return (stock, false); // shared stock icon, do not destroy
            }
            (std::ptr::null_mut(), false)
        }
    }

    /// Enumerates our top-level windows. `show == true` restores them,
    /// `false` hides them. Running this on the TRAY thread is essential: once
    /// the root window is hidden, eframe stops calling `App::update`, so an
    /// event queued for the UI thread would never be consumed.
    unsafe extern "system" fn enum_zenfile_windows(hwnd: HWND, lparam: LPARAM) -> i32 {
        let title = window_text_nonblocking(hwnd);
        if !title.is_empty() {
            // ONLY real shell windows. The themed tray menu is a persistent
            // but normally HIDDEN immediate viewport titled "ZenFile 菜单";
            // it is painted with nothing but an opaque background while
            // closed. A prefix match used to SW_RESTORE that window on every
            // tray left-click, leaving an empty dark rounded rectangle on the
            // desktop. eframe only emits ViewportCommand::Visible when the
            // builder value CHANGES, so once shown externally it stayed up.
            // Detached tabs also use the exact title "ZenFile" and are meant
            // to be restored here.
            if crate::edition::owns_title(&title) {
                let state = &mut *(lparam as *mut (usize, usize, bool));
                if IsWindowVisible(hwnd) != 0 { state.1 += 1; }
                state.0 += 1;
                if state.2 {
                    ShowWindow(hwnd, 9); // SW_RESTORE also clears SW_HIDE
                    SetForegroundWindow(hwnd);
                } else {
                    ShowWindow(hwnd, 0); // SW_HIDE
                }
            }
        }
        1
    }

    /// Re-hide the persistent popup window if an older session (or an older
    /// build) already left it visible. Harmless when it is hidden, and it
    /// also returns focus to the shell after a tray left-click.
    fn hide_menu_window() {
        unsafe {
            let title = wide(crate::edition::MENU_TITLE);
            let hwnd = FindWindowW(std::ptr::null(), title.as_ptr());
            if !hwnd.is_null() { ShowWindow(hwnd, 0); } // SW_HIDE
        }
    }

    /// Ensure winit's root window really has focus before a native
    /// move/resize command is issued. egui-winit silently drops
    /// `StartDrag` when `window.has_focus()` is false (an always-on-top
    /// popup had previously stolen the foreground), which made the shell
    /// impossible to drag.
    /// 前台窗口是否属于本进程。后台窗口不需要按帧重绘。
    /// 用 pid 判定而不是比较 root_hwnd：immediate viewport（托盘菜单、
    /// 属性窗口）成为前台时也必须保持高响应，否则快捷键会延迟。
    pub fn is_foreground() -> bool {
        unsafe {
            let fg = GetForegroundWindow();
            if fg.is_null() { return false; }
            let mut pid: u32 = 0;
            GetWindowThreadProcessId(fg, &mut pid);
            pid == GetCurrentProcessId()
        }
    }

    pub fn activate_hwnd(hwnd: isize) -> bool {
        if hwnd == 0 { return false; }
        unsafe {
            let hwnd = hwnd as HWND;
            if IsWindow(hwnd) == 0 { return false; }
            if IsIconic(hwnd) != 0 {
                ShowWindow(hwnd, SW_RESTORE);
            } else {
                ShowWindow(hwnd, SW_SHOW);
            }
            BringWindowToTop(hwnd);
            SetForegroundWindow(hwnd);
            GetForegroundWindow() == hwnd
        }
    }

    pub fn focus_root() {
        unsafe {
            let hwnd = root_hwnd();
            if hwnd.is_null() { return; }
            SetForegroundWindow(hwnd);
        }
    }

    /// Physical outer rectangle [x, y, w, h] of the shell window. Used as the
    /// immutable origin of a self-driven move/resize gesture.
    pub fn window_rect() -> Option<[i32; 4]> {
        unsafe {
            let hwnd = root_hwnd();
            if hwnd.is_null() { return None; }
            let mut r: RECT = std::mem::zeroed();
            if GetWindowRect(hwnd, &mut r) == 0 { return None; }
            Some([r.left, r.top, r.right - r.left, r.bottom - r.top])
        }
    }

    /// Outer rectangle [x, y, w, h] the window WOULD have if restored.
    ///
    /// `GetWindowRect` on a maximised window reports the whole (borderless)
    /// screen, so using it as the origin of a move gesture drags the maximised
    /// window around instead of restoring it first - exactly the Windows
    /// misfeature users notice. `WINDOWPLACEMENT.rcNormalPosition` keeps the
    /// pre-maximise geometry (it does NOT include the invisible DWM border, so
    /// it is 8px tighter on each side than `GetWindowRect` on Win10).
    pub fn normal_window_rect() -> Option<[i32; 4]> {
        use windows_sys::Win32::UI::WindowsAndMessaging::{GetWindowPlacement, WINDOWPLACEMENT};
        unsafe {
            let hwnd = root_hwnd();
            if hwnd.is_null() { return None; }
            let mut wp: WINDOWPLACEMENT = std::mem::zeroed();
            wp.length = std::mem::size_of::<WINDOWPLACEMENT>() as u32;
            if GetWindowPlacement(hwnd, &mut wp) == 0 { return None; }
            let r = wp.rcNormalPosition;
            let (w, h) = (r.right - r.left, r.bottom - r.top);
            if w <= 0 || h <= 0 { return None; }
            Some([r.left, r.top, w, h])
        }
    }

    /// Is the root window maximised right now (Win32 truth, not egui state)?
    pub fn is_zoomed() -> bool {
        use windows_sys::Win32::UI::WindowsAndMessaging::IsZoomed;
        unsafe {
            let hwnd = root_hwnd();
            if hwnd.is_null() { return false; }
            IsZoomed(hwnd) != 0
        }
    }

    /// Restore a maximised window and place it directly under the cursor.
    ///
    /// `SetWindowPlacement` looks atomic but is not: with `SW_SHOWNORMAL` on a
    /// maximised window it FIRST runs the restore (which brings back the saved
    /// normal rect) and only then applies `rcNormalPosition`, so the old spot is
    /// presented for a frame — the hitch users call「卡一下」.
    ///
    /// `ShowWindow(SW_RESTORE)` followed by ONE `SetWindowPos` avoids that: the
    /// restore happens synchronously inside the same call chain, nothing is
    /// painted in between, and the window is presented once at its new spot.
    pub fn restore_at(x: i32, y: i32, w: i32, h: i32) -> bool {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            SetWindowPos, ShowWindow, SWP_NOACTIVATE, SWP_NOZORDER, SW_RESTORE,
        };
        unsafe {
            let hwnd = root_hwnd();
            if hwnd.is_null() { return false; }
            ShowWindow(hwnd, SW_RESTORE);
            SetWindowPos(hwnd, std::ptr::null_mut(), x, y, w.max(1), h.max(1),
                         SWP_NOZORDER | SWP_NOACTIVATE) != 0
        }
    }

    /// 根窗口客户区矩形（物理像素），给「指针是否压在窗口上」用。
    pub fn root_client_rect() -> Option<[i32; 4]> {
        use windows_sys::Win32::Graphics::Gdi::ClientToScreen;
        unsafe {
            let hwnd = root_hwnd();
            if hwnd.is_null() { return None; }
            let mut r: RECT = std::mem::zeroed();
            if GetClientRect(hwnd, &mut r) == 0 { return None; }
            let mut pt = POINT { x: 0, y: 0 };
            if ClientToScreen(hwnd, &mut pt) == 0 { return None; }
            Some([pt.x, pt.y, pt.x + (r.right - r.left), pt.y + (r.bottom - r.top)])
        }
    }

    /// 指针此刻是否压在根窗口上（不受焦点影响）。
    ///
    /// 后台窗口要正确响应悬停，就必须在指针进入时按帧重绘；判断「指针在
    /// 窗口上」不能用 winit 的 hover 状态（那需要先有帧），只能问 Win32。
    pub fn pointer_over_root() -> bool {
        let Some([l, t, r, b]) = root_client_rect() else { return false; };
        let Some((cx, cy)) = cursor_screen() else { return false; };
        cx >= l && cx < r && cy >= t && cy < b
    }

    /// Apply a new outer rectangle during a self-driven move/resize gesture.
    /// All values are PHYSICAL pixels, matching `GetCursorPos`.
    ///
    /// 值没变就直接返回：手势驱动每帧都调它，如果指针这一帧没动（或已到
    /// 最小尺寸夹住），无条件 `SetWindowPos` 会让系统每帧重排窗口 + 重合成
    /// DWM，观感就是拖动时「咔咔咔」地抖。`SWP_ASYNCWINDOWPOS` 让系统把
    /// 移动放到自己的队列里异步执行，不阻塞绘制线程。
    pub fn set_window_rect(x: i32, y: i32, w: i32, h: i32) {
        let w = w.max(1);
        let h = h.max(1);
        unsafe {
            let hwnd = root_hwnd();
            if hwnd.is_null() { return; }
            let mut r: RECT = std::mem::zeroed();
            let known = GetWindowRect(hwnd, &mut r) != 0;
            let same_size = known
                && (r.right - r.left) == w && (r.bottom - r.top) == h;
            // 值完全没变：这一帧无事可做。
            if known && r.left == x && r.top == y && same_size { return; }
            if same_size {
                // 纯移动：加 SWP_NOSIZE。系统不会再走一次尺寸变更 / 客户区
                // 重排，拖动标题栏时画面不再重排 framebuffer——这正是「拖动
                // 咔咔」的主要来源。位置变化本身只挪窗口，代价极低。
                SetWindowPos(hwnd, std::ptr::null_mut(), x, y, 0, 0,
                             SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
            } else {
                SetWindowPos(hwnd, std::ptr::null_mut(), x, y, w, h,
                             SWP_NOZORDER | SWP_NOACTIVATE);
            }
        }
    }

    /// 缩放专用：异步改外框，调用方（后台线程）因此不会阻塞 UI 线程。
    ///
    /// 与 `set_window_rect` 的区别是**不回读** `GetWindowRect`、并带
    /// `SWP_ASYNCWINDOWPOS`：
    ///
    /// - 同步 `SetWindowPos` 要 SendMessage 到 UI 线程并等它把手上这一帧跑完
    ///   才返回。UI 在满帧绘制时单次能阻塞几十毫秒，后台线程的节拍就被拉长，
    ///   窗口于是落后光标一截——之前靠把 UI 压到 20fps 硬顶上，代价是画面卡。
    /// - 异步只把请求投进 UI 线程的队列就返回。`WM_WINDOWPOSCHANGED` 与
    ///   `WM_SIZE` 仍在下一帧开始前被处理，所以「先 Resize 表面再绘制」的
    ///   顺序不变，黑边依旧不会出现。
    ///
    /// 外框由 `winresize` 自己维护，所以这里可以完全不读窗口状态。
    pub fn set_window_rect_async(x: i32, y: i32, w: i32, h: i32) {
        unsafe {
            let hwnd = root_hwnd();
            if hwnd.is_null() { return; }
            SetWindowPos(hwnd, std::ptr::null_mut(), x, y, w.max(1), h.max(1),
                         SWP_NOZORDER | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS | SWP_NOCOPYBITS);
        }
    }

    fn for_each_zenfile_window(show: bool) -> usize {
        let mut state = (0usize, 0usize, show);
        unsafe {
            EnumWindows(Some(enum_zenfile_windows), &mut state as *mut _ as LPARAM);
        }
        state.1
    }

    /// Restore every ZenFile window (main shell plus detached children) and
    /// report how many were visible before the call. Unparking first restores
    /// opacity / taskbar presence - without it a parked root stays invisible.
    pub fn show_all_windows() -> usize {
        unpark_shell();
        // A stale tray-menu popup must never survive a left-click restore.
        hide_menu_window();
        for_each_zenfile_window(true)
    }

    #[allow(dead_code)]
    pub fn hide_all_windows() -> usize { for_each_zenfile_window(false) }

    /// Physical left-button state, polled by the themed tray menu. Only the
    /// LEFT button is tracked: the right button re-opens the menu and must not
    /// dismiss it on the same gesture.
    static LEFT_DOWN: AtomicBool = AtomicBool::new(false);

    /// Separate rising-edge latch for the themed popup's row clicks. An
    /// immediate viewport that is hidden and re-shown can stop delivering
    /// pointer events to egui, so the menu also maps real Win32 left clicks
    /// to rows; keeping its own latch avoids disturbing `left_click_outside`.
    static POPUP_LEFT_DOWN: AtomicBool = AtomicBool::new(false);

    pub fn reset_click_state() {
        LEFT_DOWN.store(false, Ordering::Relaxed);
        POPUP_LEFT_DOWN.store(false, Ordering::Relaxed);
        // Drain the key state once so the first poll after the menu opens
        // starts from a clean slate. The call is harmless: we only ever read
        // bit 15 (current state), never the process-global bit-0 latch.
        let _ = unsafe { GetAsyncKeyState(0x01) };
    }

    /// Return the tray-menu row (0..3) under a fresh physical left click.
    /// `rect` is the popup window in PHYSICAL pixels; `ppp` converts the
    /// egui-point row geometry used by `draw_tray_items` to those pixels.
    pub fn popup_click_row(rect: [i32; 4], ppp: f32) -> Option<usize> {
        let down = pointer_down_now();
        let was = POPUP_LEFT_DOWN.swap(down, Ordering::Relaxed);
        if !(down && !was) { return None; }
        let mut pt: POINT = unsafe { std::mem::zeroed() };
        if unsafe { GetCursorPos(&mut pt) } == 0 { return None; }
        let l = rect[0] as f32;
        let t = rect[1] as f32;
        let w = (rect[2] - rect[0]) as f32;
        let h = (rect[3] - rect[1]) as f32;
        let x = pt.x as f32 - l;
        let y = pt.y as f32 - t;
        if x < 6.0 * ppp || x > w - 6.0 * ppp || y < 0.0 || y > h { return None; }
        for i in 0..4usize {
            let y0 = (6.0 + i as f32 * 30.0 + if i > 2 { 9.0 } else { 0.0 }) * ppp;
            if y >= y0 && y < y0 + 30.0 * ppp { return Some(i); }
        }
        None
    }

    /// Raw physical "is the left button down right now" state. Bit 15 is the
    /// only reliable field: bit 0 is a process-global "pressed since last
    /// call" latch that any other caller can consume or set, which made the
    /// menu vanish on a stale first read. ui.rs polls this at ~16 ms.
    pub fn pointer_down_now() -> bool {
        (unsafe { GetAsyncKeyState(0x01) } as u16 & 0x8000) != 0
    }

    /// Cursor position in physical screen pixels. Needed when the release
    /// happens outside every egui viewport (the window region made the gaps
    /// click-through, and the drag itself is captured by the root window).
    pub fn cursor_screen() -> Option<(i32, i32)> {
        let mut pt: POINT = unsafe { std::mem::zeroed() };
        if unsafe { GetCursorPos(&mut pt) } == 0 { return None; }
        Some((pt.x, pt.y))
    }

    /// True on the rising edge of a left click that landed outside `rect`
    /// (physical screen pixels: left, top, right, bottom). A global key-state
    /// poll is required because a borderless always-on-top viewport never
    /// receives pointer events that happen over another window.
    pub fn left_click_outside(rect: [i32; 4]) -> bool {
        let down = pointer_down_now();
        let was_down = LEFT_DOWN.swap(down, Ordering::Relaxed);
        let rising = down && !was_down;
        if !rising { return false; }
        let mut pt: POINT = unsafe { std::mem::zeroed() };
        if unsafe { GetCursorPos(&mut pt) } == 0 { return false; }
        pt.x < rect[0] || pt.x > rect[2] || pt.y < rect[1] || pt.y > rect[3]
    }

    /// Clip an undecorated egui popup viewport to a rounded rectangle so its
    /// four corners are actually transparent instead of showing a hard square
    /// OS-window background. `w`, `h` and `radius` are PHYSICAL pixels.
    /// `title` must match the viewport's `with_title` exactly (FindWindowW is
    /// an exact match).
    ///
    /// eframe/glow cannot reliably give this child viewport an alpha channel
    /// on the root GL config, so a Win32 window region is the only robust way
    /// to get real rounded corners here. After a successful `SetWindowRgn`
    /// the SYSTEM owns `rgn`, so it must NOT be deleted on the success path.
    pub fn round_viewport(title: &str, w: i32, h: i32, radius: i32) -> bool {
        unsafe {
            let title_w = wide(title);
            let hwnd = FindWindowW(std::ptr::null(), title_w.as_ptr());
            if hwnd.is_null() {
                return false;
            }
            let rgn = CreateRoundRectRgn(0, 0, w + 1, h + 1, radius, radius);
            if rgn.is_null() {
                return false;
            }
            // redraw = TRUE (1). On success ownership of `rgn` transfers to
            // the system; on failure it does not, so release it to avoid a
            // GDI handle leak.
            let ok = SetWindowRgn(hwnd, rgn, 1) != 0;
            if !ok {
                DeleteObject(rgn);
            }
            ok
        }
    }

    /// Clip an undecorated popup viewport to a union of rounded rectangles and
    /// closed polygons, so everything outside is REAL window transparency
    /// (the Win10 glow swapchain has no per-pixel alpha).
    ///
    /// **Must be called while the window is still hidden.** Setting a region
    /// on a visible window makes DWM re-enter the window procedure
    /// synchronously mid-paint; with a GL swapchain that corrupts the context
    /// and kills the process with no panic and no dump. The tray popup has
    /// always done it this way (before showing), which is why it never crashed.
    /// `rects`/`polys` are PHYSICAL pixels, window-local; `radius` is the
    /// rounded-corner radius in physical pixels.
    pub fn region_viewport(hwnd: isize, rects: &[[i32; 4]], radius: i32,
                           polys: &[Vec<[i32; 2]>]) -> bool {
        if hwnd == 0 || (rects.is_empty() && polys.is_empty()) { return false; }
        unsafe {
            if IsWindow(hwnd as HWND) == 0 { return false; }
            let rgn: HRGN = CreateRectRgn(0, 0, 0, 0);
            if rgn.is_null() { return false; }
            for r in rects {
                let piece = if radius > 0 {
                    CreateRoundRectRgn(r[0], r[1], r[2] + 1, r[3] + 1, radius, radius)
                } else {
                    CreateRectRgn(r[0], r[1], r[2] + 1, r[3] + 1)
                };
                if piece.is_null() { continue; }
                CombineRgn(rgn, rgn, piece, RGN_OR);
                DeleteObject(piece);
            }
            for poly in polys {
                if poly.len() < 3 { continue; }
                let pts: Vec<POINT> =
                    poly.iter().map(|p| POINT { x: p[0], y: p[1] }).collect();
                let piece = CreatePolygonRgn(pts.as_ptr(), pts.len() as i32, WINDING);
                if piece.is_null() { continue; }
                CombineRgn(rgn, rgn, piece, RGN_OR);
                DeleteObject(piece);
            }
            let ok = SetWindowRgn(hwnd as HWND, rgn, 1) != 0;
            if !ok { DeleteObject(rgn); }
            ok
        }
    }

    /// Whole-window opacity via `WS_EX_LAYERED` + `LWA_ALPHA`.
    ///
    /// Menus fade with this instead of transparency: the glow swapchain has no
    /// per-pixel alpha, and a colour key is filtered per pixel (GPU dithering
    /// turns a "transparent" background into ants). `LWA_ALPHA` composites the
    /// already-painted card as a whole - exactly how a native menu fades.
    /// Safe on a visible window (unlike `SetWindowRgn`).
    pub fn set_window_alpha(hwnd: isize, alpha: f32) -> bool {
        if hwnd == 0 { return false; }
        unsafe {
            let hwnd = hwnd as HWND;
            if IsWindow(hwnd) == 0 { return false; }
            let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
            let want = ex | WS_EX_LAYERED as isize;
            if want != ex {
                SetWindowLongPtrW(hwnd, GWL_EXSTYLE, want);
                SetWindowPos(hwnd, std::ptr::null_mut(), 0, 0, 0, 0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED);
            }
            let a = (alpha.clamp(0.0, 1.0) * 255.0).round() as u8;
            SetLayeredWindowAttributes(hwnd, 0, a, LWA_ALPHA) != 0
        }
    }

    /// Give a menu-card window its rounded shape. `w`/`h`/`radius` are PHYSICAL
    /// pixels of the client area.
    ///
    /// **Must be called while the window is still hidden** - see
    /// `region_viewport`. Applying it to a visible GL window makes DWM re-enter
    /// the window procedure mid-paint and kills the process silently.
    pub fn shape_window(hwnd: isize, w: i32, h: i32, radius: i32) -> bool {
        region_viewport(hwnd, &[[0, 0, w, h]], radius, &[])
    }

    /// 让系统按抗锯齿圆角裁剪窗口（`DWMWA_WINDOW_CORNER_PREFERENCE`）。
    ///
    /// `SetWindowRgn` 是逐像素硬裁剪，圆角边缘必然出锯齿——这正是用户
    /// 在 AI 面板四个角上看到的台阶。Win11 起 DWM 自己画抗锯齿圆角，
    /// 这里优先用它；Win10 没有这个属性，返回 false 由调用方退回区域裁剪。
    pub fn round_corners_dwm(hwnd: isize) -> bool {
        use windows_sys::Win32::Graphics::Dwm::{
            DwmSetWindowAttribute, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
        };
        if hwnd == 0 { return false; }
        unsafe {
            if IsWindow(hwnd as HWND) == 0 { return false; }
            let pref: i32 = DWMWCP_ROUND;
            DwmSetWindowAttribute(hwnd as HWND, DWMWA_WINDOW_CORNER_PREFERENCE as u32,
                                  &pref as *const i32 as *const _, 4) == 0
        }
    }

    /// Make `hwnd` an OWNED window of `owner`.
    ///
    /// Owned windows stay above their owner, are hidden with it and never show
    /// up in Alt-Tab - exactly the semantics of a native menu. This is also why
    /// the cards do not need `always_on_top` (which would have floated them
    /// above unrelated applications).
    pub fn set_owner(hwnd: isize, owner: isize) -> bool {
        if hwnd == 0 || owner == 0 { return false; }
        unsafe {
            if IsWindow(hwnd as HWND) == 0 { return false; }
            SetWindowLongPtrW(hwnd as HWND, GWLP_HWNDPARENT, owner);
            true
        }
    }

    /// Screen position (physical px) of a RISING left-button edge, if any.
    /// Menus poll this because a click outside every card lands in another
    /// window (or another app) and never reaches egui.
    pub fn left_click_pos() -> Option<(i32, i32)> {
        let down = pointer_down_now();
        let was = LEFT_DOWN.swap(down, Ordering::Relaxed);
        if !(down && !was) { return None; }
        cursor_screen()
    }

    /// Show or hide a window by HWND, bypassing egui.
    ///
    /// eframe only emits `ViewportCommand::Visible` when the builder value
    /// CHANGES, so a window shown or hidden from Win32 would otherwise stick.
    /// SW_SHOWNOACTIVATE never steals focus: the menu must not interrupt the
    /// gesture that opened it, nor make the shell lose pointer capture.
    pub fn show_window(hwnd: isize, shown: bool) -> bool {
        if hwnd == 0 { return false; }
        unsafe {
            if IsWindow(hwnd as HWND) == 0 { return false; }
            ShowWindow(hwnd as HWND, if shown { 4 } else { 0 });
            true
        }
    }

    pub fn set_window_title(hwnd: isize, title: &str) {
        if hwnd == 0 { return; }
        unsafe {
            let hwnd = hwnd as HWND;
            if IsWindow(hwnd) == 0 { return; }
            let wide = wide(title);
            SetWindowTextW(hwnd, wide.as_ptr());
        }
    }

    /// 窗口是否仍然存在。缓存的 HWND 可能已被销毁并被别的窗口复用，
    /// 所以每次使用前都要问一次。
    pub fn window_alive(hwnd: isize) -> bool {
        if hwnd == 0 { return false; }
        unsafe { IsWindow(hwnd as HWND) != 0 }
    }

    /// 任意窗口的外框 [x, y, w, h]（物理像素）。
    ///
    /// 与 `window_rect()` 不同：后者每次都按 PID 枚举全部顶层窗口找「根窗口」，
    /// 每帧调用是纯浪费。已经有了 HWND 的地方一律用这个。
    pub fn rect_of(hwnd: isize) -> Option<[i32; 4]> {
        if hwnd == 0 { return None; }
        unsafe {
            if IsWindow(hwnd as HWND) == 0 { return None; }
            let mut r: RECT = std::mem::zeroed();
            if GetWindowRect(hwnd as HWND, &mut r) == 0 { return None; }
            Some([r.left, r.top, r.right - r.left, r.bottom - r.top])
        }
    }

    /// 任意窗口当前是否最大化（`IsZoomed` 不需要枚举）。
    pub fn is_window_zoomed(hwnd: isize) -> bool {
        use windows_sys::Win32::UI::WindowsAndMessaging::IsZoomed;
        if hwnd == 0 { return false; }
        unsafe { IsWindow(hwnd as HWND) != 0 && IsZoomed(hwnd as HWND) != 0 }
    }

    /// 只搬窗口、不改尺寸/层级/焦点；位置没变时直接返回，不发消息。
    pub fn move_window_if_changed(hwnd: isize, x: i32, y: i32) -> bool {
        if hwnd == 0 { return false; }
        unsafe {
            if IsWindow(hwnd as HWND) == 0 { return false; }
            let mut r: RECT = std::mem::zeroed();
            if GetWindowRect(hwnd as HWND, &mut r) == 0 { return false; }
            if r.left == x && r.top == y { return false; }
            SetWindowPos(hwnd as HWND, std::ptr::null_mut(), x, y, 0, 0,
                         SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE) != 0
        }
    }

    /// 直接搬动窗口左上角（物理像素），不动尺寸、不抢焦点、不改 Z 序。
    /// 贴边浮窗靠 8ms 线程调用它跟随主窗口。
    pub fn move_window(hwnd: isize, x: i32, y: i32) {
        if hwnd == 0 { return; }
        unsafe {
            if IsWindow(hwnd as HWND) == 0 { return; }
            SetWindowPos(hwnd as HWND, std::ptr::null_mut(), x, y, 0, 0,
                         SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
        }
    }

    /// Client origin (physical screen pixels) of a window. Menus anchor to
    /// main-window client points, so every geometry conversion starts here.
    pub fn client_origin(hwnd: isize) -> Option<(i32, i32)> {
        use windows_sys::Win32::Graphics::Gdi::ClientToScreen;
        if hwnd == 0 { return None; }
        unsafe {
            if IsWindow(hwnd as HWND) == 0 { return None; }
            let mut pt = POINT { x: 0, y: 0 };
            if ClientToScreen(hwnd as HWND, &mut pt) == 0 { return None; }
            Some((pt.x, pt.y))
        }
    }

    /// Work area (desktop minus taskbar) of the monitor holding `hwnd`, in
    /// physical screen pixels as `[left, top, right, bottom]`. Passing 0 means
    /// "the root shell window".
    pub fn work_area(hwnd: isize) -> Option<[i32; 4]> {
        use windows_sys::Win32::Graphics::Gdi::{
            GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST,
        };
        let hwnd = if hwnd == 0 { root_hwnd() } else { hwnd as HWND };
        if hwnd.is_null() { return None; }
        unsafe {
            let mon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
            if mon.is_null() { return None; }
            let mut info: MONITORINFO = std::mem::zeroed();
            info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
            if GetMonitorInfoW(mon, &mut info) == 0 { return None; }
            let r = info.rcWork;
            Some([r.left, r.top, r.right, r.bottom])
        }
    }

    /// 左键是否刚刚按下（上升沿）。
    ///
    /// Immediate viewport 的菜单卡片只在自己窗口内收得到事件；点在外面
    /// （主窗口、别的程序、桌面）时根 Context 永远等不到 release，只能轮询。
    pub fn click_rising() -> bool {
        let down = pointer_down_now();
        let was = LEFT_DOWN.swap(down, Ordering::Relaxed);
        down && !was
    }

    /// 用色键让窗口背景透明（`WS_EX_LAYERED` + `LWA_COLORKEY`）。
    ///
    /// 这是 `SetWindowRgn` 的替代：改窗口形状会让 DWM 在绘制过程中同步
    /// 重入窗口过程，实测直接把 GL 上下文搞崩（进程静默退出，无 panic、
    /// 无转储）；色键只影响合成时的像素过滤，窗口形状不变，因此安全。
    /// 色键像素同时也是鼠标穿透的。
    ///
    /// `key` 是 RGB，调用方必须把窗口背景**精确**画成这个颜色。选接近
    /// 纯黑的颜色，卡片圆角的抗锯齿边缘会和它混合，看起来像一圈细阴影。
    pub fn colorkey_viewport(hwnd: isize, key: (u8, u8, u8)) -> bool {
        if hwnd == 0 { return false; }
        unsafe {
            if IsWindow(hwnd as HWND) == 0 { return false; }
            let ex = GetWindowLongPtrW(hwnd as HWND, GWL_EXSTYLE);
            let want = ex | WS_EX_LAYERED as isize;
            if want != ex {
                SetWindowLongPtrW(hwnd as HWND, GWL_EXSTYLE, want);
                // 扩展样式必须配 SWP_FRAMECHANGED 才会真正生效。
                SetWindowPos(hwnd as HWND, std::ptr::null_mut(), 0, 0, 0, 0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED);
            }
            // COLORREF 是 0x00BBGGRR，不是 0x00RRGGBB。
            let cref = (key.2 as u32) << 16 | (key.1 as u32) << 8 | key.0 as u32;
            SetLayeredWindowAttributes(hwnd as HWND, cref, 0, LWA_COLORKEY) != 0
        }
    }

    /// ALWAYS route the right-click to the shell's themed popup viewport.
    /// The old fallback switched to a native Win32 menu whenever the main
    /// window was hidden/minimised, which is exactly when the user reported
    /// the themed styling "disappearing". `App::update` keeps running while
    /// suspended (`request_repaint_after` + an explicit `request_repaint` on
    /// ContextMenu), and the tray popup is its own always-on-top OS viewport,
    /// so it is reachable regardless of the root window's visibility.
    /// Original extended style of the parked root window, bound to the exact
    /// HWND that owns it so a reused handle cannot restore another window.
    static PARKED_EXSTYLE: Mutex<ParkedWindowState> = Mutex::new(ParkedWindowState::new());

    /// 多窗口时 FindWindowW("ZenFile") 会随机拿到另一个进程的窗口，
    /// 导致 detached 窗口的拖动/缩放全作用到主窗口上。
    ///
    /// 不缓存：App 启动早期主窗口尚未创建，OnceLock 会把 16x16 的托盘
    /// 消息窗口永久锁成「根窗口」，之后所有手势都失效。每次按 pid 重新
    /// 枚举（只在本进程几十个窗口里跑，且仅手势 / 定位时调用）。
    unsafe extern "system" fn find_own_root(hwnd: HWND, lparam: LPARAM) -> i32 {
        let mut pid: u32 = 0;
        GetWindowThreadProcessId(hwnd, &mut pid);
        let st = &mut *(lparam as *mut (u32, HWND, i64));
        if pid != st.0 || IsWindowVisible(hwnd) == 0 { return 1; }
        let mut r: RECT = std::mem::zeroed();
        if GetWindowRect(hwnd, &mut r) == 0 { return 1; }
        let area = (r.right - r.left) as i64 * (r.bottom - r.top) as i64;
        // 托盘消息窗口 / tooltip 只有 16x16，绝不能当根窗口。
        if area > st.2 && (r.right - r.left) >= 200 && (r.bottom - r.top) >= 150 {
            st.2 = area;
            st.1 = hwnd;
        }
        1
    }

    /// 给窗口类设一个实色背景刷（`WM_ERASEBKGND` 的兜底颜色）。
    ///
    /// 注意这**不是**缩放黑条的解法：winit 的窗口过程没有 `WM_ERASEBKGND`
    /// 分支，系统走不到类刷上。缩放走 `crate::winresize`（帧外改尺寸）。
    pub fn set_root_background(rgb: (u8, u8, u8)) {
        unsafe {
            let hwnd = root_hwnd();
            if hwnd.is_null() { return; }
            use windows_sys::Win32::Graphics::Gdi::CreateSolidBrush;
            let color = (rgb.2 as u32) << 16 | (rgb.1 as u32) << 8 | rgb.0 as u32;
            let brush = CreateSolidBrush(color);
            if brush.is_null() { return; }
            // GCLP_HBRBACKGROUND == -10。旧刷子故意不删（窗口类可能在别处
            // 仍引用），进程退出由系统回收；这里只做少量次数的设置。
            use windows_sys::Win32::UI::WindowsAndMessaging::SetClassLongPtrW;
            SetClassLongPtrW(hwnd, -10, brush as isize);
        }
    }

    fn cached_root_matches_process(
        cached: Option<(isize, u32)>,
        window_pid: u32,
        current_pid: u32,
    ) -> bool {
        matches!(cached, Some((hwnd, owner)) if hwnd != 0 && owner == current_pid && window_pid == current_pid)
    }

    /// 根窗口句柄。缓存住：`EnumWindows` 会把全进程窗口枚举一遍，而
    /// `root_hwnd()` 在缩放、命中测试、拖动等热路径上都会被调用。缓存命中
    /// 后仍校验实际窗口 PID，避免销毁后的句柄被其他进程复用。
    fn root_hwnd() -> HWND {
        static CACHE: Mutex<Option<(isize, u32)>> = Mutex::new(None);
        unsafe {
            let current_pid = GetCurrentProcessId();
            if let Ok(mut slot) = CACHE.lock() {
                if let Some(cached) = *slot {
                    let mut window_pid = 0;
                    GetWindowThreadProcessId(cached.0 as HWND, &mut window_pid);
                    if cached_root_matches_process(Some(cached), window_pid, current_pid) {
                        return cached.0 as HWND;
                    }
                    *slot = None;
                }
            }
            let mut st: (u32, HWND, i64) =
                (current_pid, std::ptr::null_mut(), 0);
            EnumWindows(Some(find_own_root), &mut st as *mut _ as LPARAM);
            if !st.1.is_null() {
                if let Ok(mut slot) = CACHE.lock() {
                    *slot = Some((st.1 as isize, current_pid));
                }
            }
            st.1
        }
    }

    /// Close-to-tray must NOT use `ViewportCommand::Visible(false)`: winit
    /// stops emitting `RedrawRequested` for a hidden window, `App::update`
    /// halts, and the themed egui popup can never be painted - which is why
    /// earlier builds fell back to a native system menu and lost the theme.
    /// Instead keep the root window VISIBLE (so the render loop keeps running),
    /// but fully transparent and out of the taskbar / Alt-Tab. The tray popup
    /// is a separate OS viewport, so it stays visible with the full theme.
    pub fn park_shell() {
        let hwnd = root_hwnd();
        if !hwnd.is_null() { park_shell_hwnd(hwnd as isize); }
    }

    const HIDDEN_WINDOW_SUBCLASS_ID: usize = 1;

    /// Reapply the fully transparent prewarm style without changing visibility.
    /// Keeping the window visible is what lets winit continue emitting redraws.
    pub fn enforce_transparent_hwnd(hwnd: isize) -> bool {
        unsafe {
            if hwnd == 0 || IsWindow(hwnd as HWND) == 0 {
                return false;
            }
            let hwnd = hwnd as HWND;
            let current = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
            let required = WS_EX_LAYERED as isize | WS_EX_TOOLWINDOW as isize
                | WS_EX_TRANSPARENT as isize;
            let transparent = (current | required) & !(WS_EX_APPWINDOW as isize);
            if transparent != current && !set_exstyle_checked(hwnd, transparent) {
                return false;
            }
            SetLayeredWindowAttributes(hwnd, 0, 0, LWA_ALPHA) != 0
                && SetWindowPos(
                    hwnd,
                    std::ptr::null_mut(),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
                ) != 0
        }
    }

    /// Show a hot-prewarm window without claiming close-to-tray parking state.
    /// The visibility guard remains the sole owner of the original exstyle.
    pub fn show_transparent_hwnd(hwnd: isize) -> bool {
        if !enforce_transparent_hwnd(hwnd) {
            return false;
        }
        unsafe {
            let hwnd = hwnd as HWND;
            let previous = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            if IsWindowVisible(hwnd) != 0 {
                true
            } else {
                eprintln!("ZenFile: failed to show transparent hot window (previous={previous})");
                false
            }
        }
    }

    struct HiddenWindowState {
        allow_visible: AtomicBool,
        original_exstyle: isize,
    }

    static HIDDEN_WINDOW_STATES: OnceLock<Mutex<HashMap<usize, Weak<HiddenWindowState>>>> =
        OnceLock::new();

    thread_local! {
        static IN_HIDDEN_WINDOW_SUBCLASS: std::cell::Cell<bool> = const {
            std::cell::Cell::new(false)
        };
    }

    /// Win32 subclass guard that keeps a prewarmed root window visible but fully
    /// transparent until the hot-window handoff explicitly allows visibility.
    pub struct HiddenWindowGuard {
        hwnd: isize,
        _state: Arc<HiddenWindowState>,
    }

    impl HiddenWindowGuard {
        pub fn new(hwnd: isize) -> Option<Self> {
            if hwnd == 0 {
                return None;
            }
            unsafe {
                // SAFETY: `hwnd` was validated with IsWindow and belongs to the
                // UI thread that is installing the subclass.
                if IsWindow(hwnd as HWND) == 0 {
                    return None;
                }
                let original_exstyle = GetWindowLongPtrW(hwnd as HWND, GWL_EXSTYLE);
                let state = Arc::new(HiddenWindowState {
                    allow_visible: AtomicBool::new(false),
                    original_exstyle,
                });
                let states = HIDDEN_WINDOW_STATES
                    .get_or_init(|| Mutex::new(HashMap::new()));
                {
                    let mut states = states.lock().ok()?;
                    let key = hwnd as usize;
                    if states.get(&key).and_then(Weak::upgrade).is_some() {
                        return None;
                    }
                    // Destroyed windows leave a dead Weak behind. A new guard
                    // for a reused HWND must be able to replace that stale entry.
                    states.insert(key, Arc::downgrade(&state));
                }
                if SetWindowSubclass(
                    hwnd as HWND,
                    Some(hidden_window_subclass_proc),
                    HIDDEN_WINDOW_SUBCLASS_ID,
                    0,
                ) == 0
                {
                    if let Ok(mut states) = states.lock() {
                        states.remove(&(hwnd as usize));
                    }
                    return None;
                }
                if !enforce_transparent_hwnd(hwnd) {
                    let _ = RemoveWindowSubclass(
                        hwnd as HWND,
                        Some(hidden_window_subclass_proc),
                        HIDDEN_WINDOW_SUBCLASS_ID,
                    );
                    if let Ok(mut states) = states.lock() {
                        states.remove(&(hwnd as usize));
                    }
                    return None;
                }
                Some(Self { hwnd, _state: state })
            }
        }

        pub fn allow_visible(&self) {
            self._state.allow_visible.store(true, Ordering::Release);
            unsafe {
                // SAFETY: the guard owns this validated HWND and runs on its UI
                // thread. SetLayeredWindowAttributes still sees WS_EX_LAYERED
                // from the prewarm style, so alpha is restored before exstyle.
                let hwnd = self.hwnd as HWND;
                if IsWindow(hwnd) != 0
                    && (SetLayeredWindowAttributes(hwnd, 0, 255, LWA_ALPHA) == 0
                        || !set_exstyle_checked(hwnd, self._state.original_exstyle)
                        || SetWindowPos(
                            hwnd,
                            std::ptr::null_mut(),
                            0,
                            0,
                            0,
                            0,
                            SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE
                                | SWP_FRAMECHANGED,
                        ) == 0)
                {
                    eprintln!("ZenFile: failed to restore hot-window opacity");
                }
            }
        }

        /// Restore the original window procedure. Safe to call more than once;
        /// `Drop` calls it again so an early app teardown cannot leak the subclass.
        pub fn restore(&mut self) {
            if self.hwnd == 0 {
                return;
            }
            let hwnd = self.hwnd as HWND;
            unsafe {
                // SAFETY: the guard still owns the validated HWND. Keep the
                // state registered unless subclass removal actually succeeds.
                if IsWindow(hwnd) == 0 {
                    self.hwnd = 0;
                    return;
                }
                let removed = RemoveWindowSubclass(
                    hwnd,
                    Some(hidden_window_subclass_proc),
                    HIDDEN_WINDOW_SUBCLASS_ID,
                );
                if removed == 0 {
                    eprintln!("ZenFile: failed to restore hot-window wndproc");
                    return;
                }
            }
            if let Some(states) = HIDDEN_WINDOW_STATES.get() {
                if let Ok(mut states) = states.lock() {
                    states.remove(&(hwnd as usize));
                }
            }
            self.hwnd = 0;
        }
    }

    impl Drop for HiddenWindowGuard {
        fn drop(&mut self) {
            self.restore();
        }
    }

    unsafe extern "system" fn hidden_window_subclass_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
        _uidsubclass: usize,
        _dwrefdata: usize,
    ) -> LRESULT {
        if msg == WM_NCDESTROY {
            if let Some(states) = HIDDEN_WINDOW_STATES.get() {
                if let Ok(mut states) = states.lock() {
                    states.remove(&(hwnd as usize));
                }
            }
            return DefSubclassProc(hwnd, msg, wparam, lparam);
        }
        let state = HIDDEN_WINDOW_STATES
            .get()
            .and_then(|states| states.lock().ok())
            .and_then(|states| {
                states
                    .get(&(hwnd as usize))
                    .and_then(Weak::upgrade)
            });
        let allow_visible = state
            .as_ref()
            .map(|state| state.allow_visible.load(Ordering::Acquire))
            .unwrap_or(false);
        if !allow_visible
            && matches!(msg, WM_WINDOWPOSCHANGED | WM_STYLECHANGED | WM_SHOWWINDOW)
        {
            // Let Windows/winit finish the visible/style transition first, then
            // immediately make that resulting state transparent again.
            let result = DefSubclassProc(hwnd, msg, wparam, lparam);
            let reentrant = IN_HIDDEN_WINDOW_SUBCLASS.with(|active| active.replace(true));
            if !reentrant {
                // SAFETY: hwnd is the window currently receiving this subclass
                // message. SetWindowLong/SetLayered can synchronously send more
                // subclass messages; the thread-local flag suppresses recursion.
                let _ = enforce_transparent_hwnd(hwnd as isize);
            }
            IN_HIDDEN_WINDOW_SUBCLASS.with(|active| active.set(reentrant));
            return result;
        }
        DefSubclassProc(hwnd, msg, wparam, lparam)
    }

    /// Keep a hot-prewarm window hidden without making it visible even
    /// transparently. This is deliberately separate from close-to-tray parking:
    /// winit rewrites the extended style when a hidden viewport becomes visible,
    /// which is safe only after the handoff has drawn its first real frame.
    pub fn hide_shell_hwnd(hwnd: isize) -> bool {
        unsafe {
            if hwnd == 0 || IsWindow(hwnd as HWND) == 0 { return false; }
            let previous = ShowWindow(hwnd as HWND, SW_HIDE);
            if IsWindowVisible(hwnd as HWND) == 0 {
                true
            } else {
                eprintln!("ZenFile: failed to hide prewarm window (previous={previous})");
                false
            }
        }
    }

    /// Hide every top-level popup the shell root owns (Properties / transfer
    /// window / themed tray menu). Hiding an owner does not hide its owned
    /// windows, so these have to be hidden one by one before a real exit.
    ///
    /// The root itself is deliberately left alone: `SW_HIDE` on it stops winit
    /// from dispatching events, which strands the pending `Close` command and
    /// leaves a headless process behind. Callers hide the root through the
    /// viewport command instead.
    pub fn hide_shell_popups(hwnd: isize) {
        unsafe {
            if hwnd == 0 || IsWindow(hwnd as HWND) == 0 { return; }
            let root = hwnd as HWND;
            let mut st: (HWND, u32) = (root, GetCurrentProcessId());
            EnumWindows(Some(hide_owned_windows), &mut st as *mut _ as LPARAM);
        }
    }

    unsafe extern "system" fn hide_owned_windows(hwnd: HWND, lparam: LPARAM) -> i32 {
        let (root, pid) = *(lparam as *const (HWND, u32));
        if hwnd != root && GetWindow(hwnd, GW_OWNER) == root {
            let mut window_pid = 0;
            GetWindowThreadProcessId(hwnd, &mut window_pid);
            if window_pid == pid {
                ShowWindow(hwnd, SW_HIDE);
            }
        }
        1
    }

    fn set_exstyle_checked(hwnd: HWND, exstyle: isize) -> bool {
        unsafe {
            SetLastError(ERROR_SUCCESS);
            let previous = SetWindowLongPtrW(hwnd, GWL_EXSTYLE, exstyle);
            previous != 0 || GetLastError() == ERROR_SUCCESS
        }
    }

    /// Park a known root HWND. A hidden prewarm window is not visible yet, so
    /// `root_hwnd()` cannot find it; callers that know the handle pass it in.
    /// Any failed step hides the window again rather than leaving a partially
    /// initialized transparent shell on screen.
    pub fn park_shell_hwnd(hwnd: isize) -> bool {
        unsafe {
            let hwnd = hwnd as HWND;
            if hwnd.is_null() || IsWindow(hwnd) == 0 { return false; }
            let Ok(mut slot) = PARKED_EXSTYLE.lock() else { return false };
            if let Some((owner, _)) = slot.window {
                if owner != hwnd as isize {
                    return false;
                }
            }
            let current = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
            // A prewarm guard has already made the style transparent. Parking
            // must remember the pre-guard style, otherwise unparking would make
            // the real shell transparent too.
            let guard_original = HIDDEN_WINDOW_STATES
                .get()
                .and_then(|states| states.lock().ok())
                .and_then(|states| states.get(&(hwnd as usize)).and_then(Weak::upgrade))
                .map(|state| state.original_exstyle);
            let original = slot.window
                .map(|(_, exstyle)| exstyle)
                .unwrap_or_else(|| guard_original.unwrap_or(current));
            if slot.is_empty() {
                slot.remember(hwnd as isize, original);
            }
            let required = WS_EX_LAYERED as isize | WS_EX_TOOLWINDOW as isize
                | WS_EX_TRANSPARENT as isize;
            if current & required == required && current & WS_EX_APPWINDOW as isize == 0 {
                let mut key = 0;
                let mut alpha = 0;
                let mut flags = 0;
                if GetLayeredWindowAttributes(hwnd, &mut key, &mut alpha, &mut flags) != 0
                    && alpha == 0
                    && IsWindowVisible(hwnd) != 0
                {
                    return true;
                }
            }
            // winit can replace the extended style when a hidden viewport becomes
            // visible, so the parked state must be enforced again after that.
            let parked_ex = (original | required) & !(WS_EX_APPWINDOW as isize);
            if !set_exstyle_checked(hwnd, parked_ex)
                || SetLayeredWindowAttributes(hwnd, 0, 0, LWA_ALPHA) == 0
                || SetWindowPos(hwnd, std::ptr::null_mut(), 0, 0, 0, 0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED) == 0
            {
                drop(slot);
                hide_shell_hwnd(hwnd as isize);
                return false;
            }
            // Silent start creates the window hidden. Showing it while fully
            // transparent is what starts winit's redraw loop for close-to-tray.
            let previous = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            if IsWindowVisible(hwnd) != 0 {
                true
            } else {
                eprintln!("ZenFile: failed to park shell window (previous={previous})");
                drop(slot);
                hide_shell_hwnd(hwnd as isize);
                false
            }
        }
    }

    /// Bring the shell back: restore opacity, taskbar presence and focus.
    pub fn unpark_shell() {
        let hwnd = root_hwnd();
        if !hwnd.is_null() { unpark_shell_hwnd(hwnd as isize); }
    }

    pub fn unpark_shell_hwnd(hwnd: isize) -> bool {
        unsafe {
            let hwnd = hwnd as HWND;
            if hwnd.is_null() || IsWindow(hwnd) == 0 { return false; }
            let Ok(mut slot) = PARKED_EXSTYLE.lock() else { return false };
            let Some(ex) = slot.take(hwnd as isize) else {
                return IsWindowVisible(hwnd) != 0;
            };
            if SetLayeredWindowAttributes(hwnd, 0, 255, LWA_ALPHA) == 0
                || !set_exstyle_checked(hwnd, ex)
                || SetWindowPos(hwnd, std::ptr::null_mut(), 0, 0, 0, 0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_FRAMECHANGED) == 0
            {
                // Keep the original style recorded so a later tray click can
                // retry the restore from a known-good state.
                slot.remember(hwnd as isize, ex);
                drop(slot);
                hide_shell_hwnd(hwnd as isize);
                return false;
            }
            let previous = ShowWindow(hwnd, SW_RESTORE);
            if IsWindowVisible(hwnd) == 0 {
                eprintln!("ZenFile: failed to restore shell window (previous={previous})");
                slot.remember(hwnd as isize, ex);
                drop(slot);
                hide_shell_hwnd(hwnd as isize);
                return false;
            }
            drop(slot);
            if SetForegroundWindow(hwnd) == 0 {
                eprintln!("ZenFile: shell restored but could not take foreground");
            }
            true
        }
    }

    fn show_context_menu(state: &State, _hwnd: HWND) {
        let mut pt: POINT = unsafe { std::mem::zeroed() };
        if unsafe { GetCursorPos(&mut pt) } == 0 { return; }
        push_event(state, TrayEvent::ContextMenu { x: pt.x, y: pt.y });
        // The popup is an immediate egui viewport created from App::update.
        // Wake the loop so the event is consumed on THIS gesture.
        super::wake_ui();
    }

    /// Actual window logic; kept separate so the `extern "system"` callback
    /// itself performs no (possibly linted) unsafe operations.
    fn handle_message(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        unsafe {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const State;
            if ptr.is_null() {
                // Sent during CreateWindowExW, before user data is installed.
                return DefWindowProcW(hwnd, msg, wparam, lparam);
            }
            let state = &*ptr;

            if msg == WM_TRAY_MSG {
                // Legacy (version 0) notify-icon callbacks: the mouse message
                // is in the low word of lParam. All relevant ids are < 0x10000.
                let mouse = (lparam as u32) & 0xFFFF;
                match mouse {
                    WM_LBUTTONUP => {
                        // Same reason as the menu: restore directly from this
                        // thread, because a hidden root window has no UI loop.
                        show_all_windows();
                        push_event(state, TrayEvent::LeftClick);
                    }
                    WM_RBUTTONUP => show_context_menu(state, hwnd),
                    _ => {}
                }
                return 0;
            }

            // Explorer restarts recreate the taskbar; re-add our icon.
            if state.taskbar_created_msg != 0 && msg == state.taskbar_created_msg {
                // Explorer restarted: the icon handle was dropped with it, so
                // the registration has to be repeated and re-armed for the
                // exit watchdog.
                if Shell_NotifyIconW(NIM_ADD, &state.nid) != 0 {
                    if let Ok(mut live) = LIVE_ICON.lock() {
                        *live = Some((state.nid.hWnd as isize, state.nid.uID));
                    }
                }
                return 0;
            }

            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
    }

    unsafe extern "system" fn wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        handle_message(hwnd, msg, wparam, lparam)
    }

    fn tray_worker(
        ip: PathBuf,
        tip: String,
        shared: Arc<Shared>,
        ready: SyncSender<Option<u32>>,
    ) {
        unsafe {
            let hinstance = GetModuleHandleW(std::ptr::null());
            let seq = CLASS_SEQ.fetch_add(1, Ordering::Relaxed);
            let class_name = wide(&format!("ZenFileTrayWndClass_{seq}"));
            let window_name = wide("ZenFileTray");

            let wc = WNDCLASSW {
                style: 0,
                lpfnWndProc: Some(wnd_proc),
                cbClsExtra: 0,
                cbWndExtra: 0,
                hInstance: hinstance,
                hIcon: std::ptr::null_mut(),
                hCursor: std::ptr::null_mut(),
                hbrBackground: std::ptr::null_mut(),
                lpszMenuName: std::ptr::null(),
                lpszClassName: class_name.as_ptr(),
            };
            if RegisterClassW(&wc) == 0 {
                let _ = ready.send(None);
                return;
            }

            // HWND_MESSAGE parent => hidden, message-only window.
            let hwnd = CreateWindowExW(
                0,
                class_name.as_ptr(),
                window_name.as_ptr(),
                0,
                0,
                0,
                0,
                0,
                HWND_MESSAGE,
                std::ptr::null_mut(),
                hinstance,
                std::ptr::null(),
            );
            if hwnd.is_null() {
                let _ = ready.send(None);
                return;
            }

            let tbc_name = wide("TaskbarCreated");
            let taskbar_created_msg = RegisterWindowMessageW(tbc_name.as_ptr());

            let (hicon, owns_icon) = load_icon(&ip);
            let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
            nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
            nid.hWnd = hwnd;
            nid.uID = TRAY_UID;
            nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
            nid.uCallbackMessage = WM_TRAY_MSG;
            nid.hIcon = hicon;
            nid.szTip = make_tip(&tip);
            // A failed NIM_ADD is not fatal (Explorer may not be ready yet);
            // the TaskbarCreated handler re-adds the icon later. One immediate
            // retry covers the common "shell busy right after logon" case.
            for attempt in 0..2 {
                if Shell_NotifyIconW(NIM_ADD, &nid) != 0 {
                    if let Ok(mut live) = LIVE_ICON.lock() {
                        *live = Some((hwnd as isize, TRAY_UID));
                    }
                    break;
                }
                if attempt == 0 {
                    std::thread::sleep(std::time::Duration::from_millis(120));
                } else {
                    eprintln!("ZenFile: Shell_NotifyIconW(NIM_ADD) failed; icon will be retried on TaskbarCreated");
                }
            }

            let tid = GetWindowThreadProcessId(hwnd, std::ptr::null_mut());
            if tid == 0 {
                Shell_NotifyIconW(NIM_DELETE, &nid);
                if owns_icon && !hicon.is_null() {
                    DestroyIcon(hicon);
                }
                DestroyWindow(hwnd);
                let _ = ready.send(None);
                return;
            }

            let state = State {
                shared: Arc::clone(&shared),
                nid,
                taskbar_created_msg,
            };
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, &state as *const State as isize);

            // Force the thread's message queue to exist before start() returns,
            // so PostThreadMessageW from Drop/set_tooltip cannot fail with
            // "queue not created" in the window right after initialization.
            let mut dummy: MSG = std::mem::zeroed();
            let _ = PeekMessageW(&mut dummy, std::ptr::null_mut(), 0, 0, PM_NOREMOVE);

            let _ = ready.send(Some(tid));

            loop {
                let mut msg: MSG = std::mem::zeroed();
                let ret = GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0);
                if ret <= 0 {
                    // WM_QUIT (0) or an error (-1).
                    break;
                }
                if msg.message == WM_APP_QUIT {
                    break;
                }
                if msg.message == WM_APP_TOOLTIP {
                    if let Some(text) = shared
                        .pending_tooltip
                        .lock()
                        .ok()
                        .and_then(|mut g| g.take())
                    {
                        let mut n = state.nid; // NOTIFYICONDATAW is Copy
                        n.uFlags = NIF_TIP;
                        n.szTip = make_tip(&text);
                        Shell_NotifyIconW(NIM_MODIFY, &n);
                    }
                }
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }

            // Teardown: remove the icon, free owned resources and the window.
            Shell_NotifyIconW(NIM_DELETE, &state.nid);
            if let Ok(mut live) = LIVE_ICON.lock() {
                *live = None;
            }
            if owns_icon && !hicon.is_null() {
                DestroyIcon(hicon);
            }
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            DestroyWindow(hwnd);
        }
    }

    pub fn autostart_enabled() -> bool {
        let subkey = wide(RUN_KEY);
        let value = wide(RUN_VALUE);
        unsafe {
            let mut hkey: HKEY = std::ptr::null_mut();
            if RegOpenKeyExW(HKEY_CURRENT_USER, subkey.as_ptr(), 0, KEY_READ, &mut hkey)
                != ERROR_SUCCESS
            {
                return false;
            }
            // Query with a NULL data buffer: success here just means the value
            // exists, and `size` receives its byte length.
            let mut size: u32 = 0;
            let status = RegQueryValueExW(
                hkey,
                value.as_ptr(),
                std::ptr::null(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut size,
            );
            RegCloseKey(hkey);
            status == ERROR_SUCCESS
        }
    }

    pub fn set_autostart(enable: bool, exe: &Path) -> bool {
        let subkey = wide(RUN_KEY);
        let value = wide(RUN_VALUE);
        unsafe {
            let mut hkey: HKEY = std::ptr::null_mut();
            if RegOpenKeyExW(HKEY_CURRENT_USER, subkey.as_ptr(), 0, KEY_WRITE, &mut hkey)
                != ERROR_SUCCESS
            {
                return false;
            }
            let ok = if enable {
                // Quote the exe so paths containing spaces still parse.
                let cmd = format!("\"{}\" --silent", exe.to_string_lossy());
                let data = wide(&cmd); // REG_SZ: UTF-16 incl. NUL terminator
                RegSetValueExW(
                    hkey,
                    value.as_ptr(),
                    0,
                    REG_SZ,
                    data.as_ptr() as *const u8,
                    (data.len() * std::mem::size_of::<u16>()) as u32,
                ) == ERROR_SUCCESS
            } else {
                let status = RegDeleteValueW(hkey, value.as_ptr());
                // Deleting a value that is already absent achieves the goal.
                status == ERROR_SUCCESS || status == ERROR_FILE_NOT_FOUND
            };
            RegCloseKey(hkey);
            ok
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            GWLP_WNDPROC, SW_SHOW, WS_OVERLAPPEDWINDOW,
        };

        #[test]
        fn strict_single_instance_query_distinguishes_owner_from_existing_mutex() {
            let name = format!("ZenFile_StrictClaimTest_{}", std::process::id());
            assert_eq!(claim_single_instance_named(&name), Some(true));
            assert_eq!(claim_single_instance_named(&name), Some(false));
        }

        struct TestWindow {
            hwnd: HWND,
        }

        impl TestWindow {
            fn new_hidden() -> Self {
                unsafe {
                    let hinstance = GetModuleHandleW(std::ptr::null());
                    let seq = CLASS_SEQ.fetch_add(1, Ordering::Relaxed);
                    let class_name = wide(&format!(
                        "ZenFileHiddenGuardTestWndClass_{}_{seq}",
                        std::process::id(),
                    ));
                    let wc = WNDCLASSW {
                        style: 0,
                        lpfnWndProc: Some(test_wnd_proc),
                        cbClsExtra: 0,
                        cbWndExtra: 0,
                        hInstance: hinstance,
                        hIcon: std::ptr::null_mut(),
                        hCursor: std::ptr::null_mut(),
                        hbrBackground: std::ptr::null_mut(),
                        lpszMenuName: std::ptr::null(),
                        lpszClassName: class_name.as_ptr(),
                    };
                    assert_ne!(RegisterClassW(&wc), 0, "RegisterClassW failed");
                    let title = wide("ZenFileHiddenGuardTest");
                    let hwnd = CreateWindowExW(
                        WS_EX_APPWINDOW | WS_EX_LAYERED,
                        class_name.as_ptr(),
                        title.as_ptr(),
                        WS_OVERLAPPEDWINDOW,
                        0,
                        0,
                        320,
                        240,
                        std::ptr::null_mut(),
                        std::ptr::null_mut(),
                        hinstance,
                        std::ptr::null(),
                    );
                    assert!(!hwnd.is_null(), "CreateWindowExW failed");
                    assert_eq!(IsWindowVisible(hwnd), 0, "test window must start hidden");
                    Self { hwnd }
                }
            }
        }

        impl Drop for TestWindow {
            fn drop(&mut self) {
                unsafe {
                    let _ = DestroyWindow(self.hwnd);
                }
            }
        }

        unsafe extern "system" fn test_wnd_proc(
            hwnd: HWND,
            msg: u32,
            wparam: WPARAM,
            lparam: LPARAM,
        ) -> LRESULT {
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }

        fn assert_send_sync<T: Send + Sync>() {}

        #[test]
        fn hidden_window_guard_stays_visible_and_transparent_until_allowed() {
            assert_send_sync::<HiddenWindowGuard>();
            let window = TestWindow::new_hidden();
            let original = unsafe { GetWindowLongPtrW(window.hwnd, GWLP_WNDPROC) };
            let original_exstyle = unsafe { GetWindowLongPtrW(window.hwnd, GWL_EXSTYLE) };
            {
                let guard = HiddenWindowGuard::new(window.hwnd as isize)
                    .expect("hidden-window guard must install");
                unsafe {
                    ShowWindow(window.hwnd, SW_SHOW);
                }
                assert_ne!(
                    unsafe { IsWindowVisible(window.hwnd) },
                    0,
                    "the transparent prewarm window must remain visible to keep winit painting",
                );
                assert_transparent(window.hwnd);

                // winit rewrites GWL_EXSTYLE while making its viewport visible.
                // The synchronous WM_STYLECHANGED delivery must put transparency
                // back before the rewritten style can produce a black flash.
                unsafe {
                    SetWindowLongPtrW(
                        window.hwnd,
                        GWL_EXSTYLE,
                        WS_EX_APPWINDOW as isize | WS_EX_LAYERED as isize,
                    );
                }
                assert_transparent(window.hwnd);

                guard.allow_visible();
                assert_ne!(unsafe { IsWindowVisible(window.hwnd) }, 0);
                let mut alpha = 0;
                let mut key = 0;
                let mut flags = 0;
                unsafe {
                    assert_ne!(
                        GetLayeredWindowAttributes(window.hwnd, &mut key, &mut alpha, &mut flags),
                        0,
                    );
                }
                assert_eq!(alpha, 255, "allow_visible must restore full opacity");
                assert_eq!(
                    unsafe { GetWindowLongPtrW(window.hwnd, GWL_EXSTYLE) },
                    original_exstyle,
                    "allow_visible must restore the original extended style",
                );
                unsafe {
                    ShowWindow(window.hwnd, SW_HIDE);
                }
            }
            assert_eq!(
                unsafe { GetWindowLongPtrW(window.hwnd, GWLP_WNDPROC) },
                original,
                "dropping the guard must restore the original wndproc",
            );
            unsafe {
                ShowWindow(window.hwnd, SW_SHOW);
            }
            assert_ne!(unsafe { IsWindowVisible(window.hwnd) }, 0);
        }

        fn assert_transparent(hwnd: HWND) {
            let exstyle = unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) };
            let required = WS_EX_LAYERED as isize | WS_EX_TOOLWINDOW as isize | WS_EX_TRANSPARENT as isize;
            assert_eq!(exstyle & required, required, "transparent prewarm styles missing: {exstyle:#x}");
            assert_eq!(exstyle & WS_EX_APPWINDOW as isize, 0, "prewarm must not appear in the taskbar");
            let mut alpha = u8::MAX;
            let mut key = 0;
            let mut flags = 0;
            unsafe {
                assert_ne!(GetLayeredWindowAttributes(hwnd, &mut key, &mut alpha, &mut flags), 0);
            }
            assert_eq!(alpha, 0, "prewarm must be fully transparent");
        }

        #[test]
        fn hidden_window_guard_restore_is_idempotent() {
            let window = TestWindow::new_hidden();
            let original = unsafe { GetWindowLongPtrW(window.hwnd, GWLP_WNDPROC) };
            let mut guard = HiddenWindowGuard::new(window.hwnd as isize)
                .expect("hidden-window guard must install");
            guard.restore();
            guard.restore();
            drop(guard);
            assert_eq!(
                unsafe { GetWindowLongPtrW(window.hwnd, GWLP_WNDPROC) },
                original,
            );
        }

        static PARKING_TEST_LOCK: Mutex<()> = Mutex::new(());

        #[test]
        fn root_cache_rejects_a_handle_reused_by_another_process() {
            let current_pid = 1234;
            assert!(cached_root_matches_process(Some((0x10, current_pid)), current_pid, current_pid));
            assert!(!cached_root_matches_process(Some((0x10, current_pid)), 5678, current_pid));
            assert!(!cached_root_matches_process(Some((0x10, 5678)), current_pid, current_pid));
            assert!(!cached_root_matches_process(Some((0x10, current_pid)), 0, current_pid));
            assert!(!cached_root_matches_process(None, current_pid, current_pid));
        }

        #[test]
        fn unpark_mismatched_hwnd_keeps_the_original_window_parked() {
            let _parking = PARKING_TEST_LOCK.lock().unwrap();
            PARKED_EXSTYLE.lock().unwrap().clear();
            let owner = TestWindow::new_hidden();
            let other = TestWindow::new_hidden();
            let original = unsafe { GetWindowLongPtrW(owner.hwnd, GWL_EXSTYLE) };

            assert!(park_shell_hwnd(owner.hwnd as isize));
            assert!(!unpark_shell_hwnd(other.hwnd as isize));
            assert_eq!(PARKED_EXSTYLE.lock().unwrap().window, Some((owner.hwnd as isize, original)));
            assert_transparent(owner.hwnd);
            assert!(unpark_shell_hwnd(owner.hwnd as isize));
            assert!(PARKED_EXSTYLE.lock().unwrap().is_empty());
            assert_eq!(unsafe { GetWindowLongPtrW(owner.hwnd, GWL_EXSTYLE) }, original);
        }

        #[test]
        fn hot_handoff_does_not_consume_close_to_tray_parking_state() {
            let _parking = PARKING_TEST_LOCK.lock().unwrap();
            PARKED_EXSTYLE.lock().unwrap().clear();
            let window = TestWindow::new_hidden();
            let original_exstyle = unsafe { GetWindowLongPtrW(window.hwnd, GWL_EXSTYLE) };
            let guard = HiddenWindowGuard::new(window.hwnd as isize)
                .expect("hidden-window guard must install");

            // This is the hot-prewarm path under test. It must show the guarded
            // window transparently without claiming close-to-tray's global slot.
            assert!(show_transparent_hwnd(window.hwnd as isize));
            assert!(
                PARKED_EXSTYLE.lock().unwrap().is_empty(),
                "hot prewarm must not occupy close-to-tray parking state",
            );
            assert_transparent(window.hwnd);

            guard.allow_visible();
            let mut alpha = 0;
            let mut key = 0;
            let mut flags = 0;
            unsafe {
                assert_ne!(
                    GetLayeredWindowAttributes(window.hwnd, &mut key, &mut alpha, &mut flags),
                    0,
                );
            }
            assert_eq!(alpha, 255, "hot handoff must restore full opacity");
            assert_eq!(
                unsafe { GetWindowLongPtrW(window.hwnd, GWL_EXSTYLE) },
                original_exstyle,
                "hot handoff must leave the original extended style intact",
            );
            assert!(PARKED_EXSTYLE.lock().unwrap().is_empty());

            // Close-to-tray must still be able to park and restore this window
            // after the hot path has handed it off.
            assert!(park_shell_hwnd(window.hwnd as isize));
            assert_transparent(window.hwnd);
            assert!(unpark_shell_hwnd(window.hwnd as isize));
            assert!(PARKED_EXSTYLE.lock().unwrap().is_empty());
            assert_eq!(
                unsafe { GetWindowLongPtrW(window.hwnd, GWL_EXSTYLE) },
                original_exstyle,
            );
            alpha = 0;
            unsafe {
                assert_ne!(
                    GetLayeredWindowAttributes(window.hwnd, &mut key, &mut alpha, &mut flags),
                    0,
                );
            }
            assert_eq!(alpha, 255, "close-to-tray unpark must restore opacity");
            PARKED_EXSTYLE.lock().unwrap().clear();
        }

        #[test]
        fn missing_guard_state_keeps_the_prewarm_window_transparent() {
            let window = TestWindow::new_hidden();
            let guard = HiddenWindowGuard::new(window.hwnd as isize)
                .expect("hidden-window guard must install");
            HIDDEN_WINDOW_STATES.get().unwrap().lock().unwrap().remove(&(window.hwnd as usize));
            unsafe { ShowWindow(window.hwnd, SW_SHOW); }
            assert_ne!(
                unsafe { IsWindowVisible(window.hwnd) },
                0,
                "even missing state must not stop the visible transparent redraw loop",
            );
            assert_transparent(window.hwnd);
            drop(guard);
        }

        #[test]
        fn destroying_hidden_window_cleans_up_guard_state() {
            let window = TestWindow::new_hidden();
            let guard = HiddenWindowGuard::new(window.hwnd as isize)
                .expect("hidden-window guard must install");
            let key = window.hwnd as usize;
            assert!(HIDDEN_WINDOW_STATES.get().unwrap().lock().unwrap().contains_key(&key));
            unsafe { DestroyWindow(window.hwnd); }
            assert!(
                !HIDDEN_WINDOW_STATES.get().unwrap().lock().unwrap().contains_key(&key),
                "WM_NCDESTROY must remove the dead HWND entry",
            );
            drop(guard);
        }

        #[test]
        fn new_guard_replaces_an_expired_state_entry() {
            let window = TestWindow::new_hidden();
            HIDDEN_WINDOW_STATES
                .get_or_init(|| Mutex::new(HashMap::new()))
                .lock()
                .unwrap()
                .insert(
                window.hwnd as usize,
                Arc::downgrade(&Arc::new(HiddenWindowState {
                    allow_visible: AtomicBool::new(false),
                    original_exstyle: WS_EX_APPWINDOW as isize | WS_EX_LAYERED as isize,
                })),
            );
            let replacement = HiddenWindowGuard::new(window.hwnd as isize)
                .expect("an expired Weak must not permanently block guard installation");
            unsafe { ShowWindow(window.hwnd, SW_SHOW); }
            assert_ne!(unsafe { IsWindowVisible(window.hwnd) }, 0);
            assert_transparent(window.hwnd);
            drop(replacement);
        }

        #[test]
        fn failed_unpark_keeps_original_style_for_retry_and_stays_hidden() {
            let _parking = PARKING_TEST_LOCK.lock().unwrap();
            PARKED_EXSTYLE.lock().unwrap().clear();
            let window = TestWindow::new_hidden();
            assert!(park_shell_hwnd(window.hwnd as isize));
            assert_ne!(unsafe { IsWindowVisible(window.hwnd) }, 0);

            // Force the first restore step to fail after the parked style has
            // been recorded. A correct implementation must keep that record.
            unsafe {
                let exstyle = GetWindowLongPtrW(window.hwnd, GWL_EXSTYLE);
                SetWindowLongPtrW(
                    window.hwnd,
                    GWL_EXSTYLE,
                    exstyle & !(WS_EX_LAYERED as isize),
                );
            }
            assert!(!unpark_shell_hwnd(window.hwnd as isize));
            assert_eq!(unsafe { IsWindowVisible(window.hwnd) }, 0);

            let retained = !PARKED_EXSTYLE.lock().unwrap().is_empty();
            if retained {
                assert!(park_shell_hwnd(window.hwnd as isize));
                assert!(unpark_shell_hwnd(window.hwnd as isize));
                assert!(PARKED_EXSTYLE.lock().unwrap().is_empty());
            }
            PARKED_EXSTYLE.lock().unwrap().clear();
            assert!(
                retained,
                "failed unpark must retain the original style for a later retry",
            );
        }
    }
}

#[cfg(not(windows))]
mod platform {
    use super::{Shared, TrayEvent};
    use std::collections::VecDeque;
    use std::path::Path;
    use std::sync::{Arc, Mutex};

    pub struct Tray {
        _shared: Arc<Shared>,
    }

    impl Tray {
        pub fn start(_icon_path: &Path, _tooltip: &str) -> Tray {
            Tray {
                _shared: Arc::new(Shared {
                    events: Mutex::new(VecDeque::new()),
                    pending_tooltip: Mutex::new(None),
                }),
            }
        }

        pub fn poll(&self) -> Option<TrayEvent> {
            None
        }

        pub fn set_tooltip(&self, _text: &str) {}
    }

    pub fn autostart_enabled() -> bool {
        false
    }

    pub fn set_autostart(_enable: bool, _exe: &Path) -> bool {
        false
    }

    pub fn claim_single_instance() -> bool {
        true
    }

    pub fn try_claim_single_instance() -> Option<bool> {
        Some(true)
    }

    pub fn activate_existing() {}
    pub fn try_activate_existing() -> bool { false }
    pub fn activate_hwnd(_: isize) -> bool { false }
    pub fn cascade_pos() -> Option<(f32, f32)> { None }
    pub fn send_path_to_existing(_path: &Path) {}

    pub fn show_all_windows() -> usize {
        0
    }

    pub fn park_shell() {}

    pub fn park_shell_hwnd(_: isize) -> bool { true }

    pub fn enforce_transparent_hwnd(_: isize) -> bool { true }

    pub fn show_transparent_hwnd(_: isize) -> bool { true }

    pub fn hide_shell_hwnd(_: isize) -> bool { true }

    pub fn hide_shell_popups(_: isize) {}

    pub fn remove_icon_now() {}

    pub struct HiddenWindowGuard;

    impl HiddenWindowGuard {
        pub fn new(_: isize) -> Option<Self> { Some(Self) }
        pub fn allow_visible(&self) {}
        pub fn restore(&mut self) {}
    }

    pub fn unpark_shell() {}

    pub fn unpark_shell_hwnd(_: isize) -> bool { true }

    pub fn set_menu_theme(_dark: bool) {}

    pub fn reset_click_state() {}

    pub fn left_click_outside(_rect: [i32; 4]) -> bool {
        false
    }

    pub fn popup_click_row(_rect: [i32; 4], _ppp: f32) -> Option<usize> {
        None
    }

    pub fn pointer_down_now() -> bool {
        false
    }

    pub fn cursor_screen() -> Option<(i32, i32)> {
        None
    }

    pub fn round_viewport(_: &str, _: i32, _: i32, _: i32) -> bool {
        false
    }

    pub fn colorkey_viewport(_: isize, _: (u8, u8, u8)) -> bool {
        false
    }

    pub fn region_viewport(_: isize, _: &[[i32; 4]], _: i32, _: &[Vec<[i32; 2]>]) -> bool {
        false
    }

    /// 左键是否刚刚按下（上升沿）。桩实现恒 false。
    pub fn click_rising() -> bool { false }

    pub fn set_window_alpha(_: isize, _: f32) -> bool { false }
    pub fn shape_window(_: isize, _: i32, _: i32, _: i32) -> bool { false }
    pub fn set_owner(_: isize, _: isize) -> bool { false }
    pub fn left_click_pos() -> Option<(i32, i32)> { None }
    pub fn show_window(_: isize, _: bool) -> bool { false }

    pub fn set_window_title(_: isize, _: &str) {}
    pub fn window_alive(_: isize) -> bool { false }
    pub fn round_corners_dwm(_: isize) -> bool { false }
    pub fn rect_of(_: isize) -> Option<[i32; 4]> { None }
    pub fn is_window_zoomed(_: isize) -> bool { false }
    pub fn move_window_if_changed(_: isize, _: i32, _: i32) -> bool { false }
    pub fn move_window(_: isize, _: i32, _: i32) {}
    pub fn client_origin(_: isize) -> Option<(i32, i32)> { None }
    pub fn work_area(_: isize) -> Option<[i32; 4]> { None }

    pub fn is_foreground() -> bool { true }

    pub fn focus_root() {}

    pub fn window_rect() -> Option<[i32; 4]> {
        None
    }

    pub fn normal_window_rect() -> Option<[i32; 4]> { None }
    pub fn is_zoomed() -> bool { false }
    pub fn restore_at(_: i32, _: i32, _: i32, _: i32) -> bool { false }
    pub fn pointer_over_root() -> bool { false }
    pub fn root_client_rect() -> Option<[i32; 4]> { None }

    pub fn set_window_rect(_: i32, _: i32, _: i32, _: i32) {}
}

// Public tray facade consumed by ui.rs / app.rs / main.rs. Some entries (e.g.
// `pointer_down_now`, `round_viewport`) are only called from the themed popup
// code, so a `cargo check` of this crate in isolation may not see them used.
#[allow(unused_imports)]
pub use platform::{
    activate_existing, try_activate_existing, activate_hwnd, autostart_enabled, cascade_pos,
    claim_single_instance, try_claim_single_instance, client_origin,
    click_rising, colorkey_viewport,
    cursor_screen,
    left_click_outside,
    send_path_to_existing,
    park_shell, pointer_down_now, popup_click_row, region_viewport, reset_click_state,
    round_viewport,
    set_autostart, set_menu_theme, set_owner, set_window_alpha, set_window_rect, shape_window,
    show_window, set_window_title, left_click_pos, move_window, move_window_if_changed,
    set_root_background,
    set_window_rect_async,
    window_alive, rect_of, is_window_zoomed, round_corners_dwm,
    show_all_windows, unpark_shell, park_shell_hwnd, enforce_transparent_hwnd,
    show_transparent_hwnd, hide_shell_hwnd, hide_shell_popups, remove_icon_now, unpark_shell_hwnd, HiddenWindowGuard,
    focus_root, is_foreground, is_zoomed, normal_window_rect, pointer_over_root,
    restore_at, window_rect, work_area, Tray,
};

#[cfg(test)]
mod parking_state_tests {
    use super::ParkedWindowState;

    #[test]
    fn remember_and_take_restore_only_the_owning_hwnd() {
        let mut state = ParkedWindowState::default();
        state.remember(0x10, 0x100);
        assert_eq!(state.take(0x20), None);
        assert_eq!(state.window, Some((0x10, 0x100)));
        assert_eq!(state.take(0x10), Some(0x100));
        assert!(state.is_empty());
        assert_eq!(state.take(0x10), None);
    }

    #[test]
    fn remembering_another_window_replaces_the_previous_record() {
        let mut state = ParkedWindowState::default();
        state.remember(0x10, 0x100);
        state.remember(0x20, 0x200);
        assert_eq!(state.take(0x10), None);
        assert_eq!(state.take(0x20), Some(0x200));
        state.remember(0x30, 0x300);
        state.clear();
        assert!(state.is_empty());
    }
}

#[cfg(test)]
mod foreground_tests {
    use super::activate_hwnd;

    #[test]
    fn null_window_is_never_activated() {
        assert!(!activate_hwnd(0));
    }
}

#[cfg(test)]
mod cascade_tests {
    use super::cascade_place;

    const WORK: Option<(f32, f32, f32, f32)> = Some((0.0, 0.0, 1920.0, 1040.0));

    #[test]
    fn steps_down_right_per_open_window() {
        assert_eq!(cascade_place((100.0, 100.0), 1, (1200.0, 820.0), WORK), (132.0, 132.0));
        assert_eq!(cascade_place((100.0, 100.0), 3, (1200.0, 820.0), WORK), (196.0, 196.0));
    }

    #[test]
    fn clamps_into_work_area_near_bottom_right() {
        // 基准贴着屏幕右下 + 偏移会把整窗推出工作区，必须压回来。
        let (x, y) = cascade_place((1500.0, 900.0), 4, (1200.0, 820.0), WORK);
        assert_eq!((x, y), (720.0, 220.0));
    }

    #[test]
    fn reverses_offset_at_bottom_right_to_avoid_overlap() {
        assert_eq!(cascade_place((720.0, 220.0), 1, (1200.0, 820.0), WORK), (688.0, 188.0));
        assert_eq!(cascade_place((100.0, 219.0), 1, (1200.0, 820.0), WORK), (132.0, 187.0));
    }

    #[test]
    fn falls_back_to_origin_when_window_larger_than_work_area() {
        let (x, y) = cascade_place((50.0, 50.0), 1, (4000.0, 3000.0), WORK);
        assert_eq!((x, y), (0.0, 0.0));
    }

    #[test]
    fn unknown_work_area_keeps_raw_cascade() {
        assert_eq!(cascade_place((10.0, 20.0), 2, (800.0, 600.0), None), (74.0, 84.0));
    }
}
