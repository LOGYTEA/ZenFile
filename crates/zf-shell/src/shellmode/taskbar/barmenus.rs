//! 任务栏三套右键菜单：数据表、几何、独立视口渲染与勾选状态持久化。
//!
//! 菜单与面板同源：圆角卡片走 `panels` 的 `R_*` 阶梯，外圈三层半透明底做
//! 分层阴影；命中与绘制共用 `rows()` 算出的行矩形，独立视口贴任务栏上沿展开。

use egui::{pos2, vec2, CornerRadius, FontId, Pos2, Rect, Stroke, Vec2};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use super::panels::{R_CARD, R_ROW};
use crate::monoicons::{MonoIcon, MonoIconCache};
use crate::theme::Theme;

/// 菜单宽度：容纳最长一项「网络适配器疑难解答」而不折行。
pub const MENU_W: f32 = 236.0;
/// 行高与分隔线高：与资源管理器右键菜单同一行密度。
const ROW_H: f32 = 28.0;
const SEP_H: f32 = 9.0;
const PAD: f32 = 4.0;
/// 子菜单与主菜单的水平间隙。
const SUB_GAP: f32 = 2.0;
/// 卡片四周留给阴影的边距：窗口比卡片大一圈，阴影才不会被裁掉。
const SHADOW: f32 = 6.0;
/// 菜单底边与任务栏上沿的间隙。
const BAR_GAP: f32 = 6.0;
/// 展开 160ms 淡入并上浮 6px，收起 120ms 淡出。
pub const MENU_IN: f32 = 0.16;
pub const MENU_OUT: f32 = 0.12;
pub const MENU_RISE: f32 = 6.0;
const MENU_KEY: &str = "zf-bar-menu";
const MENU_TITLE: &str = "ZenFile 菜单";
const SUB_KEY: &str = "zf-bar-submenu";

/// 窗口排布方式：层叠 / 堆叠 / 并排。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Arrange { Cascade, Stacked, SideBySide }

/// 固定项菜单的动作：目标由打开菜单时记下的路径提供，项本身保持定长。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PinAct { Open, NewWindow, Unpin }

/// 运行窗口菜单的动作：句柄由打开菜单时记下，项本身保持定长。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum WinAct { Restore, Minimize, Close }

/// 菜单项的动作：每一档都要么真的有系统目标，要么是本程序内的开关。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Act {
    /// `launch::open`：URI、控制面板项与 exe 都走这里。
    Open(&'static str),
    /// 带参数启动（ShellExecuteW 的 lpParameters）。
    Run(&'static str, &'static str),
    /// 勾选项：键名与 `Flags` 字段一一对应。
    Toggle(&'static str),
    /// 子菜单。
    Sub(&'static [Item]),
    /// 顶层窗口排布。
    Arrange(Arrange),
    /// 终端：优先 Windows Terminal，缺失退回 PowerShell。
    Terminal { admin: bool },
    /// 电源命令，复用开始菜单电源弹层的执行路径。
    Power(&'static str),
    /// 显示桌面。
    Desktop,
    /// 固定项动作：路径来自菜单上下文。
    Pin(PinAct),
    /// 运行窗口动作：句柄来自菜单上下文。
    Window(WinAct),
    /// 分隔线。
    Sep,
}

impl Act {
    /// 可执行目标；分隔线、子菜单与勾选项没有目标。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn target(self) -> Option<&'static str> {
        match self {
            Act::Open(t) | Act::Run(t, _) => Some(t),
            Act::Terminal { .. } => Some(terminal_target(wt_installed())),
            Act::Power(mode) => Some(mode),
            // 窗口动作没有外部目标，落地靠菜单上下文里的句柄。
            Act::Window(_) => None,
            _ => None,
        }
    }
}

/// 一行菜单项；外观由动作决定（勾选 / 箭头 / 分隔线），不另存字段。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Item {
    pub label: &'static str,
    pub act: Act,
}

/// 菜单集合：任务栏空白处、开始键、网络、音量、电池、固定项与运行窗口。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum MenuId { Bar, Start, Net, Volume, Battery, Pin, Window }

const fn item(label: &'static str, act: Act) -> Item { Item { label, act } }

const SEP: Item = item("", Act::Sep);

/// Win+X 的关机子菜单。
pub const POWER_ITEMS: &[Item] = &[
    item("注销", Act::Power("/l")),
    item("睡眠", Act::Run("rundll32.exe", "powrprof.dll,SetSuspendState 0,1,0")),
    item("关机", Act::Power("/s")),
    item("重启", Act::Power("/r")),
];

/// 任务栏空白处。
pub const BAR_ITEMS: &[Item] = &[
    item("任务栏设置", Act::Open("zenfile:settings:taskbar")),
    item("任务管理器", Act::Open("taskmgr.exe")),
    SEP,
    item("锁定任务栏", Act::Toggle("lock_taskbar")),
    item("显示搜索框", Act::Toggle("show_search")),
    item("显示任务视图按钮", Act::Toggle("show_taskview")),
    SEP,
    item("层叠窗口", Act::Arrange(Arrange::Cascade)),
    item("堆叠显示窗口", Act::Arrange(Arrange::Stacked)),
    item("并排显示窗口", Act::Arrange(Arrange::SideBySide)),
    SEP,
    item("显示桌面", Act::Desktop),
];

/// 网络图标。
pub const NET_ITEMS: &[Item] = &[
    item("打开网络连接", Act::Open("ncpa.cpl")),
    item("网络和 Internet 设置", Act::Open("ms-settings:network")),
    item("网络适配器疑难解答", Act::Run("msdt.exe", "/id NetworkDiagnosticsNetworkAdapter")),
];

/// 音量图标。
pub const VOLUME_ITEMS: &[Item] = &[
    item("打开音量合成器", Act::Open("sndvol.exe")),
    item("声音设置", Act::Open("ms-settings:sound")),
    item("播放设备", Act::Open("mmsys.cpl")),
];

/// 电池图标。
pub const BATTERY_ITEMS: &[Item] = &[
    item("电源和电池设置", Act::Open("ms-settings:batterysaver")),
    item("电源选项", Act::Open("powercfg.cpl")),
    item("节能模式", Act::Toggle("saver")),
];

/// 固定项：只放能真正执行的项，路径由菜单上下文提供，末尾是运行时的窗口动作。
pub const PIN_ITEMS: &[Item] = &[
    item("打开", Act::Pin(PinAct::Open)),
    item("新窗口", Act::Pin(PinAct::NewWindow)),
    SEP,
    item("从任务栏取消固定", Act::Pin(PinAct::Unpin)),
    SEP,
    item("关闭窗口", Act::Window(WinAct::Close)),
];

/// 运行窗口：只放能真正执行的项，句柄由菜单上下文提供。
pub const WINDOW_ITEMS: &[Item] = &[
    item("还原窗口", Act::Window(WinAct::Restore)),
    item("最小化", Act::Window(WinAct::Minimize)),
    SEP,
    item("关闭窗口", Act::Window(WinAct::Close)),
];

/// 开始键（Win+X）。
pub const START_ITEMS: &[Item] = &[
    item("应用和功能", Act::Open("ms-settings:appsfeatures")),
    item("电源选项", Act::Open("powercfg.cpl")),
    SEP,
    item("事件查看器", Act::Open("eventvwr.msc")),
    item("系统", Act::Open("ms-settings:about")),
    item("设备管理器", Act::Open("devmgmt.msc")),
    item("网络连接", Act::Open("ncpa.cpl")),
    item("磁盘管理", Act::Open("diskmgmt.msc")),
    item("计算机管理", Act::Open("compmgmt.msc")),
    SEP,
    item("终端", Act::Terminal { admin: false }),
    item("终端(管理员)", Act::Terminal { admin: true }),
    item("任务管理器", Act::Open("taskmgr.exe")),
    item("设置", Act::Open("ms-settings:")),
    item("文件资源管理器", Act::Open("explorer.exe")),
    item("搜索", Act::Open("ms-search:")),
    item("运行", Act::Run("rundll32.exe", "shell32.dll,#61")),
    SEP,
    item("关机或注销", Act::Sub(POWER_ITEMS)),
];

impl MenuId {
    pub fn items(self) -> &'static [Item] {
        match self {
            MenuId::Bar => BAR_ITEMS,
            MenuId::Start => START_ITEMS,
            MenuId::Net => NET_ITEMS,
            MenuId::Volume => VOLUME_ITEMS,
            MenuId::Battery => BATTERY_ITEMS,
            MenuId::Pin => PIN_ITEMS,
            MenuId::Window => WINDOW_ITEMS,
        }
    }
}

// 勾选状态

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Flags {
    pub lock_taskbar: bool,
    pub show_search: bool,
    pub show_taskview: bool,
    pub saver: bool,
    /// 点击固定图标时唤回已运行（含退到托盘）的窗口，默认按系统规则走。
    pub pin_restore: bool,
    /// 中键关闭的作用范围：0 当前窗口、1 该进程全部窗口、2 整棵进程树。
    pub close_scope: u8,
}

impl Default for Flags {
    fn default() -> Self {
        Self { lock_taskbar: false, show_search: true, show_taskview: true, saver: false,
               pin_restore: true, close_scope: 0 }
    }
}

impl Flags {
    /// 勾选项键 → 当前值；未知键按关闭处理。
    fn get(self, key: &str) -> bool {
        match key {
            "lock_taskbar" => self.lock_taskbar,
            "show_search" => self.show_search,
            "show_taskview" => self.show_taskview,
            "saver" => self.saver,
            "pin_restore" => self.pin_restore,
            _ => false,
        }
    }

    /// 写一个键；未知键不动任何字段。
    fn set(&mut self, key: &str, on: bool) {
        match key {
            "lock_taskbar" => self.lock_taskbar = on,
            "show_search" => self.show_search = on,
            "show_taskview" => self.show_taskview = on,
            "saver" => self.saver = on,
            "pin_restore" => self.pin_restore = on,
            _ => {}
        }
    }
}

/// 与 `pinned.json` 同目录的一份小配置，不另起配置框架。
pub const FLAG_FILE: &str = "barmenu.json";

fn flags_path() -> PathBuf {
    let base = std::env::var_os("APPDATA").map(PathBuf::from)
        .or_else(dirs::config_dir).unwrap_or_else(std::env::temp_dir);
    base.join(crate::edition::PRODUCT).join("shell").join(FLAG_FILE)
}

fn flags_cell() -> &'static Mutex<Option<Flags>> {
    static CELL: Mutex<Option<Flags>> = Mutex::new(None);
    &CELL
}

fn load_at(path: &Path) -> Flags {
    std::fs::read_to_string(path).ok()
        .and_then(|s| serde_json::from_str::<Flags>(&s).ok())
        .unwrap_or_default()
}

fn store_at(path: &Path, flags: Flags) -> bool {
    if let Some(dir) = path.parent() { let _ = std::fs::create_dir_all(dir); }
    serde_json::to_string_pretty(&flags).map(|s| std::fs::write(path, s).is_ok()).unwrap_or(false)
}

/// 进程内缓存的一份勾选状态。
pub fn flags() -> Flags {
    let cell = flags_cell();
    if let Some(v) = *cell.lock().unwrap_or_else(|e| e.into_inner()) { return v; }
    let v = load_at(&flags_path());
    *cell.lock().unwrap_or_else(|e| e.into_inner()) = Some(v);
    v
}

/// 某个勾选项的当前值，供任务栏绘制直接读。
pub fn flag_on(key: &str) -> bool { flags().get(key) }

/// 丢掉进程内缓存：设置页在另一个进程写的值，任务栏下一轮就能读到。
pub fn reload() {
    *flags_cell().lock().unwrap_or_else(|e| e.into_inner()) = None;
}

/// 写入后回读一次：返回值就是下次启动读到的值。
pub fn set_flag(key: &str, on: bool) -> Flags {
    let mut flags = flags();
    flags.set(key, on);
    let _ = store_at(&flags_path(), flags);
    *flags_cell().lock().unwrap_or_else(|e| e.into_inner()) = Some(flags);
    flags
}

/// 中键关闭的作用范围：0 当前窗口、1 该进程全部窗口、2 整棵进程树。
pub fn close_scope() -> u8 { flags().close_scope.min(2) }

/// 写作用范围并落盘，越界值按窗口处理。
pub fn set_close_scope(scope: u8) -> Flags {
    let mut flags = flags();
    flags.close_scope = scope.min(2);
    let _ = store_at(&flags_path(), flags);
    *flags_cell().lock().unwrap_or_else(|e| e.into_inner()) = Some(flags);
    flags
}

/// 中键结束：按设置的作用范围收尾，窗口走关闭消息、进程树走 TerminateProcess。
pub fn close_app(wins: &[isize], scope: u8) {
    close_scope_apply(wins, scope.min(2));
}

#[cfg(windows)]
fn close_scope_apply(wins: &[isize], scope: u8) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetWindowThreadProcessId, PostMessageW, WM_CLOSE};
    if wins.is_empty() { return; }
    if scope == 0 {
        if let Some(&h) = wins.first() { unsafe { PostMessageW(h as _, WM_CLOSE, 0, 0); } }
        return;
    }
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(wins[0] as _, &mut pid); }
    if scope == 1 {
        for &h in wins { unsafe { PostMessageW(h as _, WM_CLOSE, 0, 0); } }
        return;
    }
    for p in process_tree(pid) { terminate(p); }
}

#[cfg(not(windows))]
fn close_scope_apply(_wins: &[isize], _scope: u8) {}

/// 进程及其全部子孙：快照一次父子表，按父链展开。
#[cfg(windows)]
fn process_tree(root: u32) -> Vec<u32> {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };
    if root == 0 { return Vec::new(); }
    let snap = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snap == INVALID_HANDLE_VALUE { return vec![root]; }
    let mut pairs: Vec<(u32, u32)> = Vec::new();
    let mut pe: PROCESSENTRY32W = unsafe { std::mem::zeroed() };
    pe.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
    let mut ok = unsafe { Process32FirstW(snap, &mut pe) };
    while ok != 0 {
        pairs.push((pe.th32ProcessID, pe.th32ParentProcessID));
        ok = unsafe { Process32NextW(snap, &mut pe) };
    }
    unsafe { CloseHandle(snap); }
    let mut out = vec![root];
    let mut i = 0;
    while i < out.len() {
        let parent = out[i];
        for (pid, ppid) in &pairs {
            if *ppid == parent && *pid != parent && !out.contains(pid) { out.push(*pid); }
        }
        i += 1;
    }
    out
}

#[cfg(windows)]
fn terminate(pid: u32) {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{OpenProcess, TerminateProcess, PROCESS_TERMINATE};
    let handle = unsafe { OpenProcess(PROCESS_TERMINATE, 0, pid) };
    if handle.is_null() { return; }
    unsafe {
        TerminateProcess(handle, 0);
        CloseHandle(handle);
    }
}

// 几何

/// 满展开高度：上下留白 + 行高之和。
pub fn menu_h(items: &[Item]) -> f32 {
    PAD * 2.0 + items.iter()
        .map(|i| if matches!(i.act, Act::Sep) { SEP_H } else { ROW_H })
        .sum::<f32>()
}

/// 每项在卡片内的矩形：分隔线也占一行，命中时跳过。
pub fn rows(items: &[Item]) -> Vec<Rect> {
    let mut y = PAD;
    items.iter().map(|i| {
        let h = if matches!(i.act, Act::Sep) { SEP_H } else { ROW_H };
        let r = Rect::from_min_size(pos2(PAD, y), vec2(MENU_W - PAD * 2.0, h));
        y += h;
        r
    }).collect()
}

/// 卡片内落点对应的项；分隔线与留白返回 `None`。
#[cfg_attr(not(test), allow(dead_code))]
pub fn row_at(at: Pos2, items: &[Item]) -> Option<usize> {
    rows(items).iter().enumerate()
        .find(|(i, r)| r.contains(at) && !matches!(items[*i].act, Act::Sep))
        .map(|(i, _)| i)
}

/// 排布不足两个窗口时三项不可点；窗口动作在句柄组为空时不可点。
pub fn disabled(act: Act, can_arrange: bool, has_win: bool) -> bool {
    match act {
        Act::Arrange(_) => !can_arrange,
        Act::Window(_) => !has_win,
        _ => false,
    }
}

fn selectable(items: &[Item], i: usize, can_arrange: bool, has_win: bool) -> bool {
    !matches!(items.get(i).map(|x| x.act), None | Some(Act::Sep))
        && !items.get(i).is_some_and(|x| disabled(x.act, can_arrange, has_win))
}

/// 上下移动选中项：跳过分隔线与禁用项，两端循环。
pub fn step(sel: Option<usize>, items: &[Item], dir: i32, can_arrange: bool,
            has_win: bool) -> Option<usize> {
    let n = items.len();
    if n == 0 || dir == 0 { return sel.filter(|i| *i < n); }
    let mut i = sel.unwrap_or(if dir > 0 { n - 1 } else { 0 }) as i32;
    for _ in 0..n {
        i = (i + dir).rem_euclid(n as i32);
        if selectable(items, i as usize, can_arrange, has_win) { return Some(i as usize); }
    }
    None
}

/// 落点：水平贴锚点、垂直贴任务栏上沿之上，整块夹回工作区。
pub fn place(anchor_x: f32, bar_top: f32, size: Vec2, work: Option<Rect>) -> Pos2 {
    let (l, t, r, b) = match work {
        Some(w) => (w.left(), w.top(), w.right(), w.bottom()),
        None => (0.0, 0.0, f32::MAX, f32::MAX),
    };
    let x = (anchor_x - PAD).clamp(l, (r - size.x).max(l));
    let y = (bar_top - size.y - BAR_GAP).clamp(t, (b - size.y).max(t));
    pos2(x, y)
}

// 执行

/// 终端目标：装了 Windows Terminal 就用它，否则退回 PowerShell。
pub fn terminal_target(has_wt: bool) -> &'static str {
    if has_wt { "wt.exe" } else { "powershell.exe" }
}

fn wt_installed() -> bool {
    std::env::var_os("LOCALAPPDATA").map(PathBuf::from)
        .map(|p| p.join("Microsoft").join("WindowsApps").join("wt.exe").is_file())
        .unwrap_or(false)
}

fn toggle(key: &str) {
    let on = !flag_on(key);
    set_flag(key, on);
    // 节能模式要真的落到当前电源方案上，否则勾了等于没勾。
    if key == "saver" {
        let scheme = if on { SAVER_SCHEME } else { BALANCED_SCHEME };
        let _ = std::process::Command::new("powercfg").arg("/setactive").arg(scheme).spawn();
    }
}

const SAVER_SCHEME: &str = "a1841308-3541-4fab-bc81-f71556f20b4a";
const BALANCED_SCHEME: &str = "381b4222-f694-41f0-9685-ff5bb260df2e";

/// 设置入口解析：`zenfile:settings` 后可跟一个分区 `:taskbar`。
/// 返回值是（IPC 命令, 分区），分区由主窗口映射成设置页分区。
pub fn settings_target(target: &str) -> Option<(&str, Option<&str>)> {
    let cmd = target.strip_prefix("zenfile:")?;
    let (head, rest) = match cmd.split_once(':') {
        Some((h, r)) => (h, Some(r)),
        None => (cmd, None),
    };
    (head == "settings").then(|| (head, rest.filter(|s| !s.is_empty())))
}

/// 执行一个菜单项；子菜单与分隔线在这里是空操作。
pub fn apply(act: Act) {
    match act {
        Act::Open(t) => match settings_target(t) {
            // 设置走既有投递通道，分区名随命令一起送出。
            Some((cmd, section)) => {
                let full = match section { Some(s) => format!("{cmd}:{s}"), None => cmd.to_owned() };
                super::launch::open_settings(&full);
            }
            None => { super::launch::open(t); }
        },
        Act::Run(file, args) => { run(file, args); }
        Act::Terminal { admin } => {
            let t = terminal_target(wt_installed());
            if admin { elevate(t); } else { super::launch::open(t); }
        }
        Act::Toggle(key) => toggle(key),
        Act::Arrange(mode) => arrange(mode),
        Act::Power(mode) => {
            if let Err(e) = super::panels::power_action(mode) {
                crate::notify::push(format!("电源操作失败：{e}"), true);
            }
        }
        Act::Desktop => super::show_desktop(),
        Act::Sub(_) | Act::Sep | Act::Window(_) => {}
        // 固定项动作必须有上下文路径，落到 `deliver` 里执行。
        Act::Pin(_) => {}
    }
}

/// 命中的落地：固定项与窗口动作在自己的上下文里执行，取消固定只回报给任务栏。
fn deliver(act: Act, pin: Option<&str>, wins: &[isize]) -> Option<String> {
    match act {
        Act::Pin(PinAct::Unpin) => return pin.map(str::to_owned),
        // 「打开」与「新窗口」同走启动：已在运行就再开一个实例。
        Act::Pin(PinAct::Open | PinAct::NewWindow) => {
            if let Some(p) = pin { super::launch::open(p); }
        }
        Act::Window(kind) => window_action(kind, wins),
        other => apply(other),
    }
    None
}

/// 窗口动作：还原并前置、最小化、逐个投递关闭消息。
#[cfg(windows)]
fn window_action(kind: WinAct, wins: &[isize]) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        AllowSetForegroundWindow, GetWindowThreadProcessId, PostMessageW, SetForegroundWindow,
        ShowWindow, SW_MINIMIZE, SW_RESTORE, WM_CLOSE,
    };
    match kind {
        WinAct::Restore => {
            for &h in wins {
                unsafe { ShowWindow(h as _, SW_RESTORE); }
            }
            // 只让首个句柄抢前台：同组其余仅还原，前台不随枚举顺序漂移。
            let Some(&target) = wins.first() else { return };
            let mut pid = 0u32;
            unsafe {
                GetWindowThreadProcessId(target as _, &mut pid);
                // 任务栏通常不是前台进程，先放行目标 pid，否则抢前台被前台锁拒绝。
                if pid == 0 || AllowSetForegroundWindow(pid) == 0 {
                    AllowSetForegroundWindow(u32::MAX);
                }
                SetForegroundWindow(target as _);
            }
        }
        WinAct::Minimize => {
            for &h in wins { unsafe { ShowWindow(h as _, SW_MINIMIZE); } }
        }
        WinAct::Close => {
            for &h in wins { unsafe { PostMessageW(h as _, WM_CLOSE, 0, 0); } }
        }
    }
}

#[cfg(not(windows))]
fn window_action(_kind: WinAct, _wins: &[isize]) {}

#[cfg(windows)]
fn run(file: &str, args: &str) -> bool {
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    let verb = crate::shellmode::wide("open");
    let target = crate::shellmode::wide(file);
    let params = crate::shellmode::wide(args);
    unsafe {
        ShellExecuteW(std::ptr::null_mut(), verb.as_ptr(), target.as_ptr(), params.as_ptr(),
                      std::ptr::null(), SW_SHOWNORMAL) as isize > 32
    }
}

#[cfg(not(windows))]
fn run(_file: &str, _args: &str) -> bool { false }

#[cfg(windows)]
fn elevate(target: &str) -> bool {
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    let verb = crate::shellmode::wide("runas");
    let path = crate::shellmode::wide(target);
    unsafe {
        ShellExecuteW(std::ptr::null_mut(), verb.as_ptr(), path.as_ptr(), std::ptr::null(),
                      std::ptr::null(), SW_SHOWNORMAL) as isize > 32
    }
}

#[cfg(not(windows))]
fn elevate(_target: &str) -> bool { false }

// 窗口排布

/// 三种排布的目标矩形：`work` 是工作区物理像素，返回与传入窗口一一对应。
pub fn arrange_rects(mode: Arrange, n: usize, work: (i32, i32, i32, i32))
    -> Vec<(i32, i32, i32, i32)> {
    let (l, t, r, b) = work;
    let (w, h) = ((r - l).max(1), (b - t).max(1));
    if n == 0 { return Vec::new(); }
    let n32 = n as i32;
    (0..n).map(|i| {
        let i = i as i32;
        match mode {
            // 层叠：保持同一尺寸，逐个右下错开，越界后回到起点重排。
            Arrange::Cascade => {
                let (cw, ch) = (w * 2 / 3, h * 2 / 3);
                let (mx, my) = ((w - cw).max(1), (h - ch).max(1));
                let step = 28;
                let cols = (mx / step).max(1) + 1;
                let (dx, dy) = ((i % cols) * step, (i / cols) * step);
                (l + dx % mx.max(1), t + dy % my.max(1), cw, ch)
            }
            // 堆叠：等高横条，横向满宽。
            Arrange::Stacked => {
                let top = t + h * i / n32;
                let bottom = t + h * (i + 1) / n32;
                (l, top, w, (bottom - top).max(1))
            }
            // 并排：等宽竖列，纵向满高。
            Arrange::SideBySide => {
                let left = l + w * i / n32;
                let right = l + w * (i + 1) / n32;
                (left, t, (right - left).max(1), h)
            }
        }
    }).collect()
}

/// 对当前可见顶层窗口做排布：枚举复用 `winlist`，只发 `ShowWindow`+`SetWindowPos`。
#[cfg(windows)]
fn arrange(mode: Arrange) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        IsIconic, SetWindowPos, ShowWindow, HWND_TOP, SWP_NOACTIVATE, SWP_NOZORDER, SW_RESTORE,
    };
    let Some((l, t, r, b)) = super::trayfly::work_area() else { return };
    let own = std::process::id();
    let hwnds: Vec<isize> = super::winlist::collect(own).into_iter()
        .filter(|rec| super::winlist::is_taskbar_window(rec, own))
        .map(|rec| rec.hwnd)
        .collect();
    let work = (l as i32, t as i32, r as i32, b as i32);
    for (hwnd, (x, y, w, h)) in hwnds.iter().zip(arrange_rects(mode, hwnds.len(), work)) {
        unsafe {
            if IsIconic(*hwnd as _) != 0 { ShowWindow(*hwnd as _, SW_RESTORE); }
            SetWindowPos(*hwnd as _, HWND_TOP, x, y, w, h,
                         SWP_NOACTIVATE | SWP_NOZORDER);
        }
    }
    crate::shellmode::guard::log(&format!("taskbar: arrange {:?} windows={}", mode, hwnds.len()));
}

#[cfg(not(windows))]
fn arrange(_mode: Arrange) {}

// 渲染

struct Open {
    id: MenuId,
    /// 锚点横坐标，逻辑点。
    anchor: f32,
}

#[derive(Default)]
pub struct Menus {
    open: Option<Open>,
    /// 固定项菜单的目标路径：菜单项表定长，目标随这一次打开保存。
    pin: Option<String>,
    /// 运行窗口菜单的句柄组：同样随这一次打开保存，换菜单即清空。
    wins: Vec<isize>,
    /// 逻辑打开态；关闭后保留 `open` 到淡出走完。
    visible: bool,
    t: f32,
    sub_t: f32,
    sel: Option<usize>,
    /// 上一帧是否按下：右键与左键都要能点外面关掉菜单。
    was_down: bool,
    /// 测试注入的指针状态：真实全局按键会让无头测试随机器状态漂移。
    #[cfg(test)]
    probe: Option<(bool, Option<egui::Pos2>)>,
}

impl Menus {
    /// 锚点在屏幕物理像素；同位置重复打开会重放淡入。
    pub fn open(&mut self, ctx: &egui::Context, id: MenuId, anchor_px: f32) {
        let ppp = ctx.pixels_per_point().max(0.01);
        crate::anim::snap(ctx, MENU_KEY, 0.0);
        crate::anim::snap(ctx, SUB_KEY, 0.0);
        self.t = 0.0;
        self.sub_t = 0.0;
        self.sel = None;
        self.open = Some(Open { id, anchor: anchor_px / ppp });
        self.pin = None;
        self.wins.clear();
        self.visible = true;
        // 打开菜单的那一次按下算已处理，否则它会把自己当外部点击立刻关掉。
        self.was_down = true;
        ctx.request_repaint();
    }

    /// 固定项右键：记下目标路径与本次运行窗口的句柄组，再按普通菜单展开。
    pub fn open_pin(&mut self, ctx: &egui::Context, path: String, wins: Vec<isize>,
                    anchor_px: f32) {
        self.open(ctx, MenuId::Pin, anchor_px);
        self.pin = Some(path);
        self.wins = wins;
    }

    /// 本次固定项菜单的目标路径；无上下文时为 `None`。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn pin_path(&self) -> Option<&str> { self.pin.as_deref() }

    /// 运行窗口右键：记下这一组句柄再按普通菜单展开，菜单项本身仍是定长表。
    pub fn open_window(&mut self, ctx: &egui::Context, wins: Vec<isize>, anchor_px: f32) {
        self.open(ctx, MenuId::Window, anchor_px);
        self.wins = wins;
    }

    /// 本次窗口菜单的句柄组；无上下文时为空。
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn win_handles(&self) -> &[isize] { &self.wins }

    pub fn is_open(&self) -> bool { self.visible }

    /// 从任务栏根视口调用；`can_arrange` 为真时排布三项才可点。
    /// 返回要在任务栏落地的取消固定路径，其余动作在这里就地执行。
    pub fn show(&mut self, ctx: &egui::Context, bar_rect: (f32, f32, f32, f32),
                theme: &Theme, icons: &mut MonoIconCache, can_arrange: bool) -> Option<String> {
        let Some(open) = self.open.as_ref() else {
            crate::popup::reset(ctx, MENU_KEY);
            crate::popup::reset(ctx, SUB_KEY);
            return None;
        };
        let (id, anchor) = (open.id, open.anchor);
        self.t = crate::anim::number(ctx, MENU_KEY, if self.visible { 1.0 } else { 0.0 },
                                     if self.visible { MENU_IN } else { MENU_OUT });
        // 只有关闭后的淡出到零才收摊：打开首帧 t 从 0 起步是淡入起点，不是已关闭。
        if !self.visible && self.t <= 0.004 {
            self.open = None;
            self.pin = None;
            self.wins.clear();
            self.sel = None;
            self.was_down = false;
            crate::popup::reset(ctx, MENU_KEY);
            crate::popup::reset(ctx, SUB_KEY);
            return None;
        }
        let items = id.items();
        // 窗口动作可点与否只看这一次打开时有没有句柄组。
        let has_win = !self.wins.is_empty();
        let sel = self.sel.filter(|i| *i < items.len());
        let sub = sel.and_then(|i| match items[i].act { Act::Sub(s) => Some(s), _ => None });
        self.sub_t = crate::anim::number(ctx, SUB_KEY, if sub.is_some() { 1.0 } else { 0.0 },
                                          if sub.is_some() { MENU_IN } else { MENU_OUT });
        // 子菜单首帧 sub_t 同为淡入起点，只影响可见度与宽度，不参与关闭判定。
        let sub_shown = sub.is_some() && self.sub_t > 0.004;
        let t = self.t;
        let sub_t = self.sub_t;

        let ppp = ctx.pixels_per_point().max(0.01);
        let width = MENU_W * if sub_shown { 2.0 } else { 1.0 }
            + if sub_shown { SUB_GAP } else { 0.0 } + SHADOW * 2.0;
        let size = vec2(width, menu_h(items) + SHADOW * 2.0);
        let work = super::trayfly::work_area_pt(ppp).map(|(l, tp, r, b)|
            Rect::from_min_max(pos2(l, tp), pos2(r, b)));
        let at = place(anchor, bar_rect.1 / ppp, size, work);
        // 立即视口的位置吃逻辑点，外部命中的指针吃物理像素。
        let screen = Rect::from_min_size(pos2(at.x * ppp, at.y * ppp), size * ppp);

        #[cfg(test)]
        let (down, cursor) = self.probe.unwrap_or((super::lbutton_down() || rbutton_down(),
                                                  super::cursor_now()));
        #[cfg(not(test))]
        let (down, cursor) = (super::lbutton_down() || rbutton_down(), super::cursor_now());
        if down && !self.was_down && !cursor.is_some_and(|p| screen.contains(p)) {
            self.visible = false;
        }
        self.was_down = down;
        if self.visible {
            // 菜单开着就要续帧：外部按下沿与悬停动画都靠根视口轮询。
            ctx.request_repaint_after(std::time::Duration::from_millis(16));
        }

        // 淡出期间仍算打开，淡完由上面的收摊分支 reset；不再把 want 写死。
        let gate = crate::popup::frame(ctx, MENU_KEY, self.visible || self.t > 0.004);
        let builder = egui::ViewportBuilder::default()
            .with_title(MENU_TITLE)
            .with_decorations(false)
            .with_resizable(false)
            .with_inner_size([size.x, size.y])
            .with_min_inner_size([size.x, size.y])
            .with_max_inner_size([size.x, size.y])
            .with_position([at.x, at.y])
            .with_always_on_top()
            .with_taskbar(false)
            .with_visible(gate.visible);
        let mut sel_out = sel;
        let mut hit: Option<Act> = None;
        let mut close = false;
        ctx.show_viewport_immediate(
            egui::ViewportId::from_hash_of(MENU_KEY),
            builder,
            |vctx, class| {
                if class == egui::ViewportClass::Embedded { return; }
                // 键盘可用要求菜单自己拿到焦点；只在真正上屏那一帧抢一次。
                if gate.just_shown {
                    vctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                    take_foreground(MENU_TITLE);
                }
                if vctx.input(|i| i.key_pressed(egui::Key::Escape)) { close = true; }
                for (key, dir) in [(egui::Key::ArrowDown, 1), (egui::Key::ArrowUp, -1)] {
                    if vctx.input(|i| i.key_pressed(key)) {
                        sel_out = step(sel_out, items, dir, can_arrange, has_win);
                    }
                }
                egui::CentralPanel::default()
                    .frame(egui::Frame::NONE.fill(theme.popup))
                    .show(vctx, |ui| {
                        let full = ui.max_rect();
                        ui.painter().rect_filled(full, CornerRadius::ZERO, theme.popup);
                        let card = Rect::from_min_size(pos2(SHADOW, SHADOW), vec2(MENU_W, menu_h(items)));
                        card_shadow(ui.painter(), card, theme, t);
                        super::panels::panel_card(ui.painter(), card, R_CARD,
                                                  crate::anim::dim(theme.popup, t),
                                                  crate::anim::dim(theme.control_border, t));
                        let rects = rows(items);
                        for (i, it) in items.iter().enumerate() {
                            let Some(local) = rects.get(i) else { break };
                            let r = crate::anim::rise(local.translate(card.min.to_vec2()), t, MENU_RISE);
                            if matches!(it.act, Act::Sep) {
                                ui.painter().hline(r.x_range().shrink(8.0), r.center().y,
                                                   Stroke::new(1.0_f32, crate::anim::dim(theme.divider, t)));
                                continue;
                            }
                            let (hovered, clicked) = row_widget(
                                ui, icons, theme, r, it, ("menu", i), t, sel_out == Some(i),
                                !disabled(it.act, can_arrange, has_win));
                            if hovered { sel_out = Some(i); }
                            if clicked.is_some() { hit = clicked; }
                        }
                        let Some(sub) = sub else { return };
                        let up = sel.and_then(|i| rects.get(i)).map_or(PAD, |r| r.top());
                        let top = up.clamp(PAD, (menu_h(items) - menu_h(sub)).max(PAD));
                        let sub_card = Rect::from_min_size(
                            pos2(card.right() + SUB_GAP, card.top() + top),
                            vec2(MENU_W, menu_h(sub)));
                        card_shadow(ui.painter(), sub_card, theme, sub_t);
                        super::panels::panel_card(ui.painter(), sub_card, R_CARD,
                                                  crate::anim::dim(theme.popup, sub_t),
                                                  crate::anim::dim(theme.control_border, sub_t));
                        let sub_rows = rows(sub);
                        for (i, it) in sub.iter().enumerate() {
                            let Some(local) = sub_rows.get(i) else { break };
                            let r = crate::anim::rise(local.translate(sub_card.min.to_vec2()),
                                                      sub_t, MENU_RISE);
                            if matches!(it.act, Act::Sep) { continue; }
                            let (_, clicked) = row_widget(ui, icons, theme, r, it, ("sub", i),
                                                          sub_t, false, true);
                            if clicked.is_some() { hit = clicked; }
                        }
                    });
                if vctx.input(|i| i.key_pressed(egui::Key::Enter)) {
                    if let Some(i) = sel_out {
                        if let Some(it) = items.get(i) { hit = Some(it.act); }
                    }
                }
            },
        );
        self.sel = sel_out;
        let mut unpin = None;
        if let Some(act) = hit {
            if !matches!(act, Act::Sub(_)) { self.visible = false; }
            unpin = deliver(act, self.pin.as_deref(), &self.wins);
        }
        if close { self.visible = false; }
        unpin
    }
}

#[cfg(windows)]
fn rbutton_down() -> bool {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_RBUTTON};
    (unsafe { GetAsyncKeyState(VK_RBUTTON as i32) } as u16) & 0x8000 != 0
}

/// 菜单第一次上屏时夺一次前台：不夺的话第一次点击只用于激活窗口，菜单项点不动。
#[cfg(windows)]
fn take_foreground(title: &str) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{FindWindowW, SetForegroundWindow};
    let t = crate::shellmode::wide(title);
    let h = unsafe { FindWindowW(std::ptr::null(), t.as_ptr()) };
    if !h.is_null() { unsafe { SetForegroundWindow(h); } }
}

#[cfg(not(windows))]
fn take_foreground(_title: &str) {}

#[cfg(not(windows))]
fn rbutton_down() -> bool { false }

/// 分层阴影：三层外扩的半透明圆角底，与卡片同一圆角档位。
fn card_shadow(p: &egui::Painter, card: Rect, theme: &Theme, t: f32) {
    for (grow, a) in [(4.0, 0.10), (2.5, 0.14), (1.0, 0.18)] {
        p.rect_filled(card.expand(grow), CornerRadius::same(R_CARD),
                      crate::anim::dim(theme.shadow, a * t));
    }
}

/// 一行：悬停底、勾选标记、子菜单箭头与文字；返回（是否悬停，点击的动作）。
fn row_widget(ui: &egui::Ui, icons: &mut MonoIconCache, theme: &Theme, r: Rect,
              it: &Item, key: (&'static str, usize), alpha: f32, sel: bool, enabled: bool)
    -> (bool, Option<Act>) {
    let resp = ui.interact(r, ui.id().with(("zf-bar-menu-row", key.0, key.1)),
                           egui::Sense::click());
    let hover = resp.hovered() && enabled;
    let lit = crate::anim::fade(ui.ctx(), ("zf-bar-menu-lit", key.0, key.1), hover,
                                crate::anim::HOVER);
    let p = ui.painter();
    let base = if sel { 0.55 } else { 0.0 };
    let fill = lit.max(base);
    if fill > 0.004 {
        p.rect_filled(r, CornerRadius::same(R_ROW),
                      crate::anim::mix(theme.popup, theme.control_hover, fill * alpha));
    }
    let color = if !enabled { theme.text_faint }
                else if sel || lit > 0.5 { theme.text } else { theme.text_sub };
    let color = crate::anim::dim(color, alpha);
    let text = Rect::from_min_max(pos2(r.left() + 12.0, r.top()),
                                 pos2(r.right() - 24.0, r.bottom()));
    super::paint_label(p, text, pos2(text.left(), r.center().y), it.label,
                       FontId::proportional(11.5), color);
    let mark = pos2(r.right() - 12.0, r.center().y);
    match it.act {
        Act::Sub(_) => super::draw_icon(ui, icons, MonoIcon::ChevronRight, 12, color, mark),
        // 勾选标记用对勾字形；星形表示收藏，不能兼作启用状态。
        Act::Toggle(k) if flags().get(k) =>
            super::draw_icon(ui, icons, MonoIcon::Checkmark, 12,
                             crate::anim::dim(theme.accent, alpha), mark),
        _ => {}
    }
    (hover, (resp.clicked() && enabled).then_some(it.act))
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: [MenuId; 5] =
        [MenuId::Bar, MenuId::Start, MenuId::Net, MenuId::Volume, MenuId::Battery];

    fn is_system_file(t: &str) -> bool {
        let file = t.rsplit('/').next().unwrap_or(t);
        [".exe", ".cpl", ".msc"].iter().any(|e| file.ends_with(e))
    }

    /// 排布项没有外部目标，但必须有能落到窗口上的模式。
    fn can_arrange_target(mode: Arrange) -> bool {
        matches!(mode, Arrange::Cascade | Arrange::Stacked | Arrange::SideBySide)
    }

    /// 三套（这里含网络 / 音量 / 电池共五套）菜单都非空，每项都有可执行目标。
    #[test]
    fn every_menu_item_has_a_target() {
        for id in ALL {
            let items = id.items();
            assert!(items.len() >= 3, "{id:?} 菜单太短");
            for it in items {
                if matches!(it.act, Act::Sep) { continue; }
                assert!(!it.label.trim().is_empty(), "{id:?} 有空标签");
                match it.act {
                    Act::Toggle(k) => assert!(
                        matches!(k, "lock_taskbar" | "show_search" | "show_taskview" | "saver"),
                        "{k} 不是已持久化的勾选项"),
                    Act::Sub(sub) => assert!(!sub.is_empty(), "{:?} 子菜单为空", it.label),
                    Act::Arrange(mode) => assert!(can_arrange_target(mode), "{mode:?} 无人排布"),
                    Act::Desktop => {}
                    _ => {
                        let t = it.act.target().expect("非分隔项必须有目标");
                        assert!(!t.trim().is_empty(), "{:?} 目标为空", it.label);
                        assert!(!t.contains("TODO") && !t.contains('$'), "占位目标 {t}");
                    }
                }
            }
            let mut labels: Vec<&str> = items.iter()
                .filter(|i| !matches!(i.act, Act::Sep)).map(|i| i.label).collect();
            let count = labels.len();
            labels.sort_unstable();
            labels.dedup();
            assert_eq!(labels.len(), count, "{id:?} 有重复项");
        }
    }

    /// 菜单里出现的系统目标必须真实存在于本机 System32（URI 除外）。
    #[test]
    #[cfg(windows)]
    fn system_targets_exist_here() {
        for id in ALL {
            for it in id.items() {
                let Some(t) = it.act.target() else { continue };
                if !is_system_file(t) { continue; }
                if t == "explorer.exe" || t == "powershell.exe" || t == "wt.exe" { continue; }
                let root = PathBuf::from(std::env::var_os("SystemRoot").expect("SystemRoot"));
                assert!(root.join("System32").join(t).is_file(), "{t} 不在 System32");
            }
        }
    }

    /// 勾选状态往返：写盘的下一份读回来就是写进去的值。
    #[test]
    fn flags_round_trip() {
        let path = std::env::temp_dir().join(format!("zf-barmenu-{}.json", std::process::id()));
        let mut flags = Flags::default();
        assert!(flags.show_search && flags.show_taskview && !flags.lock_taskbar);
        flags.set("lock_taskbar", true);
        flags.set("show_search", false);
        flags.set("saver", true);
        assert!(store_at(&path, flags), "写盘失败");
        assert_eq!(load_at(&path), flags, "读回的值必须与写进去的一致");
        // 未知键不写坏任何字段。
        let mut other = flags;
        other.set("nope", true);
        assert_eq!(other, flags);
        assert!(!other.get("nope"));
        let _ = std::fs::remove_file(&path);
    }

    /// 菜单整块夹回工作区：左右与上下四条边都不许出屏。
    #[test]
    fn menu_stays_inside_the_work_area() {
        let work = Rect::from_min_max(pos2(0.0, 0.0), pos2(1920.0, 1040.0));
        let size = vec2(MENU_W + SHADOW * 2.0, menu_h(START_ITEMS) + SHADOW * 2.0);
        for anchor in [0.0f32, 8.0, 960.0, 1912.0, 4000.0] {
            let at = place(anchor, 1040.0, size, Some(work));
            let r = Rect::from_min_size(at, size);
            assert!(work.contains_rect(r), "anchor={anchor} 落点 {r:?} 出界");
            assert!(r.bottom() <= 1040.0, "菜单底边必须压在工作区里");
        }
        // 任务栏在顶部时向下翻：落点仍夹在工作区内。
        let at = place(960.0, 0.0, size, Some(work));
        assert!(work.contains_rect(Rect::from_min_size(at, size)));
    }

    /// 锚点贴屏幕底边、菜单较高：必须向上翻到任务栏上方，并整块夹进工作区。
    #[test]
    fn menu_flips_up_above_the_taskbar_near_the_screen_bottom() {
        let work = Rect::from_min_max(pos2(0.0, 0.0), pos2(1366.0, 1080.0));
        let size = vec2(MENU_W + SHADOW * 2.0, 500.0);
        let at = place(680.0, 1060.0, size, Some(work));
        let r = Rect::from_min_size(at, size);
        assert!(work.contains_rect(r), "菜单出屏：{r:?}");
        assert!(r.bottom() <= 1060.0, "菜单必须翻到任务栏上沿之上：{r:?}");
        assert!((at.y - (1060.0 - 500.0 - BAR_GAP)).abs() < 0.01,
                "任务栏上方够高时贴任务栏上沿展开：y={}", at.y);
    }

    /// 「任务栏设置」必须带分区：命令是 settings，分区是 taskbar。
    #[test]
    fn taskbar_settings_carries_the_section() {
        assert_eq!(settings_target("zenfile:settings:taskbar"),
                   Some(("settings", Some("taskbar"))));
        assert_eq!(settings_target("zenfile:settings"), Some(("settings", None)));
        assert_eq!(settings_target("zenfile:settings:"), Some(("settings", None)));
        assert_eq!(settings_target("ms-settings:network"), None, "系统 URI 不进设置通道");
        assert_eq!(settings_target("taskmgr.exe"), None);
        let it = BAR_ITEMS.iter().find(|i| i.label == "任务栏设置").expect("菜单要有这一项");
        assert_eq!(settings_target(it.act.target().expect("这一项有目标")),
                   Some(("settings", Some("taskbar"))), "这一项必须落到任务栏分区");
    }

    /// 上下键在可选项之间循环，跳过分隔线与禁用项。
    #[test]
    fn arrow_keys_loop_over_selectable_rows() {
        assert_eq!(step(None, BAR_ITEMS, 1, true, true), Some(0), "首次向下落在第一项");
        assert_eq!(step(None, BAR_ITEMS, -1, true, true), Some(BAR_ITEMS.len() - 1),
                   "向上落在最后一项");
        assert_eq!(step(Some(0), BAR_ITEMS, -1, true, true), Some(BAR_ITEMS.len() - 1),
                   "首项向上回尾");
        assert_eq!(step(Some(BAR_ITEMS.len() - 1), BAR_ITEMS, 1, true, true), Some(0),
                   "尾项向下回头");
        for i in 0..BAR_ITEMS.len() {
            let next = step(Some(i), BAR_ITEMS, 1, true, true).expect("总有可选项");
            assert!(!matches!(BAR_ITEMS[next].act, Act::Sep), "选中项不许是分隔线");
        }
        // 排布不可用时三项被跳过。
        let arrange: Vec<usize> = (0..BAR_ITEMS.len())
            .filter(|i| matches!(BAR_ITEMS[*i].act, Act::Arrange(_))).collect();
        assert_eq!(arrange.len(), 3);
        assert_eq!(step(Some(arrange[0] - 1), BAR_ITEMS, 1, true, true), Some(arrange[0]),
                   "可排布时三项照常可选");
        let down = step(Some(arrange[0] - 1), BAR_ITEMS, 1, false, true).expect("仍有可选项");
        assert!(!arrange.contains(&down) && down > arrange[2], "向下必须跳过三个禁用项");
        let up = step(Some(arrange[2] + 1), BAR_ITEMS, -1, false, true).expect("仍有可选项");
        assert!(!arrange.contains(&up) && up < arrange[0], "向上必须跳过三个禁用项");
        assert!(step(Some(0), &[SEP], 1, true, true).is_none(), "全是分隔线时无选中项");
    }

    /// 行矩形与命中同源：每项一格、留白与分隔线都不算命中。
    #[test]
    fn rows_and_hit_test_share_one_geometry() {
        let rects = rows(START_ITEMS);
        assert_eq!(rects.len(), START_ITEMS.len());
        let last = rects.last().copied().expect("非空");
        assert!((last.bottom() + PAD - menu_h(START_ITEMS)).abs() < 0.01, "行高之和要铺满卡片");
        for (i, it) in START_ITEMS.iter().enumerate() {
            let r = rects[i];
            let hit = row_at(r.center(), START_ITEMS);
            if matches!(it.act, Act::Sep) { assert_eq!(hit, None, "分隔线不可命中"); }
            else { assert_eq!(hit, Some(i)); }
        }
        assert_eq!(row_at(pos2(1.0, 1.0), START_ITEMS), None, "留白不算命中");
        assert_eq!(row_at(pos2(-5.0, 50.0), START_ITEMS), None, "卡片外不算命中");
    }

    /// 三种排布都在工作区内，且彼此不重叠（堆叠与并排必须严丝合缝）。
    #[test]
    fn arrange_rects_fill_the_work_area() {
        let work = (0, 0, 1920, 1040);
        for n in [1usize, 2, 3, 5] {
            for mode in [Arrange::Cascade, Arrange::Stacked, Arrange::SideBySide] {
                let rects = arrange_rects(mode, n, work);
                assert_eq!(rects.len(), n, "{mode:?} 逐个窗口一个矩形");
                let mut area = 0i64;
                for (x, y, w, h) in &rects {
                    assert!(*w > 0 && *h > 0, "{mode:?} 空矩形");
                    assert!(*x >= 0 && *y >= 0 && x + w <= work.2 && y + h <= work.3,
                            "{mode:?} 出界");
                    area += (*w as i64) * (*h as i64);
                }
                if mode != Arrange::Cascade {
                    assert_eq!(area, (work.2 - work.0) as i64 * (work.3 - work.1) as i64,
                               "{mode:?} 必须铺满工作区");
                }
            }
        }
        assert!(arrange_rects(Arrange::Stacked, 0, work).is_empty());
    }

    /// 终端目标只有两档：装了 Windows Terminal 就用它，否则退回 PowerShell。
    #[test]
    fn terminal_target_falls_back_to_powershell() {
        assert_eq!(terminal_target(true), "wt.exe");
        assert_eq!(terminal_target(false), "powershell.exe");
    }

    /// 固定项菜单：除分隔线外只有固定项动作与末尾的窗口动作，取消固定放在最后一项固定动作。
    #[test]
    fn pin_menu_items_all_resolve_against_the_context() {
        let mut kinds = Vec::new();
        let mut win_kinds = Vec::new();
        for it in PIN_ITEMS {
            if matches!(it.act, Act::Sep) { continue; }
            assert!(!it.label.trim().is_empty(), "固定项菜单有空标签");
            match it.act {
                Act::Pin(kind) => kinds.push(kind),
                Act::Window(kind) => win_kinds.push(kind),
                _ => panic!("{:?} 不是固定项上下文动作", it.label),
            }
        }
        assert_eq!(kinds, vec![PinAct::Open, PinAct::NewWindow, PinAct::Unpin],
                   "固定项菜单要有打开、新窗口与取消固定");
        assert_eq!(win_kinds, vec![WinAct::Close], "末尾只追加关闭窗口");
        assert!(matches!(PIN_ITEMS[PIN_ITEMS.len() - 2].act, Act::Sep), "窗口动作自带分隔线");
        assert_eq!(PIN_ITEMS[PIN_ITEMS.len() - 1].label, "关闭窗口");
        // 只有取消固定回报给任务栏，右键本身不产生删除。
        let path = "C:\\Program Files\\Edge\\msedge.exe";
        assert_eq!(deliver(Act::Pin(PinAct::Unpin), Some(path), &[]), Some(path.to_owned()));
        assert_eq!(deliver(Act::Pin(PinAct::Unpin), None, &[]), None, "没有上下文不摘任何项");
    }

    /// 固定项未运行时窗口动作不可点：禁用态由句柄组是否为空推出。
    #[test]
    fn pin_menu_window_action_is_disabled_when_not_running() {
        for it in PIN_ITEMS {
            match it.act {
                Act::Window(_) => {
                    assert!(disabled(it.act, true, false), "{:?} 未运行时必须禁用", it.label);
                    assert!(!disabled(it.act, true, true), "{:?} 运行时可点", it.label);
                }
                other => assert!(!disabled(other, true, false), "{:?} 与句柄组无关", it.label),
            }
        }
        // 禁用项在上下键里被跳过：未运行时只能落在固定项动作上。
        let last = PIN_ITEMS.len() - 1;
        let wrapped = step(Some(last), PIN_ITEMS, 1, true, false).expect("仍有可选项");
        assert!(!matches!(PIN_ITEMS[wrapped].act, Act::Window(_)), "禁用项不许被选中");
        assert_eq!(step(Some(last), PIN_ITEMS, -1, true, false), Some(PIN_ITEMS.len() - 3),
                   "向上跳过窗口动作落回取消固定");
    }

    /// 双上下文：固定项动作先落地，窗口动作只动窗口、绝不回报摘项。
    #[test]
    fn pin_and_window_contexts_deliver_in_order() {
        let path = "C:\\Program Files\\Edge\\msedge.exe";
        // 句柄 0 无效，系统拒绝一切投递，测试不碰真实窗口。
        assert_eq!(deliver(Act::Window(WinAct::Close), Some(path), &[0]), None,
                   "窗口动作不许回报摘项");
        assert_eq!(deliver(Act::Window(WinAct::Restore), Some(path), &[0]), None);
        assert_eq!(deliver(Act::Window(WinAct::Minimize), Some(path), &[0]), None);
        assert_eq!(deliver(Act::Pin(PinAct::Unpin), Some(path), &[0]), Some(path.to_owned()),
                   "双上下文下取消固定仍只摘项");
    }

    /// 动态菜单的路径跟着这一次打开走：换别的菜单不能留着旧路径。
    #[test]
    fn pin_menu_carries_the_clicked_path() {
        let ctx = egui::Context::default();
        let mut menus = Menus::default();
        let path = "C:\\Users\\u\\AppData\\Roaming\\Microsoft\\Edge.lnk";
        menus.open_pin(&ctx, path.to_owned(), Vec::new(), 320.0);
        assert_eq!(menus.pin_path(), Some(path), "open_pin 之后必须能取到同一路径");
        assert_eq!(MenuId::Pin.items(), PIN_ITEMS);
        menus.open(&ctx, MenuId::Bar, 320.0);
        assert_eq!(menus.pin_path(), None, "换成别的菜单不能留着旧路径");
    }

    /// 运行中的固定项把该组句柄一起带上，「关闭窗口」才有目标；换菜单即清空。
    #[test]
    fn pin_menu_carries_the_running_handles() {
        let ctx = egui::Context::default();
        let mut menus = Menus::default();
        menus.open_pin(&ctx, "C:\\A\\calc.exe".to_owned(), vec![31, 32], 320.0);
        assert_eq!(menus.win_handles(), &[31isize, 32][..], "运行中必须带该组句柄");
        assert_eq!(menus.open.as_ref().map(|o| o.id), Some(MenuId::Pin));
        menus.open(&ctx, MenuId::Bar, 320.0);
        assert!(menus.win_handles().is_empty(), "换成别的菜单不能留着旧句柄");
    }

    /// 运行窗口菜单：除分隔线外每项都是窗口动作，且不含外部目标。
    #[test]
    fn window_menu_items_all_resolve_against_the_context() {
        let mut kinds = Vec::new();
        for it in WINDOW_ITEMS {
            if matches!(it.act, Act::Sep) { continue; }
            assert!(!it.label.trim().is_empty(), "窗口菜单有空标签");
            let Act::Window(kind) = it.act else { panic!("{:?} 不是窗口动作", it.label) };
            kinds.push(kind);
        }
        assert_eq!(kinds, vec![WinAct::Restore, WinAct::Minimize, WinAct::Close],
                   "窗口菜单要有还原、最小化与关闭");
        assert!(WINDOW_ITEMS.iter().all(|it| it.act.target().is_none()),
                "窗口动作没有外部目标");
        assert_eq!(MenuId::Window.items(), WINDOW_ITEMS);
    }

    /// 没有窗口上下文时三种动作都不碰任何窗口，也不回报摘项。
    #[test]
    fn window_actions_do_nothing_without_context() {
        for it in WINDOW_ITEMS {
            assert_eq!(deliver(it.act, None, &[]), None, "{:?} 不该回报摘项", it.label);
        }
    }

    /// 窗口句柄跟着这一次打开走：换别的菜单不能留着旧句柄。
    #[test]
    fn window_menu_carries_the_clicked_handles() {
        let ctx = egui::Context::default();
        let mut menus = Menus::default();
        menus.open_window(&ctx, vec![11, 922], 320.0);
        assert_eq!(menus.win_handles(), &[11isize, 922][..], "open_window 之后必须能取到同一组句柄");
        assert_eq!(menus.open.as_ref().map(|o| o.id), Some(MenuId::Window));
        menus.open(&ctx, MenuId::Bar, 320.0);
        assert!(menus.win_handles().is_empty(), "换成别的菜单不能留着旧句柄");
    }

    /// 跑一帧根视口：菜单的创建、预热与淡入都只在根视口调用里推进。
    fn frame(ctx: &egui::Context, menus: &mut Menus, theme: &Theme, icons: &mut MonoIconCache,
             bar: (f32, f32, f32, f32), at: f64) -> egui::FullOutput {
        let input = egui::RawInput { time: Some(at), ..Default::default() };
        ctx.run(input, |c| { let _ = menus.show(c, bar, theme, icons, true); })
    }

    /// 无头测试不读真实鼠标：注入「未按下、无指针」，否则机器上按住鼠标就会假失败。
    fn headless(menus: &mut Menus) {
        menus.probe = Some((false, None));
    }

    /// 打开首帧 t=0 不能被当成已关闭；淡入到 1，关闭后淡出到 0 才清空。
    #[test]
    fn open_keeps_first_frames_and_closes_only_after_fade_out() {
        let ctx = egui::Context::default();
        let theme = Theme::dark();
        let mut icons = MonoIconCache::default();
        let mut menus = Menus::default();
        headless(&mut menus);
        let bar = (0.0, 1000.0, 1920.0, 48.0);
        menus.open(&ctx, MenuId::Bar, 960.0);

        let mut last = 0.0;
        for at in [0.0, 0.05, 0.10, 0.30] {
            let out = frame(&ctx, &mut menus, &theme, &mut icons, bar, at);
            assert!(menus.open.is_some(), "{at}s 菜单被自己关掉，视口永远建不起来");
            assert!(menus.t >= last, "{at}s 淡入必须单调上升: {} < {last}", menus.t);
            last = menus.t;
            // 预热两帧后上屏，靠的就是打开期间每帧都续帧。
            let delay = out.viewport_output.get(&egui::ViewportId::ROOT)
                .map_or(std::time::Duration::MAX, |v| v.repaint_delay);
            assert!(delay <= std::time::Duration::from_millis(20),
                    "{at}s 打开期间没有续帧，预热会停在第一帧");
        }
        assert!(menus.t > 0.99, "四帧内必须淡入到 1: {}", menus.t);
        let gate = crate::popup::frame(&ctx, MENU_KEY, true);
        assert!(gate.visible && !gate.just_shown, "预热视口必须已被连续推满三帧");

        menus.visible = false;
        let _ = frame(&ctx, &mut menus, &theme, &mut icons, bar, 0.31);
        assert!(menus.open.is_some(), "淡出首帧不能立刻收摊: {}", menus.t);
        let _ = frame(&ctx, &mut menus, &theme, &mut icons, bar, 0.36);
        assert!(menus.open.is_some() && menus.t < 0.5, "淡出要有中间帧: {}", menus.t);
        let _ = frame(&ctx, &mut menus, &theme, &mut icons, bar, 0.50);
        assert!(menus.open.is_none(), "淡出到零后必须清空");
        assert!(!crate::popup::frame(&ctx, MENU_KEY, true).visible, "关闭后预热要重新来过");
    }
}
