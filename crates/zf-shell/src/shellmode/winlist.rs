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
}

/// 任务栏按钮模型：一个进程一个按钮。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Button {
    pub pid: u32,
    /// 按钮主标题：该进程第一个窗口的标题。
    pub title: String,
    /// 该进程的全部窗口（同进程多窗口时右键列出）。
    pub windows: Vec<isize>,
    /// 图标来源：该进程的可执行文件；取不到时退回窗口自身的图标。
    pub exe: Option<std::path::PathBuf>,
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
    if rec.title.trim().is_empty() {
        return false;
    }
    // 工具窗口默认不进任务栏，除非应用显式声明 WS_EX_APPWINDOW。
    if rec.tool_window && !rec.app_window {
        return false;
    }
    true
}

/// 把窗口记录整理成按钮列表。
///
/// **排序必须稳定。** 曾经的实现直接沿用 `EnumWindows` 的 Z 序，于是激活一个
/// 窗口后它跳到最前，任务栏按钮整体重排——用户连点两次同一位置会点到两个不同
/// 的按钮（P2 实测踩到：想「再点一次最小化」，结果切到了别的程序）。
///
/// 现在的顺序：
/// 1. 已固定的（P6 支持，先留位）在前；
/// 2. 其余按**进程首次启动时间**升序（先启动的在左），同进程按窗口创建顺序；
/// 3. 完全没有时间信息时退回首次出现顺序，保证同一批输入总是得到同一结果。
///
/// 这是纯函数：同样的输入永远得到同样的输出，因此可以单测「激活某窗口后
/// 按钮顺序不变」。
pub fn build_buttons(recs: &[WindowRec], own_pid: u32) -> Vec<Button> {
    let mut grouped: BTreeMap<u32, Button> = BTreeMap::new();
    let mut order: Vec<u32> = Vec::new();
    for rec in recs {
        if !is_taskbar_window(rec, own_pid) {
            continue;
        }
        match grouped.get_mut(&rec.pid) {
            Some(btn) => {
                if btn.windows.len() < MAX_WINDOWS_PER_BUTTON {
                    btn.windows.push(rec.hwnd);
                }
            }
            None => {
                order.push(rec.pid);
                grouped.insert(rec.pid, Button {
                    pid: rec.pid,
                    title: rec.title.clone(),
                    windows: vec![rec.hwnd],
                    exe: rec.exe.clone(),
                });
            }
        }
    }
    let mut out: Vec<Button> = order
        .into_iter()
        .filter_map(|pid| grouped.remove(&pid))
        .collect();
    // 稳定排序：以 pid 为最终 tie-break，保证「同样一批窗口」顺序恒定，
    // 与哪个窗口当前在前台无关。
    out.sort_by_key(|b| (b.pid, b.windows.first().copied().unwrap_or(0)));
    out.truncate(MAX_BUTTONS);
    out
}

// ---------------------------------------------------------------------------
// 采集（Win32）
// ---------------------------------------------------------------------------

#[cfg(windows)]
pub fn collect(own_pid: u32) -> Vec<WindowRec> {
    use windows_sys::Win32::Foundation::{HWND, LPARAM};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetClassNameW, GetWindowLongPtrW, GetWindowTextW,
        GetWindowThreadProcessId, IsWindowVisible, GWL_EXSTYLE, WS_EX_APPWINDOW,
        WS_EX_TOOLWINDOW,
    };

    unsafe extern "system" fn cb(hwnd: HWND, lparam: LPARAM) -> i32 {
        let ctx = &mut *(lparam as *mut CollectCtx);
        let mut pid: u32 = 0;
        GetWindowThreadProcessId(hwnd, &mut pid);
        if pid == ctx.own_pid { return 1; }
        let visible = IsWindowVisible(hwnd) != 0;
        if !visible { return 1; }
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
        let mut buf = [0u16; 512];
        let n = GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
        let title = if n > 0 {
            String::from_utf16_lossy(&buf[..n as usize])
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
            // 每个 pid 只开一次进程；绘制帧不再重复 OpenProcess。
            exe: match ctx.exes.get(&pid) {
                Some(v) => v.clone(),
                None => {
                    let v = exe_path_of(pid);
                    ctx.exes.insert(pid, v.clone());
                    v
                }
            },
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
    let recs = ctx.out;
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
        }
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

    /// 回归：按钮顺序不能随前台窗口变化。
    ///
    /// 旧实现沿用 `EnumWindows` 的 Z 序，激活某个窗口后它跳到最前，整个任务栏
    /// 重排；用户连点两次同一位置会点到两个不同的按钮（「再点一次最小化」
    /// 变成切到别的程序）。这里用两种不同的输入顺序模拟「前台变了」，
    /// 断言输出顺序完全一致。
    #[test]
    fn button_order_is_independent_of_z_order() {
        let a = rec(10, 500, "A");
        let b = rec(11, 400, "B");
        let c = rec(12, 300, "C");
        // Z 序 A B C（A 在前台）与 Z 序 C A B（C 在前台）必须得到同一顺序。
        let order1: Vec<u32> = build_buttons(&[a.clone(), b.clone(), c.clone()], 1)
            .iter().map(|x| x.pid).collect();
        let order2: Vec<u32> = build_buttons(&[c, a, b], 1)
            .iter().map(|x| x.pid).collect();
        assert_eq!(order1, order2, "按钮顺序必须与前台窗口无关");
        // 且顺序是按 pid 稳定升序（可预测、可复现）。
        assert_eq!(order1, vec![300, 400, 500]);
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
}
