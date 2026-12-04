//! Windows 单实例、窗口定位/几何、DWM 圆角与本机 IPC 帮手。
//!
//! 托盘图标与系统托盘菜单已移除：进程常驻后台，关闭窗口只隐藏，再次启动
//! 由新进程通过注册消息唤醒已有窗口。所有 Win32 调用放在 `#[cfg(windows)]`
//! 下，并为其他平台提供签名一致的空实现。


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
    use std::collections::HashMap;
    use std::path::Path;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex, OnceLock, Weak};
    use windows_sys::Win32::Foundation::{
        CloseHandle, GetLastError, SetLastError, ERROR_ALREADY_EXISTS, ERROR_FILE_NOT_FOUND,
        ERROR_SUCCESS, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM,
    };
    // SetWindowRgn lives in Graphics::Gdi in windows-sys 0.59 (linked to
    // user32.dll), not in UI::WindowsAndMessaging.
    use windows_sys::Win32::Graphics::Gdi::{
        BitBlt, ClientToScreen, CombineRgn, CreateCompatibleDC, CreateDIBSection,
        CreatePolygonRgn, CreateRectRgn, CreateRoundRectRgn, DeleteDC, DeleteObject, GetDC,
        ReleaseDC, SelectObject, SetWindowRgn, BITMAPINFO, BITMAPINFOHEADER, BI_RGB,
        DIB_RGB_COLORS, HRGN, RGN_OR, SRCCOPY, WINDING,
    };
    use windows_sys::Win32::System::LibraryLoader::{
        GetModuleHandleW, GetProcAddress,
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
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetCursorPos, GetForegroundWindow,
        GetWindow, GetWindowLongPtrW,
        GetWindowRect, GetWindowThreadProcessId,
        IsWindowVisible,
        PostMessageW, RegisterWindowMessageW,
        SetForegroundWindow, SetLayeredWindowAttributes, SetWindowLongPtrW, SetWindowPos,
        ShowWindow, IsWindow, GetClientRect,
        BringWindowToTop, IsIconic,
        GWL_EXSTYLE, GW_OWNER,
        LWA_ALPHA,
        SWP_FRAMECHANGED, SWP_NOACTIVATE,
        SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER,
        SW_HIDE, SW_RESTORE, SW_SHOW, SW_SHOWNOACTIVATE,
        WM_NCDESTROY, WM_SHOWWINDOW, WM_STYLECHANGED,
        WM_WINDOWPOSCHANGED, WS_EX_APPWINDOW, WS_EX_LAYERED, WS_EX_TOOLWINDOW,
        WS_EX_TRANSPARENT,
    };

    const RUN_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
    const RUN_VALUE: &str = crate::edition::RUN_VALUE;
    const MUTEX_NAME: &str = crate::edition::SINGLE_INSTANCE_MUTEX;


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

    unsafe fn is_own_window(hwnd: HWND, title: &str) -> bool {
        let mut pid: u32 = 0;
        GetWindowThreadProcessId(hwnd, &mut pid);
        pid == GetCurrentProcessId() && window_text_nonblocking(hwnd) == title
    }

    pub fn is_elevated() -> bool {
        unsafe { windows_sys::Win32::UI::Shell::IsUserAnAdmin() != 0 }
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

    /// 主窗口句柄：按「ZenFile」「ZenFile — <位置>」的标题枚举顶层窗口。
    /// 不能用 `FindWindowW(PRODUCT)` 精确匹配：主窗口标题带位置后缀，
    /// 第二次启动正是靠这个句柄把已经在后台待机的进程叫醒。
    fn find_shell_hwnd() -> HWND {
        unsafe extern "system" fn pick(hwnd: HWND, lparam: LPARAM) -> i32 {
            let title = window_text_nonblocking(hwnd);
            if crate::edition::owns_title(&title) {
                *(lparam as *mut HWND) = hwnd;
                return 0;
            }
            1
        }
        let mut found: HWND = std::ptr::null_mut();
        unsafe { EnumWindows(Some(pick), &mut found as *mut HWND as LPARAM); }
        found
    }

    /// 把回收站等虚拟路径投送给已经运行的主实例（复用标签投送 IPC）。
    pub fn send_path_to_existing(path: &Path) {
        let hwnd = find_shell_hwnd();
        if hwnd.is_null() { return; }
        unsafe {
            let mut pid: u32 = 0;
            GetWindowThreadProcessId(hwnd, &mut pid);
            if pid != 0 { crate::app::ipc_send_tab(pid, path); }
        }
    }

    /// 把已经在后台常驻的主窗口提到前台：进程活着就复用它，不再开第二个窗口。
    pub fn activate_existing() {
        let hwnd = find_shell_hwnd();
        if hwnd.is_null() { return; }
        unsafe {
            ShowWindow(hwnd, 9); // SW_RESTORE
            SetForegroundWindow(hwnd);
        }
    }

    /// 常驻进程被再次启动时，除了把窗口提到前台，还要把「显示自己」这条
    /// 注册消息送进已有窗口：它这会儿正以 SW_HIDE 状态待机，winit 不会
    /// 自发重绘，只有收到消息才会取消挂起状态并重新出帧。
    pub fn wake_existing() -> bool {
        let hwnd = find_shell_hwnd();
        if hwnd.is_null() { return false; }
        let msg = show_all_msg();
        if msg == 0 { return false; }
        unsafe { PostMessageW(hwnd, msg, 0, 0) != 0 }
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
            // 只数真正的 shell 窗口：菜单弹窗叫「ZenFile 菜单」，不算。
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


    /// Ensure winit's root window really has focus before a native
    /// move/resize command is issued. egui-winit silently drops
    /// `StartDrag` when `window.has_focus()` is false (an always-on-top
    /// popup had previously stolen the foreground), which made the shell
    /// impossible to drag.
    /// 前台窗口是否属于本进程。后台窗口不需要按帧重绘。
    /// 用 pid 判定而不是比较 root_hwnd：immediate viewport（菜单弹层、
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

    /// Is the root window maximised right now (Win32 truth, not egui state)?
    pub fn is_zoomed() -> bool {
        use windows_sys::Win32::UI::WindowsAndMessaging::IsZoomed;
        unsafe {
            let hwnd = root_hwnd();
            if hwnd.is_null() { return false; }
            IsZoomed(hwnd) != 0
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

    /// 跨进程「把所有 ZenFile 窗口拿出来」广播。状态只属于一个进程，
    /// 但窗口可能分布在多个进程（分离标签、热备接管后的窗口），所以用系统
    /// 注册消息让每个窗口所属进程自己取消停泊并显示自己。
    pub fn show_all_msg() -> u32 {
        static ID: OnceLock<u32> = OnceLock::new();
        *ID.get_or_init(|| unsafe {
            RegisterWindowMessageW(wide("ZenFileShowAllWindows").as_ptr())
        })
    }

    static SHOW_ALL_REQUESTED: AtomicBool = AtomicBool::new(false);

    pub fn request_show_all() {
        SHOW_ALL_REQUESTED.store(true, Ordering::SeqCst);
        super::wake_ui();
    }

    pub fn take_show_all_request() -> bool {
        SHOW_ALL_REQUESTED.swap(false, Ordering::SeqCst)
    }


    /// Physical left-button state, polled by the themed tray menu. Only the
    /// LEFT button is tracked: the right button re-opens the menu and must not
    /// dismiss it on the same gesture.
    static LEFT_DOWN: AtomicBool = AtomicBool::new(false);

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

    /// 本进程内标题为 `title` 的顶层窗口的真实客户区尺寸（物理像素），
    /// 优先取可见的那个。菜单窗口会在显示过程中被 eframe 改尺寸，区域必须
    /// 跟着真实尺寸走，否则比区域高的那几行会露出未裁的方形底色。
    pub fn viewport_client_size(title: &str) -> Option<[i32; 2]> {
        struct Dump {
            title: String,
            best: Option<([i32; 2], bool)>,
        }
        unsafe extern "system" fn collect(hwnd: HWND, lparam: LPARAM) -> i32 {
            let st = &mut *(lparam as *mut Dump);
            if !is_own_window(hwnd, &st.title) {
                return 1;
            }
            let mut rc: RECT = std::mem::zeroed();
            if GetClientRect(hwnd, &mut rc) == 0 {
                return 1;
            }
            let size = [rc.right - rc.left, rc.bottom - rc.top];
            if size[0] <= 2 || size[1] <= 2 {
                return 1;
            }
            let vis = IsWindowVisible(hwnd) != 0;
            st.best = match st.best {
                None => Some((size, vis)),
                Some((old, was_vis)) => {
                    if vis && !was_vis { Some((size, true)) } else { Some((old, was_vis)) }
                }
            };
            1
        }
        let mut st = Dump { title: title.to_string(), best: None };
        unsafe {
            EnumWindows(Some(collect), &mut st as *mut Dump as LPARAM);
        }
        st.best.map(|(size, _)| size)
    }

    /// 抓取本进程内标题为 `title` 的窗口**客户区背后**的屏幕像素，返回
    /// `([x, y, w, h], RGBA)`，坐标为物理像素、逐行自顶向下。
    ///
    /// 调用时该窗口必须处于**隐藏**状态，否则抓到的就是它自己。用途：
    /// Win10 的 glow 交换链没有逐像素 alpha，`SetWindowRgn` 只能裁出像素级
    /// 锯齿的硬边圆角；把真实背景先画进弹层窗口、再让卡片自绘的圆角抗锯齿
    /// 边叠在它上面，肉眼与真透明一致。
    pub fn capture_client_rgba(title: &str) -> Option<([i32; 4], Vec<u8>)> {
        struct Grab {
            title: String,
            best: Option<([i32; 4], bool)>,
        }
        unsafe extern "system" fn pick(hwnd: HWND, lparam: LPARAM) -> i32 {
            let st = &mut *(lparam as *mut Grab);
            if !is_own_window(hwnd, &st.title) {
                return 1;
            }
            let mut rc: RECT = std::mem::zeroed();
            if GetClientRect(hwnd, &mut rc) == 0 {
                return 1;
            }
            let mut pt = POINT { x: 0, y: 0 };
            if ClientToScreen(hwnd, &mut pt) == 0 {
                return 1;
            }
            let rect = [pt.x, pt.y, rc.right - rc.left, rc.bottom - rc.top];
            if rect[2] <= 2 || rect[3] <= 2 {
                return 1;
            }
            let vis = IsWindowVisible(hwnd) != 0;
            st.best = match st.best {
                None => Some((rect, vis)),
                Some((old, was_vis)) => {
                    if vis && !was_vis { Some((rect, true)) } else { Some((old, was_vis)) }
                }
            };
            1
        }
        let mut st = Grab { title: title.to_string(), best: None };
        unsafe {
            // 与 `region_viewport` 同理：同名窗口可能不止一个（隐藏预热窗 +
            // 显示中的窗），优先取可见的那个。
            EnumWindows(Some(pick), &mut st as *mut Grab as LPARAM);
        }
        let (rect, _) = st.best?;
        let (x0, y0, w, h) = (rect[0], rect[1], rect[2], rect[3]);
        unsafe {
            let screen = GetDC(std::ptr::null_mut());
            if screen.is_null() {
                return None;
            }
            let mem = CreateCompatibleDC(screen);
            if mem.is_null() {
                ReleaseDC(std::ptr::null_mut(), screen);
                return None;
            }
            let mut bi: BITMAPINFO = std::mem::zeroed();
            bi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
            bi.bmiHeader.biWidth = w;
            // 负高度 = 自顶向下的行序，省掉一次整图翻转。
            bi.bmiHeader.biHeight = -h;
            bi.bmiHeader.biPlanes = 1;
            bi.bmiHeader.biBitCount = 32;
            bi.bmiHeader.biCompression = BI_RGB;
            let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
            let dib = CreateDIBSection(mem, &bi, DIB_RGB_COLORS, &mut bits,
                std::ptr::null_mut(), 0);
            if dib.is_null() || bits.is_null() {
                if !dib.is_null() {
                    DeleteObject(dib as *mut std::ffi::c_void);
                }
                DeleteDC(mem);
                ReleaseDC(std::ptr::null_mut(), screen);
                return None;
            }
            let old = SelectObject(mem, dib as *mut std::ffi::c_void);
            let ok = BitBlt(mem, 0, 0, w, h, screen, x0, y0, SRCCOPY);
            SelectObject(mem, old);
            let mut out = Vec::new();
            if ok != 0 {
                let len = (w as usize) * (h as usize) * 4;
                let src = std::slice::from_raw_parts(bits as *const u8, len);
                out.resize(len, 255);
                for i in 0..(w as usize * h as usize) {
                    // DIB 是 BGRA，egui 要 RGBA；alpha 由屏幕抓图给出，恒 255。
                    out[i * 4] = src[i * 4 + 2];
                    out[i * 4 + 1] = src[i * 4 + 1];
                    out[i * 4 + 2] = src[i * 4];
                }
            }
            DeleteObject(dib as *mut std::ffi::c_void);
            DeleteDC(mem);
            ReleaseDC(std::ptr::null_mut(), screen);
            if ok == 0 {
                return None;
            }
            Some((rect, out))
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

    /// 多窗口时 FindWindowW("ZenFile") 会随机拿到另一个进程的窗口，
    /// 导致 detached 窗口的拖动/缩放全作用到主窗口上。
    ///
    /// 不缓存：App 启动早期主窗口尚未创建，OnceLock 会把 16x16 的辅助
    /// 消息窗口锁成「根窗口」，之后所有手势都失效。每次按 pid 重新
    /// 枚举（只在本进程几十个窗口里跑，且仅手势 / 定位时调用）。

unsafe extern "system" fn find_own_root(hwnd: HWND, lparam: LPARAM) -> i32 {
        let mut pid: u32 = 0;
        GetWindowThreadProcessId(hwnd, &mut pid);
        let st = &mut *(lparam as *mut (u32, HWND, i64));
        if pid != st.0 || IsWindowVisible(hwnd) == 0 { return 1; }
        let mut r: RECT = std::mem::zeroed();
        if GetWindowRect(hwnd, &mut r) == 0 { return 1; }
        let area = (r.right - r.left) as i64 * (r.bottom - r.top) as i64;
        // 辅助消息窗 / tooltip 只有 16x16，绝不能当根窗口。
        if area > st.2 && (r.right - r.left) >= 200 && (r.bottom - r.top) >= 150 {
            st.2 = area;
            st.1 = hwnd;
        }
        1
    }

    /// 给窗口类设一个实色背景刷（`WM_ERASEBKGND` 的兜底颜色）。
    ///
    /// 注意这**不是**缩放黑条的解法：winit 的窗口过程没有 `WM_ERASEBKGND`
    /// 分支，系统走不到类刷上。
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
            let _previous = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            if IsWindowVisible(hwnd) != 0 {
                true
            } else {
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
                let _ = IsWindow(hwnd) != 0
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
                        ) == 0);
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
            let _previous = ShowWindow(hwnd as HWND, SW_HIDE);
            if IsWindowVisible(hwnd as HWND) == 0 {
                true
            } else {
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
        use std::sync::atomic::AtomicU32;
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DefWindowProcW, DestroyWindow, RegisterClassW, GWLP_WNDPROC, SW_SHOW,
            WNDCLASSW, WS_OVERLAPPEDWINDOW,
        };

        static CLASS_SEQ: AtomicU32 = AtomicU32::new(0);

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
                        windows_sys::Win32::UI::WindowsAndMessaging::GetLayeredWindowAttributes(
            window.hwnd, &mut key, &mut alpha, &mut flags),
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
                assert_ne!(
        windows_sys::Win32::UI::WindowsAndMessaging::GetLayeredWindowAttributes(
            hwnd, &mut key, &mut alpha, &mut flags
        ),
        0
    );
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

    }
}

#[cfg(not(windows))]
mod platform {
    use std::path::Path;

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
    pub fn wake_existing() -> bool { false }
    pub fn activate_hwnd(_: isize) -> bool { false }
    pub fn cascade_pos() -> Option<(f32, f32)> { None }
    pub fn send_path_to_existing(_path: &Path) {}

    pub fn show_all_msg() -> u32 { 0 }

    pub fn request_show_all() {}

    pub fn take_show_all_request() -> bool { false }

    pub fn enforce_transparent_hwnd(_: isize) -> bool { true }

    pub fn show_transparent_hwnd(_: isize) -> bool { true }

    pub fn hide_shell_hwnd(_: isize) -> bool { true }

    pub fn hide_shell_popups(_: isize) {}

    pub struct HiddenWindowGuard;

    impl HiddenWindowGuard {
        pub fn new(_: isize) -> Option<Self> { Some(Self) }
        pub fn allow_visible(&self) {}
        pub fn restore(&mut self) {}
    }

    pub fn is_elevated() -> bool { false }

    pub fn pointer_down_now() -> bool {
        false
    }

    pub fn cursor_screen() -> Option<(i32, i32)> {
        None
    }

    pub fn viewport_client_size(_: &str) -> Option<[i32; 2]> {
        None
    }

    pub fn capture_client_rgba(_: &str) -> Option<([i32; 4], Vec<u8>)> {
        None
    }

    pub fn region_viewport(_: isize, _: &[[i32; 4]], _: i32, _: &[Vec<[i32; 2]>]) -> bool {
        false
    }

    /// 左键是否刚刚按下（上升沿）。桩实现恒 false。
    pub fn click_rising() -> bool { false }

    pub fn work_area(_: isize) -> Option<[i32; 4]> { None }

    pub fn is_foreground() -> bool { true }

    pub fn pointer_over_root() -> bool { false }
    pub fn root_client_rect() -> Option<[i32; 4]> { None }
}

// Public tray facade consumed by ui.rs / app.rs / main.rs.
#[allow(unused_imports)]
pub use platform::{
    activate_existing, wake_existing, activate_hwnd, autostart_enabled, cascade_pos,
    capture_client_rgba,
    claim_single_instance, try_claim_single_instance,
    click_rising,
    cursor_screen,
    send_path_to_existing,
    pointer_down_now, region_viewport,
    viewport_client_size,
    set_autostart,
    is_elevated,
    set_root_background,
    enforce_transparent_hwnd,
    show_transparent_hwnd, hide_shell_hwnd, hide_shell_popups, HiddenWindowGuard,
    show_all_msg, request_show_all, take_show_all_request,
    is_foreground, is_zoomed, pointer_over_root,
    work_area,
};




