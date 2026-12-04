//! 顶层窗口枚举与分组：任务栏窗口列表的数据源。
//!
//! 分成两层：
//!
//! - **纯逻辑**（本文件的大部分）：把一串 `WindowRec` 过滤、按进程分组、
//!   截断到上限。不碰 Win32，可单测。
//! - **采集**（`collect()`，`cfg(windows)`）：一次 `EnumWindows` 拿到原始
//!   记录，交给纯逻辑处理。UI 只读处理后的快照，因此枚举永远不在绘制帧里
//!   发生第二次。
//!
//! 过滤规则刻意保守：宁可在任务栏少显示一个窗口，也不要把「自己」「系统
//! 内部窗口」「已隐藏的壳窗口」列进可点击列表——那会让用户点到不该点的东西。

use std::collections::BTreeMap;

/// 一条原始窗口记录（采集层填，纯逻辑消费）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WindowRec {
    pub hwnd: isize,
    pub pid: u32,
    pub title: String,
    /// `WS_EX_TOOLWINDOW`
    pub tool_window: bool,
    /// `IsWindowVisible`
    pub visible: bool,
    /// `DWMWA_CLOAKED`：UWP 挂起窗口与虚拟桌面里的窗口都是 cloaked。
    pub cloaked: bool,
    /// 有 `WS_EX_APPWINDOW`，强制进任务栏。
    pub app_window: bool,
    /// 窗口类名（用于排除 Shell 内部窗口）。
    pub class: String,
    /// 所属进程的可执行文件路径；采集层填一次，绘制帧不再 OpenProcess。
    pub exe: Option<std::path::PathBuf>,
    /// 可执行文件显示名（版本信息），按路径缓存；取不到时为空。
    pub app_name: Option<String>,
}

/// 任务栏按钮模型：一个进程一个按钮。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Button {
    pub pid: u32,
    /// 按钮主标题：首个可见窗口的标题，没有可见窗口时用可执行文件显示名。
    pub title: String,
    /// 该进程的可见窗口：任务栏按钮、悬停预览、右键菜单只认这些。
    pub windows: Vec<isize>,
    /// 该进程退到托盘的不可见窗口：只用于唤回，绝不进预览。
    pub tray: Vec<isize>,
    /// 图标来源：该进程的可执行文件；取不到时退回窗口自身的图标。
    pub exe: Option<std::path::PathBuf>,
    /// 组内没有可见窗口：程序已退到托盘。只用于固定项匹配，不单独占槽。
    pub hidden: bool,
}

/// 任务栏按钮上限。
pub const MAX_BUTTONS: usize = 64;
/// 每进程最多保留的窗口数。
pub const MAX_WINDOWS_PER_BUTTON: usize = 16;

/// 不该出现在任务栏的窗口类（Shell 内部窗口）。
const EXCLUDED_CLASSES: [&str; 8] = [
    "Progman",
    "WorkerW",
    "Shell_TrayWnd",
    "Shell_SecondaryTrayWnd",
    "Windows.UI.Core.CoreWindow",
    "ApplicationFrameWindow_Dummy",
    "IME",
    "MSCTFIME UI",
];

/// 已知的桥接线程 / 托盘辅助窗口名（类名或标题）：出现即视为技术名，不是应用名。
const HELPER_NAMES: [&str; 14] = [
    "Tao Thread Event Target",
    "Winit Thread Event Target",
    "__wails_hidden_mainthread",
    "Electron_NotifyIconHostWindow",
    "Nomo.Tray",
    "StatusBarWnd",
    "DDE Server Window",
    "ADB Power Notification Window",
    "HiddenWindow",
    "Task Host Window",
    "Default IME",
    "BluetoothNotificationAreaIconWindowClass",
    "TabletPenServiceHelperClass",
    "com.openbitfun.desktop-sic",
];

/// 名称是技术名：空、等于自己的类名，或命中桥接名单。
pub fn is_technical_name(title: &str, class: &str) -> bool {
    let t = title.trim();
    t.is_empty()
        || t.eq_ignore_ascii_case(class.trim())
        || HELPER_NAMES.iter().any(|n| t.eq_ignore_ascii_case(n))
}

/// 辅助窗口：名字是技术名（空标题也算），或命中辅助窗口名单。显式声明 APPWINDOW 的一律保留。
pub fn is_helper_window(rec: &WindowRec) -> bool {
    if rec.app_window {
        return false;
    }
    if HELPER_NAMES.iter().any(|n| rec.class.eq_ignore_ascii_case(n)) {
        return true;
    }
    is_technical_name(&rec.title, &rec.class)
}

/// 是否是可列进任务栏的窗口。
pub fn is_taskbar_window(rec: &WindowRec, own_pid: u32) -> bool {
    if !rec.visible || rec.cloaked {
        return false;
    }
    if rec.pid == own_pid {
        return false;
    }
    if EXCLUDED_CLASSES.iter().any(|c| rec.class == *c) {
        return false;
    }
    if is_helper_window(rec) {
        return false;
    }
    if rec.title.trim().is_empty() {
        return false;
    }
    // 工具窗口默认不进任务栏，除非应用显式声明 WS_EX_APPWINDOW。
    if rec.tool_window && !rec.app_window {
        return false;
    }
    true
}

/// .NET GDI+ 的隐藏辅助窗口：标题形如 `GDI+ Window (<exe>)`，永远不该出现在任务栏。
pub fn is_gdi_helper(title: &str, class: &str) -> bool {
    class == "GDI+ Hook Window Class" || title.starts_with("GDI+ Window (")
}

/// 没最小化却整块在屏幕外：最小化存根与托盘辅助窗口，不是可预览的窗口。
pub fn is_offscreen_stub(iconified: bool, right: i32, bottom: i32) -> bool {
    !iconified && (right < -20000 || bottom < -20000)
}

/// 可见窗口小到放不下图标：浮层与辅助窗口，不给按钮位。最小化窗口的 160×28 存根矩形除外。
pub fn is_tiny_visible_stub(iconified: bool, width: i32, height: i32) -> bool {
    !iconified && (width < 32 || height < 32)
}

/// 是否可作为「托盘里的运行程序」：进程仍在，窗口只是不可见。
///
/// 不进任务栏的按钮位（用户不该看到看不见的图标），但固定项要能认出来，
/// 这样点击固定图标走「恢复窗口」而不是新开一份。
pub fn is_tray_window(rec: &WindowRec, own_pid: u32) -> bool {
    if rec.visible || rec.cloaked || rec.pid == own_pid {
        return false;
    }
    if EXCLUDED_CLASSES.iter().any(|c| rec.class == *c) {
        return false;
    }
    // 辅助窗口只用于唤回，不能把它的技术名带进按钮名。
    if is_helper_window(rec) {
        return false;
    }
    if rec.title.trim().is_empty() {
        return false;
    }
    true
}

/// 应用名优先级：可见窗口标题 → 可执行文件显示名 → 可执行文件名。
pub fn app_title(visible_title: Option<&str>, display_name: Option<&str>,
                 exe: Option<&std::path::Path>) -> String {
    fn pick(s: Option<&str>) -> Option<String> {
        s.map(str::trim).filter(|t| !t.is_empty()).map(str::to_owned)
    }
    pick(visible_title)
        .or_else(|| pick(display_name))
        .or_else(|| pick(exe.and_then(|p| p.file_stem()).and_then(|s| s.to_str())))
        .unwrap_or_default()
}

/// 这条记录会不会变成按钮（或固定项要认的托盘唤回窗口）：只有它们需要显示名。
pub fn feeds_button(rec: &WindowRec, own_pid: u32) -> bool {
    if rec.visible { is_taskbar_window(rec, own_pid) } else { is_tray_window(rec, own_pid) }
}

/// 把窗口记录整理成按钮列表。
///
/// 顺序只由稳定键决定：可执行文件路径优先，取不到时退回标题；与 Z 序、PID 无关。
/// 进程号每次启动都会变，用它排序会让重启后的按钮顺序整体重排。
pub fn build_buttons(recs: &[WindowRec], own_pid: u32) -> Vec<Button> {
    let mut grouped: BTreeMap<u32, Button> = BTreeMap::new();
    let mut order: Vec<u32> = Vec::new();
    for rec in recs {
        // 可见窗口成按钮；不可见的退到托盘：只用来让固定项认出「程序还在跑」，不单独占槽。
        if !feeds_button(rec, own_pid) {
            continue;
        }
        match grouped.get_mut(&rec.pid) {
            Some(btn) => {
                // 可见窗口进按钮与预览，不可见窗口只记账等唤回：混在一起会把
                // 「GDI+ Window (QQ.exe)」这类辅助窗口画成缩略图。
                if rec.visible {
                    // 首个可见窗口重新决定组名：不可见辅助窗口先到时组名只是兜底名。
                    if btn.windows.is_empty() { btn.title = rec.title.clone(); }
                    if btn.windows.len() < MAX_WINDOWS_PER_BUTTON { btn.windows.push(rec.hwnd); }
                    btn.hidden = false;
                } else if btn.tray.len() < MAX_WINDOWS_PER_BUTTON {
                    btn.tray.push(rec.hwnd);
                }
            }
            None => {
                order.push(rec.pid);
                // 组名只认可见窗口标题；没有可见窗口时走 exe 显示名，绝不用辅助窗口标题。
                let title = if rec.visible {
                    rec.title.clone()
                } else {
                    app_title(None, rec.app_name.as_deref(), rec.exe.as_deref())
                };
                let mut btn = Button {
                    pid: rec.pid,
                    title,
                    windows: Vec::new(),
                    tray: Vec::new(),
                    exe: rec.exe.clone(),
                    hidden: !rec.visible,
                };
                if rec.visible { btn.windows.push(rec.hwnd); } else { btn.tray.push(rec.hwnd); }
                grouped.insert(rec.pid, btn);
            }
        }
    }
    let mut out: Vec<Button> = order
        .into_iter()
        .filter_map(|pid| grouped.remove(&pid))
        .collect();
    out.sort_by(|a, b| sort_key(a).cmp(&sort_key(b)));
    out.truncate(MAX_BUTTONS);
    out
}

/// 排序键：exe 路径小写（去 `\\?\` 前缀）优先，取不到时退回标题小写；
/// 取不到 exe 的按钮统一排在已知路径之后。
fn sort_key(b: &Button) -> (bool, String, String, isize) {
    let exe = b.exe.as_deref().map(|p| {
        let s = p.to_string_lossy().to_ascii_lowercase();
        s.strip_prefix("\\\\?\\").unwrap_or(s.as_str()).to_owned()
    }).unwrap_or_default();
    (b.exe.is_none(), exe, b.title.to_lowercase(), b.windows.first().copied().unwrap_or(0))
}


#[cfg(windows)]
/// 读窗口标题的超时：无响应应用最多拖住采样这么久。
const TITLE_TIMEOUT_MS: u32 = 60;

#[cfg(windows)]
pub fn collect(own_pid: u32) -> Vec<WindowRec> {
    use windows_sys::Win32::Foundation::{HWND, LPARAM, RECT};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetClassNameW, GetWindow, GetWindowLongPtrW, GetWindowRect,
        GetWindowTextLengthW, GetWindowThreadProcessId, IsIconic, IsWindowVisible,
        SendMessageTimeoutW, GWL_EXSTYLE, GW_OWNER, SMTO_ABORTIFHUNG, WM_GETTEXT,
        WS_EX_APPWINDOW, WS_EX_TOOLWINDOW,
    };

    unsafe extern "system" fn cb(hwnd: HWND, lparam: LPARAM) -> i32 {
        let ctx = &mut *(lparam as *mut CollectCtx);
        let mut pid: u32 = 0;
        GetWindowThreadProcessId(hwnd, &mut pid);
        if pid == ctx.own_pid { return 1; }
        let visible = IsWindowVisible(hwnd) != 0;
        // 不可见窗口也要收：退到托盘的程序靠它认出「还在跑」，进不进任务栏由过滤决定。
        // 没最小化却整块在屏幕外的是最小化存根与托盘辅助窗口，收进来只会变成空预览。
        if visible {
            let mut r: RECT = std::mem::zeroed();
            if GetWindowRect(hwnd, &mut r) != 0 {
                let iconified = IsIconic(hwnd) != 0;
                // 没最小化却整块在屏幕外的是最小化存根；小到放不下图标的是辅助窗口。
                if is_offscreen_stub(iconified, r.right, r.bottom) { return 1; }
                if is_tiny_visible_stub(iconified, r.right - r.left, r.bottom - r.top) { return 1; }
            }
        }
        // 有 owner 的窗口是对话框，系统任务栏同样不列。
        if !GetWindow(hwnd, GW_OWNER).is_null() { return 1; }
        // 长度预判比跨进程取标题便宜得多，空标题直接跳过。
        if GetWindowTextLengthW(hwnd) == 0 { return 1; }
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
        let mut buf = [0u16; 512];
        // 标题带超时问：目标应用无响应时 GetWindowTextW 会把整条任务栏一起卡住。
        let mut n: usize = 0;
        let answered = SendMessageTimeoutW(hwnd, WM_GETTEXT, buf.len(), buf.as_mut_ptr() as isize,
                                           SMTO_ABORTIFHUNG, TITLE_TIMEOUT_MS, &mut n);
        let title = if answered != 0 && n > 0 {
            String::from_utf16_lossy(&buf[..n.min(buf.len())])
        } else {
            String::new()
        };
        if title.trim().is_empty() { return 1; }
        let mut cbuf = [0u16; 256];
        let cn = GetClassNameW(hwnd, cbuf.as_mut_ptr(), cbuf.len() as i32);
        let class = if cn > 0 {
            String::from_utf16_lossy(&cbuf[..cn as usize])
        } else {
            String::new()
        };
        // GDI+ 的钩子窗口跟着任何 .NET 程序走，一律不进列表。
        if is_gdi_helper(&title, &class) { return 1; }
        // 每个 pid 只开一次进程；绘制帧不再重复 OpenProcess。
        let exe = match ctx.exes.get(&pid) {
            Some(v) => v.clone(),
            None => {
                let v = exe_path_of(pid);
                ctx.exes.insert(pid, v.clone());
                v
            }
        };
        ctx.out.push(WindowRec {
            hwnd: hwnd as isize,
            pid,
            title,
            tool_window: ex & WS_EX_TOOLWINDOW != 0,
            visible,
            // cloaked 查询需要 DWM 调用，成本比其余字段高；这里先记 false，
            // 由 `collect` 在过滤后再对候选窗口补查，避免对每个窗口都问一次。
            cloaked: false,
            app_window: ex & WS_EX_APPWINDOW != 0,
            class,
            // 显示名要读版本信息，读到慢盘会卡住回调：留给 `collect` 只补最终按钮。
            app_name: None,
            exe,
        });
        1
    }

    struct CollectCtx {
        out: Vec<WindowRec>,
        own_pid: u32,
        exes: std::collections::HashMap<u32, Option<std::path::PathBuf>>,
    }
    let mut ctx = CollectCtx { out: Vec::new(), own_pid, exes: Default::default() };
    unsafe {
        EnumWindows(Some(cb), &mut ctx as *mut _ as LPARAM);
    }
    let mut recs = ctx.out;
    // 版本信息 API 没有超时，exe 在网络盘或已拔出的 U 盘上会卡住整轮采样：
    // 回调里只收原始记录，枚举结束后只对最终成按钮的几条解析显示名。
    for rec in recs.iter_mut() {
        if feeds_button(rec, own_pid) {
            rec.app_name = rec.exe.as_deref().and_then(exe_display_name);
        }
    }
    // DWM cloaked 查询会跨进程等待其它窗口线程；任务栏悬停时一旦遇到未响应
    // 的应用，就会把任务栏一起卡住。这里不做 DWM 查询，只保留快速枚举。
    recs
}

#[cfg(not(windows))]
pub fn collect(_own_pid: u32) -> Vec<WindowRec> {
    Vec::new()
}

/// 进程可执行文件路径；拿不到返回 `None`。
#[cfg(windows)]
pub fn exe_path_of(pid: u32) -> Option<std::path::PathBuf> {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    if pid == 0 { return None; }
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if handle.is_null() { return None; }
    let mut buf = [0u16; 1024];
    let mut len = buf.len() as u32;
    let ok = unsafe { QueryFullProcessImageNameW(handle, 0, buf.as_mut_ptr(), &mut len) };
    unsafe { CloseHandle(handle); }
    if ok == 0 || len == 0 { return None; }
    Some(std::path::PathBuf::from(String::from_utf16_lossy(&buf[..len as usize])))
}

#[cfg(not(windows))]
pub fn exe_path_of(_pid: u32) -> Option<std::path::PathBuf> { None }

/// 可执行文件显示名：版本信息 `FileDescription`，退回 `ProductName`；读不到返回 `None`。
///
/// 结果按路径缓存一次：采样每轮都会问到同一批进程，版本信息不必重复读。
pub fn exe_display_name(exe: &std::path::Path) -> Option<String> {
    use std::sync::{Mutex, OnceLock};
    static C: OnceLock<Mutex<std::collections::HashMap<String, Option<String>>>> = OnceLock::new();
    let cache = C.get_or_init(|| Mutex::new(std::collections::HashMap::new()));
    let key = exe.to_string_lossy().to_ascii_lowercase();
    if let Some(v) = cache.lock().ok().and_then(|g| g.get(&key).cloned()) { return v; }
    let name = version_display_name(exe);
    if let Ok(mut g) = cache.lock() {
        // shortcut: 路径表不做老化，超过上限整体清空。
        if g.len() > 256 { g.clear(); }
        g.insert(key, name.clone());
    }
    name
}

/// 版本串里的乱码（控制字符、替换符）不是应用名，直接作废回落到文件名。
fn clean_name(s: &str) -> Option<String> {
    let t = s.trim();
    if t.is_empty() || t.chars().any(|c| c.is_control() || c == '\u{FFFD}') { return None; }
    Some(t.to_owned())
}

#[cfg(windows)]
fn version_display_name(exe: &std::path::Path) -> Option<String> {
    use windows_sys::Win32::Storage::FileSystem::{
        GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW,
    };
    let wide = |s: &str| -> Vec<u16> { s.encode_utf16().chain(std::iter::once(0)).collect() };
    let path = wide(&exe.to_string_lossy());
    unsafe {
        let mut handle: u32 = 0;
        let size = GetFileVersionInfoSizeW(path.as_ptr(), &mut handle);
        if size == 0 { return None; }
        let mut buf = vec![0u8; size as usize];
        if GetFileVersionInfoW(path.as_ptr(), 0, size, buf.as_mut_ptr().cast()) == 0 { return None; }
        // 语言/代码页成对出现：先用资源里声明的第一组，再退回常见英文页。
        let mut langs: Vec<String> = Vec::new();
        let mut block: *mut core::ffi::c_void = std::ptr::null_mut();
        let mut len: u32 = 0;
        let q = wide("\\VarFileInfo\\Translation");
        if VerQueryValueW(buf.as_ptr().cast(), q.as_ptr(), &mut block, &mut len) != 0 && len >= 4 {
            let pairs = std::slice::from_raw_parts(block as *const u16, (len / 2) as usize);
            for pair in pairs.chunks_exact(2) {
                langs.push(format!("{:04x}{:04x}", pair[0], pair[1]));
            }
        }
        langs.push("040904b0".to_owned());
        langs.push("040904e4".to_owned());
        for lang in &langs {
            for key in ["FileDescription", "ProductName"] {
                if let Some(v) = version_string(&buf, lang, key) { return Some(v); }
            }
        }
        None
    }
}

#[cfg(not(windows))]
fn version_display_name(_exe: &std::path::Path) -> Option<String> { None }

#[cfg(windows)]
fn version_string(buf: &[u8], lang: &str, key: &str) -> Option<String> {
    use windows_sys::Win32::Storage::FileSystem::VerQueryValueW;
    let sub: Vec<u16> = format!("\\StringFileInfo\\{lang}\\{key}")
        .encode_utf16().chain(std::iter::once(0)).collect();
    let mut block: *mut core::ffi::c_void = std::ptr::null_mut();
    let mut len: u32 = 0;
    unsafe {
        if VerQueryValueW(buf.as_ptr().cast(), sub.as_ptr(), &mut block, &mut len) == 0 { return None; }
        if block.is_null() || len < 2 { return None; }
        let units = std::slice::from_raw_parts(block as *const u16, len as usize);
        let end = units.iter().position(|u| *u == 0).unwrap_or(units.len());
        clean_name(&String::from_utf16_lossy(&units[..end]))
    }
}

/// 窗口自己声明的图标句柄：`WM_GETICON`，退回窗口类图标。
///
/// 受保护/提权进程拿不到可执行文件路径，但窗口图标照样可读；这是任务栏按钮
/// 不再全部退化成同一个矢量图标的关键来源。返回的 HICON 属于目标进程，
/// 只能读，禁止 `DestroyIcon`。
#[cfg(windows)]
pub fn window_icon(hwnd: isize) -> isize {
    use windows_sys::Win32::Foundation::{HWND, LPARAM};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetClassLongPtrW, SendMessageTimeoutW, GCLP_HICON, ICON_BIG, ICON_SMALL2, SMTO_ABORTIFHUNG,
        WM_GETICON,
    };
    if hwnd == 0 { return 0; }
    unsafe {
        for which in [ICON_BIG, ICON_SMALL2] {
            let mut out: usize = 0;
            let ok = SendMessageTimeoutW(hwnd as HWND, WM_GETICON, which as usize,
                                         0 as LPARAM, SMTO_ABORTIFHUNG, 120, &mut out);
            if ok != 0 && out != 0 { return out as isize; }
        }
        GetClassLongPtrW(hwnd as HWND, GCLP_HICON) as isize
    }
}

#[cfg(not(windows))]
pub fn window_icon(_hwnd: isize) -> isize { 0 }

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(hwnd: isize, pid: u32, title: &str) -> WindowRec {
        WindowRec {
            hwnd,
            pid,
            title: title.to_owned(),
            tool_window: false,
            visible: true,
            cloaked: false,
            app_window: false,
            class: "Notepad".to_owned(),
            exe: None,
            app_name: None,
        }
    }

    fn rec_exe(hwnd: isize, pid: u32, title: &str, exe: &str) -> WindowRec {
        let mut r = rec(hwnd, pid, title);
        r.exe = Some(std::path::PathBuf::from(exe));
        r
    }

    #[test]
    fn filters_hidden_empty_and_own_windows() {
        let own = 100;
        assert!(!is_taskbar_window(&rec(1, own, "自己的窗口"), own));
        let mut hidden = rec(2, 200, "隐藏");
        hidden.visible = false;
        assert!(!is_taskbar_window(&hidden, own));
        assert!(!is_taskbar_window(&rec(3, 200, "   "), own));
        let mut cloaked = rec(4, 200, "挂起");
        cloaked.cloaked = true;
        assert!(!is_taskbar_window(&cloaked, own));
    }

    #[test]
    fn filters_shell_internal_classes() {
        let own = 1;
        for cls in ["Progman", "WorkerW", "Shell_TrayWnd", "Shell_SecondaryTrayWnd"] {
            let mut r = rec(9, 300, "桌面");
            r.class = cls.to_owned();
            assert!(!is_taskbar_window(&r, own), "{cls} 不该进任务栏");
        }
    }

    #[test]
    fn tool_window_needs_appwindow_to_show() {
        let mut r = rec(5, 300, "工具窗");
        r.tool_window = true;
        assert!(!is_taskbar_window(&r, 1));
        r.app_window = true;
        assert!(is_taskbar_window(&r, 1));
    }

    #[test]
    fn groups_by_pid() {
        let recs = vec![
            rec(10, 500, "A1"),
            rec(11, 400, "B1"),
            rec(12, 500, "A2"),
        ];
        let btns = build_buttons(&recs, 1);
        assert_eq!(btns.len(), 2);
        // 同进程的窗口聚合到一个按钮，窗口按出现顺序排列。
        let a = btns.iter().find(|b| b.pid == 500).unwrap();
        assert_eq!(a.windows, vec![10, 12]);
        assert_eq!(a.title, "A1");
    }

    /// 回归：按钮顺序不能随前台窗口或进程号变化。
    ///
    /// 旧实现按 PID 排序，进程号每次启动都变，重启后顺序必然乱。新契约是
    /// 按稳定键（exe 路径，其次标题）排序，与 Z 序、PID 都无关。
    #[test]
    fn button_order_is_independent_of_z_order() {
        let a = rec_exe(10, 500, "A", r"C:\Apps\zeta.exe");
        let b = rec_exe(11, 400, "B", r"C:\Apps\alpha.exe");
        let c = rec_exe(12, 300, "C", r"C:\Apps\mike.exe");
        let titles = |btns: Vec<Button>| -> Vec<String> {
            btns.iter().map(|x| x.title.clone()).collect()
        };
        // Z 序 A B C（A 在前台）与 Z 序 C A B（C 在前台）必须得到同一顺序。
        let order1 = titles(build_buttons(&[a.clone(), b.clone(), c.clone()], 1));
        let order2 = titles(build_buttons(&[c, a, b], 1));
        assert_eq!(order1, order2, "按钮顺序必须与前台窗口无关");
        assert_eq!(order1, vec!["B", "C", "A"], "按可执行文件路径升序");
    }

    /// 重启后 PID 全部变化，按钮顺序必须保持。
    #[test]
    fn button_order_survives_pid_changes() {
        let first = build_buttons(&[
            rec_exe(10, 500, "记事本", r"C:\Windows\System32\notepad.exe"),
            rec_exe(11, 700, "计算器", r"C:\Windows\System32\calc.exe"),
        ], 1);
        let second = build_buttons(&[
            rec_exe(10, 900, "记事本", r"C:\Windows\System32\notepad.exe"),
            rec_exe(11, 800, "计算器", r"C:\Windows\System32\calc.exe"),
        ], 1);
        let titles = |btns: &[Button]| -> Vec<String> {
            btns.iter().map(|b| b.title.clone()).collect()
        };
        assert_eq!(titles(&first), titles(&second), "PID 变化不得重排");
        assert_eq!(titles(&first), vec!["计算器", "记事本"]);
    }

    /// 取不到 exe 时按标题排，且排在已知路径之后。
    #[test]
    fn unknown_exe_sorts_after_known_paths() {
        let btns = build_buttons(&[rec(11, 400, "a"), rec_exe(10, 500, "z", r"C:\z.exe")], 1);
        assert_eq!(btns[0].title, "z");
        assert_eq!(btns[1].title, "a");
    }

    #[test]
    fn caps_buttons_and_windows_per_button() {
        let mut recs = Vec::new();
        for i in 0..(MAX_BUTTONS as isize + 10) {
            recs.push(rec(i, (i as u32) + 1000, "W"));
        }
        assert_eq!(build_buttons(&recs, 1).len(), MAX_BUTTONS);

        let many: Vec<WindowRec> = (0..(MAX_WINDOWS_PER_BUTTON as isize + 5))
            .map(|i| rec(i, 7, "同一个进程"))
            .collect();
        let btns = build_buttons(&many, 1);
        assert_eq!(btns.len(), 1);
        assert_eq!(btns[0].windows.len(), MAX_WINDOWS_PER_BUTTON);
    }

    #[test]
    fn empty_input_yields_no_buttons() {
        assert!(build_buttons(&[], 1).is_empty());
    }

    #[test]
    fn carries_the_process_image_path_for_icons() {
        let mut r = rec(10, 500, "记事本");
        r.exe = Some(std::path::PathBuf::from(r"C:\Windows\System32\notepad.exe"));
        let btns = build_buttons(&[r], 1);
        assert_eq!(btns.len(), 1);
        assert!(btns[0].exe.is_some(), "按钮必须带上图标来源");
    }

    /// GDI+ 辅助窗口按标题或类名剔除，正常窗口不受影响。
    #[test]
    fn gdi_helper_windows_are_dropped() {
        assert!(is_gdi_helper("GDI+ Window (QQ.exe)", "GDI+ Hook Window Class"));
        assert!(is_gdi_helper("GDI+ Window (crashpad_handler.exe)", "AnyClass"));
        assert!(!is_gdi_helper("QQ", "Chrome_WidgetWin_1"));
        assert!(!is_gdi_helper("GDI+ 画板", "Notepad"));
    }

    /// 屏幕外的存根窗口被剔除，最小化的真实窗口照常保留。
    #[test]
    fn offscreen_stub_is_dropped_but_minimized_window_kept() {
        assert!(is_offscreen_stub(false, -31960, -31960), "屏幕外且未最小化＝存根");
        assert!(!is_offscreen_stub(true, -31960, -31960), "最小化窗口有自己的槽");
        assert!(!is_offscreen_stub(false, 800, 600), "屏内窗口不受影响");
        // 最小化窗口的存根矩形只有 160×28：尺寸判定同样不能吃掉它。
        assert!(!is_tiny_visible_stub(true, 160, 28), "最小化的应用窗口必须有按钮");
        assert!(is_tiny_visible_stub(false, 160, 28), "没最小化的窄条是浮层");
        assert!(is_tiny_visible_stub(false, 0, 0));
        assert!(!is_tiny_visible_stub(false, 800, 600));
    }

    /// 退到托盘的窗口：能被固定项认出来，但不是任务栏按钮。
    #[test]
    fn hidden_windows_mark_the_button_as_tray_only() {
        let own = 1;
        let mut hidden = rec(20, 400, "微信");
        hidden.visible = false;
        assert!(!is_taskbar_window(&hidden, own), "隐藏窗口不列任务栏按钮");
        assert!(is_tray_window(&hidden, own), "隐藏窗口要能认作运行中的托盘程序");
        let btns = build_buttons(&[hidden.clone()], own);
        assert_eq!(btns.len(), 1);
        assert!(btns[0].hidden, "整组不可见就是托盘组");
        assert!(btns[0].windows.is_empty(), "隐藏窗口不许当预览与点击目标");
        assert_eq!(btns[0].tray, vec![20], "隐藏窗口只记在唤回表里");
        // 组里出现一个可见窗口，按钮按可见组处理，隐藏窗口仍不进预览。
        let shown = rec(21, 400, "微信");
        let btns = build_buttons(&[hidden, shown], own);
        assert_eq!(btns.len(), 1);
        assert!(!btns[0].hidden, "有可见窗口就不再是托盘组");
        assert_eq!(btns[0].windows, vec![21], "预览只拿可见窗口");
        assert_eq!(btns[0].tray, vec![20], "隐藏窗口留在唤回表");
    }

    /// 应用名优先级：可见窗口标题 → exe 显示名 → exe 文件名。
    #[test]
    fn app_title_prefers_window_then_display_name_then_file_name() {
        let exe = std::path::PathBuf::from(r"C:\Apps\wechat.exe");
        assert_eq!(app_title(Some(" 文件资源管理器 "), Some("Windows 资源管理器"), Some(&exe)),
                   "文件资源管理器");
        assert_eq!(app_title(Some("   "), Some("WeChat"), Some(&exe)), "WeChat");
        assert_eq!(app_title(None, None, Some(&exe)), "wechat");
        assert_eq!(app_title(None, None, None), "");
    }

    /// 辅助窗口名不得成为按钮名：explorer 只剩不可见辅助窗口时不该有按钮。
    #[test]
    fn helper_window_names_never_become_button_titles() {
        let mut helper = rec(30, 600, "BluetoothNotificationAreaIconWindowClass");
        helper.visible = false;
        helper.class = "BluetoothNotificationAreaIconWindowClass".to_owned();
        helper.exe = Some(std::path::PathBuf::from(r"C:\Windows\explorer.exe"));
        helper.app_name = Some("Windows 资源管理器".to_owned());
        assert!(!is_tray_window(&helper, 1), "技术名辅助窗口不进候选池");
        assert!(!is_taskbar_window(&helper, 1));
        assert!(build_buttons(&[helper], 1).is_empty(), "没有应用窗口就不该造按钮");
        // explorer 的笔服务辅助窗口标题是 "EXPLORER"，同样不是应用名。
        let mut pen = rec(32, 602, "EXPLORER");
        pen.visible = false;
        pen.class = "TabletPenServiceHelperClass".to_owned();
        assert!(!is_tray_window(&pen, 1));
    }

    /// 退到托盘的程序：按钮名走 exe 显示名，不用辅助窗口标题。
    #[test]
    fn tray_only_button_takes_the_exe_display_name() {
        let mut hidden = rec(31, 601, "微信");
        hidden.visible = false;
        hidden.exe = Some(std::path::PathBuf::from(r"C:\Program Files\WeChat\WeChat.exe"));
        hidden.app_name = Some("WeChat".to_owned());
        let btns = build_buttons(&[hidden.clone()], 1);
        assert_eq!(btns.len(), 1);
        assert!(btns[0].hidden);
        assert_eq!(btns[0].title, "WeChat");
        // 版本信息读不到时退回可执行文件名。
        hidden.app_name = None;
        assert_eq!(build_buttons(&[hidden], 1)[0].title, "WeChat");
    }

    /// 桥线程窗口不计入候选，也不抢组名与组内窗口。
    #[test]
    fn bridge_thread_windows_stay_out_of_the_candidate_pool() {
        let mut bridge = rec(40, 700, "Tao Thread Event Target");
        bridge.class = "Tao Thread Event Target".to_owned();
        bridge.tool_window = true;
        assert!(!is_taskbar_window(&bridge, 1));
        assert!(!is_tray_window(&bridge, 1));
        // 无标题的工具窗同样不是候选：空标题本身就是技术名。
        let mut bare = rec(42, 700, "  ");
        bare.tool_window = true;
        assert!(!is_taskbar_window(&bare, 1));
        assert!(!is_tray_window(&bare, 1));
        let real = rec(41, 700, "OpenBitFun");
        let btns = build_buttons(&[bridge, real], 1);
        assert_eq!(btns.len(), 1);
        assert_eq!(btns[0].title, "OpenBitFun", "组名必须来自正常窗口");
        assert_eq!(btns[0].windows, vec![41]);
    }

    /// 带 APPWINDOW 的工具窗照旧进任务栏，真托盘窗口仍能唤回。
    #[test]
    fn app_window_flag_survives_the_helper_filter() {
        let mut tool = rec(50, 800, "工具窗");
        tool.tool_window = true;
        tool.app_window = true;
        assert!(is_taskbar_window(&tool, 1));
        let mut tray = rec(52, 801, "微信");
        tray.visible = false;
        assert!(is_tray_window(&tray, 1), "真正的托盘唤回窗口不受影响");
    }

    /// 只有会变成按钮的记录才需要 exe 显示名：版本信息读取不进枚举回调。
    #[test]
    fn only_button_feeders_need_the_exe_display_name() {
        let shown = rec_exe(60, 900, "记事本", r"C:\Windows\notepad.exe");
        assert!(feeds_button(&shown, 1), "可见应用窗口会变按钮");
        let hidden = {
            let mut r = rec_exe(61, 900, "记事本", r"C:\Windows\notepad.exe");
            r.visible = false;
            r
        };
        assert!(feeds_button(&hidden, 1), "托盘唤回窗口同样要组名");
        let mut own = rec_exe(62, 900, "记事本", r"C:\Windows\notepad.exe");
        own.pid = 1;
        assert!(!feeds_button(&own, 1), "本进程窗口不读显示名");
        let mut helper = rec_exe(63, 901, "MSCTFIME UI", r"C:\Windows\notepad.exe");
        helper.class = "MSCTFIME UI".to_owned();
        assert!(!feeds_button(&helper, 1), "技术名窗口不进按钮，也就不读显示名");
    }

    /// 版本信息读取链路：explorer.exe 一定有显示名，且不可能是文件名。
    #[test]
    #[cfg(windows)]
    fn exe_display_name_reads_version_info() {
        let exe = std::path::PathBuf::from(std::env::var("WINDIR").unwrap_or_default())
            .join("explorer.exe");
        if !exe.is_file() { return; }
        let name = exe_display_name(&exe).expect("explorer.exe 应带版本信息");
        assert!(!name.trim().is_empty());
        assert_ne!(name.to_ascii_lowercase(), "explorer");
        assert!(!name.chars().any(|c| c.is_control()), "{name}");
    }
}
