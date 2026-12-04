//! 无边框窗口统一样式闸门：子类化即时回收 + 50ms 巡检。
//! winit 的 set_maximized / set_resizable 每次都会写回 WS_CAPTION 等样式位，
//! 系统据此即可画出标题栏；这里当场清掉，并按漂移补 DWM 属性。

#[cfg(windows)]
pub fn enforce(hwnd: isize) { win::enforce(hwnd) }

#[cfg(not(windows))]
pub fn enforce(_hwnd: isize) {}

#[cfg(windows)]
pub fn start_watchdog() { win::start_watchdog(); }

#[cfg(not(windows))]
pub fn start_watchdog() {}

#[cfg(windows)]
mod win {
    use std::collections::{HashMap, HashSet};
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::{Mutex, OnceLock};
    use std::time::Duration;

    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::System::Threading::{GetCurrentProcessId, GetCurrentThreadId};
    use windows_sys::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CallNextHookEx, CBT_CREATEWNDW, EnumWindows, GetClassNameW,
        GetWindowLongPtrW, GetWindowPlacement, GetWindowThreadProcessId, HCBT_CREATEWND,
        RegisterWindowMessageW, SendMessageW, SetWindowsHookExW, SetWindowLongPtrW, SetWindowPos, WH_CBT, GWL_STYLE, SWP_FRAMECHANGED, SWP_NOACTIVATE,
        SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SW_MAXIMIZE, WM_NCACTIVATE, WM_NCCALCSIZE,
        WM_NCDESTROY, WM_NCPAINT, WM_SHOWWINDOW, WM_STYLECHANGED, WINDOWPLACEMENT,
        WS_BORDER, WS_CAPTION, WS_DLGFRAME, WS_EX_CLIENTEDGE, WS_EX_DLGMODALFRAME,
        WS_EX_STATICEDGE, WS_EX_WINDOWEDGE,
    };

    /// 子类化标识，与任务栏条的 `0x5A46_4241` 区分。
    const SUBCLASS_ID: usize = 0x5A46_4652;
    /// 探针应答值：子类链里收到这个值就说明我们的过程已装。
    const PROBE_ACK: isize = 0x5A46_4652;
    /// 巡检与 `enforce` 只认 winit 自建窗口类；系统对话框是 `#32770`。
    const WINIT_CLASS: &[u8] = b"Window Class";
    /// 漂移日志上限，避免巡检刷爆日志。
    static DRIFT_LOGS: AtomicU32 = AtomicU32::new(0);
    const DRIFT_LOG_MAX: u32 = 20;
    /// 同一句柄回收超过 20 次后只清样式位，不再重排与写日志。
    const JITTER_LIMIT: u32 = 20;

    fn drift_counts() -> &'static Mutex<HashMap<isize, u32>> {
        static COUNTS: OnceLock<Mutex<HashMap<isize, u32>>> = OnceLock::new();
        COUNTS.get_or_init(|| Mutex::new(HashMap::new()))
    }

    /// 已装子类的句柄；CBT 钩子与巡检共用这一张表。
    fn subclassed() -> &'static Mutex<HashSet<isize>> {
        static SET: OnceLock<Mutex<HashSet<isize>>> = OnceLock::new();
        SET.get_or_init(|| Mutex::new(HashSet::new()))
    }

    fn mark_subclassed(hwnd: HWND) {
        let mut set = subclassed().lock().unwrap_or_else(|e| e.into_inner());
        set.insert(hwnd as isize);
    }

    /// 已设过 DWM 属性的句柄；句柄销毁后移除，复用时可重新设置。
    fn dwm_seen() -> &'static Mutex<HashSet<isize>> {
        static SEEN: OnceLock<Mutex<HashSet<isize>>> = OnceLock::new();
        SEEN.get_or_init(|| Mutex::new(HashSet::new()))
    }

    /// 返回该句柄是否首次进入 DWM 设置流程。
    fn dwm_first(hwnd: HWND) -> bool {
        let mut seen = dwm_seen().lock().unwrap_or_else(|e| e.into_inner());
        seen.insert(hwnd as isize)
    }

    fn dwm_seen_hwnd(hwnd: HWND) -> bool {
        let seen = dwm_seen().lock().unwrap_or_else(|e| e.into_inner());
        seen.contains(&(hwnd as isize))
    }

    /// 建窗前摘掉边框位：钩子只装一次，句柄随线程活到进程结束。
    fn install_cbt() {
        static HOOK: OnceLock<usize> = OnceLock::new();
        HOOK.get_or_init(|| unsafe {
            SetWindowsHookExW(WH_CBT, Some(cbt_proc), GetModuleHandleW(std::ptr::null()),
                              GetCurrentThreadId()) as usize
        });
    }

    /// 类名切片必须恰好是 winit 自建类；不读 lpszClass，ATOM 也安全。
    fn class_is_winit(class: &[u16]) -> bool {
        class.len() == WINIT_CLASS.len()
            && class.iter().zip(WINIT_CLASS).all(|(c, b)| *c == *b as u16)
    }

    unsafe extern "system" fn cbt_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        if code == HCBT_CREATEWND as i32 && wparam != 0 {
            let info = lparam as *mut CBT_CREATEWNDW;
            if !info.is_null() {
                let cs = (*info).lpcs;
                if !cs.is_null() {
                    let mut buf = [0u16; 32];
                    let n = GetClassNameW(wparam as HWND, buf.as_mut_ptr(), buf.len() as i32);
                    // 非 winit 类（#32770 / IME / Shell_TrayWnd）原样放行。
                    if n == WINIT_CLASS.len() as i32 && class_is_winit(&buf[..n as usize]) {
                        (*cs).style = strip_style((*cs).style as u32) as i32;
                        (*cs).dwExStyle &= !(WS_EX_WINDOWEDGE | WS_EX_CLIENTEDGE
                            | WS_EX_STATICEDGE | WS_EX_DLGMODALFRAME);
                        // 显示前挂上子类，第一条 WM_NCCALCSIZE 就能清零非客户区。
                        install_subclass_raw(wparam as HWND);
                    }
                }
            }
        }
        CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam)
    }

    thread_local! {
        /// 样式写回会同步再投一次 `WM_STYLECHANGED`，逐线程挡重入。
        static IN_SYNC: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// 探针消息用注册消息：值由系统分配，不会撞上 winit 自己的消息区间。
    fn probe_msg() -> u32 {
        static MSG: OnceLock<u32> = OnceLock::new();
        *MSG.get_or_init(|| unsafe {
            RegisterWindowMessageW(wide("ZenFile.Frameless.Probe").as_ptr())
        })
    }

    /// 与 winit `util::is_maximized` 同源的判定：不能用 IsZoomed 替。
    fn is_maximized(hwnd: HWND) -> bool {
        let mut placement: WINDOWPLACEMENT = unsafe { std::mem::zeroed() };
        placement.length = std::mem::size_of::<WINDOWPLACEMENT>() as u32;
        // SAFETY: placement 为本次调用内的栈变量，length 已按结构大小填好。
        let ok = unsafe { GetWindowPlacement(hwnd, &mut placement) } != 0;
        ok && placement.showCmd == SW_MAXIMIZE as u32
    }

    /// 只清边框位；`WS_THICKFRAME` 必须留，Aero 贴边与命中带都依赖它。
    fn strip_style(style: u32) -> u32 {
        style & !(WS_CAPTION | WS_BORDER | WS_DLGFRAME)
    }

    /// 返回是否本次新装上子类；先查共用表，再用探针复核真实状态。
    fn install_subclass(hwnd: HWND) -> bool {
        if subclassed().lock().unwrap_or_else(|e| e.into_inner()).contains(&(hwnd as isize)) {
            return false;
        }
        // SAFETY: 探针只发本进程窗口，句柄失效时返回 0 自然落到重新安装。
        unsafe {
            let probe = probe_msg();
            if probe != 0 && SendMessageW(hwnd, probe, 0, 0) == PROBE_ACK {
                mark_subclassed(hwnd);
                return false;
            }
            if SetWindowSubclass(hwnd, Some(subclass_proc), SUBCLASS_ID, 0) == 0 {
                return false;
            }
            mark_subclassed(hwnd);
            true
        }
    }

    /// 建窗钩子里的无消息安装：窗口尚在创建，不投递消息也不重排。
    fn install_subclass_raw(hwnd: HWND) {
        if subclassed().lock().unwrap_or_else(|e| e.into_inner()).contains(&(hwnd as isize)) {
            return;
        }
        // SAFETY: hwnd 是 CBT 回调正在创建的窗口，只装子类过程，不发消息。
        unsafe {
            if SetWindowSubclass(hwnd, Some(subclass_proc), SUBCLASS_ID, 0) != 0 {
                mark_subclassed(hwnd);
            }
        }
    }

    fn forget_subclass(hwnd: HWND) {
        unsafe { RemoveWindowSubclass(hwnd, Some(subclass_proc), SUBCLASS_ID); }
        let mut subs = subclassed().lock().unwrap_or_else(|e| e.into_inner());
        subs.remove(&(hwnd as isize));
        let mut counts = drift_counts().lock().unwrap_or_else(|e| e.into_inner());
        counts.remove(&(hwnd as isize));
        let mut seen = dwm_seen().lock().unwrap_or_else(|e| e.into_inner());
        seen.remove(&(hwnd as isize));
    }

    /// 有漂移才写回样式位，返回写回前后的值。
    fn sync_styles(hwnd: HWND) -> Option<(u32, u32)> {
        // SAFETY: 样式读写只对活着的本进程窗口使用，索引是常量。
        unsafe {
            let style = GetWindowLongPtrW(hwnd, GWL_STYLE) as u32;
            let want = strip_style(style);
            if style == want { return None; }
            SetWindowLongPtrW(hwnd, GWL_STYLE, want as isize);
            Some((style, want))
        }
    }

    /// 抖动保护：同一句柄超限后仍清样式位，但不再重排与写日志。
    fn note_drift(hwnd: HWND, before: u32, after: u32) -> bool {
        let mut counts = drift_counts().lock().unwrap_or_else(|e| e.into_inner());
        let count = counts.entry(hwnd as isize).or_insert(0);
        *count = count.saturating_add(1);
        if *count > JITTER_LIMIT { return false; }
        log_drift(hwnd, before, after);
        true
    }

    /// 绘制前回收样式位并按需重排，保留抖动保护。
    fn reclaim(hwnd: HWND) {
        if let Some((before, after)) = sync_styles(hwnd) {
            if note_drift(hwnd, before, after) { reframe(hwnd); }
        }
    }

    /// 让系统按新样式位重算非客户区。
    fn reframe(hwnd: HWND) {
        unsafe {
            SetWindowPos(hwnd, std::ptr::null_mut(), 0, 0, 0, 0,
                         SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE
                         | SWP_FRAMECHANGED);
        }
    }

    fn dwm_apply(hwnd: HWND) {
        use windows_sys::Win32::Graphics::Dwm::{
            DwmExtendFrameIntoClientArea, DwmSetWindowAttribute, DWMWA_BORDER_COLOR,
            DWMWA_COLOR_NONE, DWMWA_TRANSITIONS_FORCEDISABLED,
            DWMWA_WINDOW_CORNER_PREFERENCE,
        };
        use windows_sys::Win32::UI::Controls::MARGINS;
        const DWMWCP_DONOTROUND: i32 = 1;
        const TRUE: i32 = 1;
        // SAFETY: 属性值都指向本次调用内有效的栈上整数，长度为 sizeof(i32/u32)。
        unsafe {
            let p = |v: &i32| v as *const i32 as *const core::ffi::c_void;
            // 关系统过渡动画：恢复帧的边框残影只在过渡里出现，要动画就得改自绘
            DwmSetWindowAttribute(hwnd, DWMWA_TRANSITIONS_FORCEDISABLED as u32, p(&TRUE), 4);
            DwmSetWindowAttribute(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE as u32,
                                  p(&DWMWCP_DONOTROUND), 4);
            // 边框色按 u32 传：0xFFFFFFFE 是 DWMWA_COLOR_NONE，关掉 DWM 那 1px 边。
            let none: u32 = DWMWA_COLOR_NONE;
            DwmSetWindowAttribute(hwnd, DWMWA_BORDER_COLOR as u32,
                                  &none as *const u32 as *const core::ffi::c_void, 4);
            // 让 DWM 认为整个窗口都是客户区，它就不再画任何非客户区边框/玻璃边
            let m = MARGINS {
                cxLeftWidth: -1, cxRightWidth: -1, cyTopHeight: -1, cyBottomHeight: -1,
            };
            DwmExtendFrameIntoClientArea(hwnd, &m);
        }
    }

    fn log_drift(hwnd: HWND, style: u32, want: u32) {
        if DRIFT_LOGS.fetch_add(1, Ordering::Relaxed) >= DRIFT_LOG_MAX { return; }
        #[cfg(feature = "shell")]
        crate::shellmode::guard::log(&format!(
            "frameless: hwnd={:#x} style {style:#010X}->{want:#010X}", hwnd as isize));
        #[cfg(not(feature = "shell"))]
        let _ = (hwnd, style, want);
    }

    /// 幂等：装子类、回收边框样式位、关 DWM 过渡与圆角。
    pub(super) fn enforce(hwnd: isize) {
        if hwnd == 0 { return; }
        let hwnd = hwnd as HWND;
        let fresh = install_subclass(hwnd);
        let drift = sync_styles(hwnd);
        // 已装子类、无漂移且 DWM 已设过的干净窗口直接早退，巡检不再折腾。
        if !fresh && drift.is_none() && dwm_seen_hwnd(hwnd) { return; }
        if let Some((before, after)) = drift {
            if note_drift(hwnd, before, after) { reframe(hwnd); }
        }
        dwm_first(hwnd);
        // 新装子类、样式漂移或本句柄首次进入时写 DWM 属性，无变化不发系统调用。
        dwm_apply(hwnd);
    }

    unsafe extern "system" fn subclass_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
        _id: usize,
        _data: usize,
    ) -> LRESULT {
        // 探针不通默认过程：只有子类链里的本过程能回这个值。
        let probe = probe_msg();
        if probe != 0 && msg == probe { return PROBE_ACK; }
        match msg {
            // 客户区覆盖整个窗口；最大化时必须让 winit 自己把客户区钳到工作区。
            WM_NCCALCSIZE => {
                if wparam != 0 && !is_maximized(hwnd) { return 0; }
            }
            // 先回收样式位，再让 winit 记激活状态，最后压住非客户区重画。
            WM_NCACTIVATE => {
                reclaim(hwnd);
                let _r = DefSubclassProc(hwnd, msg, wparam, lparam);
                return 1;
            }
            WM_NCPAINT => return 0,
            // 显示消息先于绘制到达：绘制前把样式位压住。
            WM_SHOWWINDOW => {
                reclaim(hwnd);
            }
            WM_NCDESTROY => {
                forget_subclass(hwnd);
                return DefSubclassProc(hwnd, msg, wparam, lparam);
            }
            // winit 写完样式位立刻走到这里：先回收再交默认过程。
            WM_STYLECHANGED => {
                if !IN_SYNC.with(|gate| gate.replace(true)) {
                    let drift = sync_styles(hwnd);
                    let result = DefSubclassProc(hwnd, msg, wparam, lparam);
                    if let Some((before, after)) = drift {
                        if note_drift(hwnd, before, after) { reframe(hwnd); }
                    }
                    IN_SYNC.with(|gate| gate.set(false));
                    return result;
                }
            }
            _ => {}
        }
        DefSubclassProc(hwnd, msg, wparam, lparam)
    }

    /// 进程内只起一次：50ms 巡检本进程全部顶层窗口。
    pub(super) fn start_watchdog() {
        install_cbt();
        static STARTED: OnceLock<()> = OnceLock::new();
        STARTED.get_or_init(|| {
            let _ = std::thread::Builder::new().name("zf-frameless".into()).spawn(|| loop {
                // 巡检里任何 panic 都不能带走进程。
                let _ = std::panic::catch_unwind(sweep);
                // 50ms 而非 100ms：压住新建窗口首帧漏出的标题栏。
                std::thread::sleep(Duration::from_millis(50));
            });
        });
    }

    fn sweep() {
        unsafe {
            let pid = GetCurrentProcessId();
            EnumWindows(Some(sweep_window), &pid as *const u32 as LPARAM);
        }
    }

    unsafe extern "system" fn sweep_window(hwnd: HWND, lparam: LPARAM) -> i32 {
        let mut owner = 0u32;
        GetWindowThreadProcessId(hwnd, &mut owner);
        if owner != *(lparam as *const u32) { return 1; }
        // 只碰 winit 自建类；系统对话框（#32770）被装子类会丢标题栏、控件上移。
        let mut buf = [0u16; 64];
        let len = GetClassNameW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
        if len <= 0 || len as usize != WINIT_CLASS.len() { return 1; }
        let is_winit = buf[..len as usize].iter().zip(WINIT_CLASS).all(|(c, b)| *c == *b as u16);
        if is_winit { super::enforce(hwnd as isize); }
        1
    }

    #[cfg(test)]
    mod tests {
        use super::{class_is_winit, is_maximized, strip_style, wide};
        use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
        use windows_sys::Win32::Graphics::Gdi::{
            ClientToScreen, GetMonitorInfoW, MonitorFromRect, MonitorFromWindow, MONITORINFO,
            MONITOR_DEFAULTTONEAREST,
        };
        use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetClientRect,
            GetWindowLongPtrW, GetWindowRect, PeekMessageW, RegisterClassW, SendMessageW,
            SetWindowLongPtrW, ShowWindow, TranslateMessage, GWL_EXSTYLE, GWL_STYLE, MSG,
            NCCALCSIZE_PARAMS, PM_REMOVE, SW_MAXIMIZE, SW_RESTORE, WM_NCCALCSIZE, WNDCLASSW,
            WS_BORDER, WS_CAPTION, WS_DLGFRAME, WS_EX_WINDOWEDGE, WS_MAXIMIZEBOX, WS_MINIMIZEBOX,
            WS_OVERLAPPEDWINDOW, WS_POPUP, WS_SYSMENU, WS_THICKFRAME, WS_VISIBLE,
        };

        /// 复刻 winit 的 `WM_NCCALCSIZE` 分支：未最大化清零非客户区，最大化钳到工作区。
        unsafe extern "system" fn winit_like_proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
            if m == WM_NCCALCSIZE && w != 0 {
                if is_maximized(h) {
                    let params = &mut *(l as *mut NCCALCSIZE_PARAMS);
                    let monitor = MonitorFromRect(&params.rgrc[0], MONITOR_DEFAULTTONEAREST);
                    let mut info: MONITORINFO = std::mem::zeroed();
                    info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
                    if GetMonitorInfoW(monitor, &mut info) != 0 {
                        params.rgrc[0] = info.rcWork;
                    }
                }
                return 0;
            }
            DefWindowProcW(h, m, w, l)
        }

        unsafe fn style(hwnd: HWND) -> u32 {
            GetWindowLongPtrW(hwnd, GWL_STYLE) as u32
        }

        /// 抽干本线程消息队列：模拟 winit 事件循环处理挂起的消息。
        unsafe fn pump() {
            let mut msg: MSG = std::mem::zeroed();
            while PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }

        /// 真开一个隐藏的普通边框窗口，类名带进程号避免并行用例撞类。
        unsafe fn open_window(tag: &str) -> HWND {
            let hinstance = GetModuleHandleW(std::ptr::null());
            let class = wide(&format!("{tag}_{}", std::process::id()));
            let wc = WNDCLASSW {
                style: 0,
                lpfnWndProc: Some(winit_like_proc),
                cbClsExtra: 0,
                cbWndExtra: 0,
                hInstance: hinstance,
                hIcon: std::ptr::null_mut(),
                hCursor: std::ptr::null_mut(),
                hbrBackground: std::ptr::null_mut(),
                lpszMenuName: std::ptr::null(),
                lpszClassName: class.as_ptr(),
            };
            assert_ne!(RegisterClassW(&wc), 0, "RegisterClassW 失败");
            let title = wide(tag);
            let hwnd = CreateWindowExW(0, class.as_ptr(), title.as_ptr(), WS_OVERLAPPEDWINDOW,
                                       0, 0, 320, 240, std::ptr::null_mut(),
                                       std::ptr::null_mut(), hinstance, std::ptr::null());
            assert!(!hwnd.is_null(), "CreateWindowExW 失败");
            hwnd
        }

        #[test]
        fn strip_style_drops_frame_and_keeps_resize_bits() {
            let keep = WS_THICKFRAME | WS_SYSMENU | WS_MINIMIZEBOX | WS_MAXIMIZEBOX | WS_POPUP
                | WS_VISIBLE;
            let out = strip_style(keep | WS_CAPTION | WS_BORDER | WS_DLGFRAME);
            assert_eq!(out & (WS_CAPTION | WS_BORDER | WS_DLGFRAME), 0);
            assert_eq!(out, keep);
            assert_eq!(strip_style(out), out, "strip_style 必须幂等");
            let winit = wide("Window Class");
            let dialog = wide("#32770");
            assert!(class_is_winit(&winit[..winit.len() - 1]),
                    "winit 自建类必须命中 CBT 过滤");
            assert!(!class_is_winit(&dialog[..dialog.len() - 1]),
                    "#32770 不得命中 CBT 过滤");
            assert!(!class_is_winit(&[]), "空类名不得命中 CBT 过滤");
        }

        /// 真机：winit 每次写回 WS_CAPTION，子类化都必须当场清掉。
        #[test]
        fn style_drift_is_reclaimed_by_the_subclass() {
            unsafe {
                let hwnd = open_window("ZenFileFramelessDriftTest");
                assert_ne!(style(hwnd) & WS_CAPTION, 0,
                           "新建窗口没带 WS_CAPTION，无法复现 winit 的起点样式");

                // 实机里 winit 每帧重写 WS_EX_WINDOWEDGE，闸门不得再碰 exstyle。
                SetWindowLongPtrW(hwnd, GWL_EXSTYLE, WS_EX_WINDOWEDGE as isize);
                crate::frameless::enforce(hwnd as isize);
                let stripped = style(hwnd);
                assert_eq!(stripped & (WS_CAPTION | WS_BORDER | WS_DLGFRAME), 0,
                           "enforce 后仍留标题栏位，系统还会画非客户区");
                assert_ne!(stripped & WS_THICKFRAME, 0,
                           "enforce 误清 WS_THICKFRAME，贴边与命中带会失效");
                assert_ne!(stripped & WS_SYSMENU, 0,
                           "enforce 误清 WS_SYSMENU，系统菜单会失效");
                assert_eq!(SendMessageW(hwnd, super::probe_msg(), 0, 0), super::PROBE_ACK,
                           "探针收不到应答，安装状态探测失效，巡检会重复装子类");

                // 模拟 winit 的 apply_diff：把标题栏位直接写回去。
                SetWindowLongPtrW(hwnd, GWL_STYLE, (stripped | WS_CAPTION | WS_BORDER) as isize);
                pump();
                let reclaimed = style(hwnd);
                assert_eq!(reclaimed & (WS_CAPTION | WS_BORDER), 0,
                           "子类没回收 winit 写回的标题栏位，根因未修好");
                assert_ne!(reclaimed & WS_THICKFRAME, 0,
                           "回收标题栏位时连带清掉了 WS_THICKFRAME");
                assert_ne!(GetWindowLongPtrW(hwnd, GWL_EXSTYLE) & WS_EX_WINDOWEDGE as isize, 0,
                           "WS_EX_WINDOWEDGE 被清，巡检会与 winit 拉锯刷日志");

                let mut client = RECT { left: 0, top: 0, right: 0, bottom: 0 };
                let mut frame = RECT { left: 0, top: 0, right: 0, bottom: 0 };
                GetClientRect(hwnd, &mut client);
                GetWindowRect(hwnd, &mut frame);
                assert_eq!(client.bottom - client.top, frame.bottom - frame.top,
                           "WM_NCCALCSIZE 未清零非客户区，激活时系统仍能画标题栏");

                assert_ne!(DestroyWindow(hwnd), 0, "DestroyWindow 失败");
            }
        }

        /// 真机：最大化必须落到 winit 的钳位分支，客户区不能溢出工作区。
        #[test]
        fn maximized_window_keeps_work_area_geometry() {
            unsafe {
                let hwnd = open_window("ZenFileFramelessMaxTest");
                crate::frameless::enforce(hwnd as isize);
                ShowWindow(hwnd, SW_MAXIMIZE);
                pump();

                let mut client = RECT { left: 0, top: 0, right: 0, bottom: 0 };
                GetClientRect(hwnd, &mut client);
                let mut origin = POINT { x: 0, y: 0 };
                ClientToScreen(hwnd, &mut origin);
                let mut frame = RECT { left: 0, top: 0, right: 0, bottom: 0 };
                GetWindowRect(hwnd, &mut frame);
                let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
                let mut info: MONITORINFO = std::mem::zeroed();
                info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
                assert_ne!(GetMonitorInfoW(monitor, &mut info), 0, "GetMonitorInfoW 失败");
                let work = info.rcWork;

                ShowWindow(hwnd, SW_RESTORE);
                // 最大化窗口的 frame 恒为显示器加边框，被钳的是客户区，故断言客户区。
                let (top, bottom) = (origin.y, origin.y + (client.bottom - client.top));
                let msg = format!(
                    "最大化被 NCCALCSIZE 拦住，客户区溢出工作区：client={top}..{bottom} \
                     frame={}..{} work={}..{}",
                    frame.top, frame.bottom, work.top, work.bottom);
                assert!(top >= work.top && bottom <= work.bottom, "{msg}");
                assert_ne!(DestroyWindow(hwnd), 0, "DestroyWindow 失败");
            }
        }
    }
}
