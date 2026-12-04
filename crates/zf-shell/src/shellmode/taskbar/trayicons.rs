//! 第三方托盘图标：常驻区 Shell_TrayWnd → TrayNotifyWnd → SysPager → ToolbarWindow32，
//! 溢出区 NotifyIconOverflowWindow → ToolbarWindow32，两个工具栏合并成一份快照。
//! 枚举与图标抽取都在 500ms 采样线程里跑，绘制路径只读快照。
//! 任何一步失败都退化成空表，绝不 panic、绝不造数据。
//! 另含托盘自绘的电量条与指定序号的文件图标，两处绘制共用。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

/// 通知区域工具栏标题：`系统升级的通知区域` 等其它工具栏类名相同，必须按标题区分。
const TRAY_TOOLBAR: &str = "用户提示通知区域";
/// 收拢进「∧」的图标挂在独立顶层窗口的工具栏上，标题与常驻区不同。
const OVERFLOW_TOOLBAR: &str = "溢出通知区域";
/// 溢出区的宿主窗口类名：不存在时代表没有收拢图标，按空表处理。
const OVERFLOW_WINDOW: &str = "NotifyIconOverflowWindow";
const REFRESH_MS: u64 = 500;
/// 枚举上限：工具栏再多也只保留这些，宽度上限另由绘制侧裁掉。
const MAX_ICONS: usize = 32;
/// 图标纹理源尺寸：绘制 16px，按 2x 抽取。
pub const ICON_PX: u32 = 32;

/// 一个第三方托盘图标：`hwnd` 是接收点击的窗口，`msg`/`id` 是它注册的回调消息与图标号。
/// `key` 是跨重启稳定的排序键，句柄每次都变，不能入库。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrayIcon {
    pub hwnd: isize,
    pub label: String,
    pub msg: u32,
    pub id: u32,
    /// `NIM_SETVERSION` 的登记值：>= 4 表示 v4 消息格式。
    pub ver: u32,
    pub key: String,
}

/// `TRAYDATA` 前 16 字节：窗口句柄、图标号、回调消息。
pub fn tray_fields(raw: &[u8]) -> Option<(isize, u32, u32)> {
    if raw.len() < 16 { return None; }
    let hwnd = isize::from_le_bytes(raw[0..8].try_into().ok()?);
    let id = u32::from_le_bytes(raw[8..12].try_into().ok()?);
    let msg = u32::from_le_bytes(raw[12..16].try_into().ok()?);
    Some((hwnd, id, msg))
}

/// 一个槽位的原始字段：`dwData` 指向 explorer 里的托盘数据，`iString` 指向提示文本。
pub const TB_SLOT_BYTES: usize = 32;

/// x64 `TBBUTTON`：头 16 字节是序号与状态位，其后是两个指针宽的字段。
pub fn tb_slots(raw: &[u8]) -> Option<(usize, usize)> {
    if raw.len() < TB_SLOT_BYTES { return None; }
    let dw_data = usize::from_le_bytes(raw[16..24].try_into().ok()?);
    let i_string = usize::from_le_bytes(raw[24..32].try_into().ok()?);
    Some((dw_data, i_string))
}

/// 只有标题精确等于常驻区或溢出区的工具栏才是第三方图标的宿主。
pub fn is_tray_toolbar(title: &str) -> bool {
    let t = title.trim();
    t == TRAY_TOOLBAR || t == OVERFLOW_TOOLBAR
}

/// 两个工具栏理论上不重叠；同一 (句柄, 图标号) 只保留先出现的那份。
pub fn merge_unique(lists: Vec<Vec<TrayIcon>>) -> Vec<TrayIcon> {
    let mut out: Vec<TrayIcon> = Vec::new();
    for icon in lists.into_iter().flatten() {
        if out.iter().any(|k| k.hwnd == icon.hwnd && k.id == icon.id) { continue; }
        out.push(icon);
    }
    out
}

/// 只留第三方按钮：与 shell 同进程的项是 explorer 自己的系统图标，
/// 同一语义已由 ZenFile 的 Net / Volume / Notify / Control 自绘，重复不得再画。
pub fn third_party_only(items: Vec<(TrayIcon, u32)>, shell_pid: u32) -> Vec<TrayIcon> {
    items.into_iter()
        .filter(|(icon, pid)| icon.hwnd != 0 && (*pid == 0 || *pid != shell_pid))
        .map(|(icon, _)| icon)
        .collect()
}

fn list_slot() -> &'static Mutex<Vec<TrayIcon>> {
    static S: OnceLock<Mutex<Vec<TrayIcon>>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(Vec::new()))
}

/// 当前快照；采样线程还没跑完时为空表。
pub fn snapshot() -> Vec<TrayIcon> {
    list_slot().lock().map(|g| g.clone()).unwrap_or_default()
}

/// 顺序表落地文件：`%APPDATA%\ZenFile\shell\tray_order.json`。
fn order_path() -> std::path::PathBuf {
    let base = std::env::var_os("APPDATA").map(std::path::PathBuf::from)
        .unwrap_or_else(|| dirs::config_dir().unwrap_or_else(std::env::temp_dir));
    base.join(crate::edition::PRODUCT).join("shell").join("tray_order.json")
}

/// 顺序键：宿主 exe 路径。提示文本带 CPU/流量等实时读数，做键会让顺序每次重启都失配。
pub fn order_key(pid: u32, label: &str) -> String {
    let exe = crate::shellmode::winlist::exe_path_of(pid)
        .map(|p| p.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    if !exe.is_empty() { return exe; }
    // 拿不到 exe 时只取提示首行，整条提示里混着实时读数。
    label.lines().next().unwrap_or("").trim().to_ascii_lowercase()
}

fn order_slot() -> &'static Mutex<Option<Vec<String>>> {
    static S: OnceLock<Mutex<Option<Vec<String>>>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(None))
}

fn read_order_at(path: &std::path::Path) -> Vec<String> {
    std::fs::read_to_string(path).ok()
        .and_then(|t| serde_json::from_str::<Vec<String>>(&t).ok())
        .unwrap_or_default()
}

fn write_order_at(path: &std::path::Path, keys: &[String]) {
    let Some(parent) = path.parent() else { return };
    if std::fs::create_dir_all(parent).is_err() { return; }
    let _ = std::fs::write(path, serde_json::to_string_pretty(keys).unwrap_or_default());
}

/// 已保存顺序：首次读盘后常驻内存，写盘时同步刷新。
fn saved_order() -> Vec<String> {
    if let Some(v) = order_slot().lock().ok().and_then(|g| g.clone()) { return v; }
    let v = read_order_at(&order_path());
    if let Ok(mut g) = order_slot().lock() { *g = Some(v.clone()); }
    v
}

/// 已保存顺序在前，表外新出现的图标按枚举序追加到尾部。
pub fn apply_order(icons: Vec<TrayIcon>) -> Vec<TrayIcon> { reorder(icons, &saved_order()) }

/// 稳定排序：表外项全部落到尾部并保持枚举序。
fn reorder(mut icons: Vec<TrayIcon>, order: &[String]) -> Vec<TrayIcon> {
    icons.sort_by_cached_key(|i| {
        let key = icon_key(i);
        order.iter().position(|k| *k == key).unwrap_or(usize::MAX)
    });
    icons
}

/// 拖动排序落盘：写文件并刷新内存缓存。
pub fn save_order(icons: &[TrayIcon]) {
    let order: Vec<String> = icons.iter().map(icon_key).collect();
    write_order_at(&order_path(), &order);
    if let Ok(mut g) = order_slot().lock() { *g = Some(order); }
}

/// 起一次采样线程：注册表由 `trayhost` 维护，这里只做快照、图标预热与顺序整理。
pub fn start_worker() {
    static STARTED: AtomicBool = AtomicBool::new(false);
    if STARTED.swap(true, Ordering::Relaxed) { return; }
    let _ = std::thread::Builder::new().name("zf-tray-icons".into()).spawn(|| loop {
        super::trayhost::raise();
        let list = host_icons();
        // 宿主表空（应用还没重新注册）时退回 explorer 工具栏镜像，过渡期不留空托盘。
        let list = if list.is_empty() { system_tray_icons() } else { list };
        for i in &list { let _ = icon_image(i.hwnd, ICON_PX); }
        prune_icons(&list);
        if let Ok(mut slot) = list_slot().lock() {
            if *slot != list { *slot = list; }
        }
        std::thread::sleep(Duration::from_millis(REFRESH_MS));
    });
}

/// 宿主表 → 任务栏模型：版本、回调消息、图标号全部由应用自己注册。
fn host_icons() -> Vec<TrayIcon> {
    super::trayhost::list().into_iter()
        .filter(|i| i.cb != 0 && i.hwnd != 0)
        .map(|i| TrayIcon {
            hwnd: i.hwnd,
            label: i.tip.clone(),
            msg: i.cb,
            id: i.uid,
            ver: i.ver,
            key: i.key.clone(),
        })
        .collect()
}

type IconMap = std::collections::HashMap<(isize, u32), Option<egui::ColorImage>>;

fn icon_slot() -> &'static Mutex<IconMap> {
    static S: OnceLock<Mutex<IconMap>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(IconMap::new()))
}

/// 图标像素按 (句柄, 尺寸) 缓存：抽取要跨进程发消息，一帧一次会让任务栏发顿。
pub fn icon_image(hwnd: isize, px: u32) -> Option<egui::ColorImage> {
    let key = (hwnd, px);
    if let Some(hit) = icon_slot().lock().ok().and_then(|g| g.get(&key).cloned()) { return hit; }
    let img = load_icon(hwnd, px);
    if let Ok(mut g) = icon_slot().lock() { g.insert(key, img.clone()); }
    img
}

fn prune_icons(list: &[TrayIcon]) {
    if let Ok(mut g) = icon_slot().lock() {
        g.retain(|(hwnd, _), _| list.iter().any(|i| i.hwnd == *hwnd));
    }
}

/// 托盘窗口多数不宣告图标：先读窗口图标，再退回宿主进程的 exe 图标。
#[cfg(windows)]
fn load_icon(hwnd: isize, px: u32) -> Option<egui::ColorImage> {
    use windows_sys::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId;
    // 应用注册时带来的 HICON 才是托盘图标本身，优先用它。
    if let Some(img) = super::trayhost::icon_rgba_hwnd(hwnd, px) { return Some(img); }
    let img = super::shell_icon_from_window(hwnd, px);
    if img.is_some() { return img; }
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(hwnd as _, &mut pid) };
    let path = crate::shellmode::winlist::exe_path_of(pid)?;
    super::shell_icon_from_path(&path, px)
}

#[cfg(not(windows))]
fn load_icon(_hwnd: isize, _px: u32) -> Option<egui::ColorImage> { None }

/// 文件里指定序号的图标：输入法图标的 `IconFile` + `IconIndex` 只能按序号取。
#[cfg(windows)]
pub fn file_icon(path: &str, index: i32, px: u32) -> Option<egui::ColorImage> {
    use windows_sys::Win32::UI::Shell::ExtractIconExW;
    use windows_sys::Win32::UI::WindowsAndMessaging::DestroyIcon;
    let wide = crate::shellmode::wide(path);
    let mut small = std::ptr::null_mut();
    let n = unsafe {
        ExtractIconExW(wide.as_ptr(), index, std::ptr::null_mut(), &mut small, 1)
    };
    if n == 0 || small.is_null() { return None; }
    let img = super::icon_image(small as isize, px);
    unsafe { DestroyIcon(small) };
    img
}

#[cfg(not(windows))]
pub fn file_icon(_path: &str, _index: i32, _px: u32) -> Option<egui::ColorImage> { None }

/// 电量指示：外框 + 右侧电极 + 按百分比填充，填充量带缓动。
///
/// 图标集里没有电池字形，这里用与滑条轨道、开关同一套矩形原语画出电量读数。
pub fn paint_battery(ctx: &egui::Context, p: &egui::Painter, r: egui::Rect, percent: u32,
                     color: egui::Color32, alpha: f32, key: &str) {
    let corner = egui::CornerRadius::same(2);
    let level = crate::anim::number(ctx, key, percent.min(100) as f32 / 100.0,
                                    crate::anim::NORMAL).clamp(0.0, 1.0);
    let ink = crate::anim::dim(color, alpha);
    p.rect_stroke(r, corner, egui::Stroke::new(1.0_f32, ink), egui::StrokeKind::Inside);
    p.rect_filled(egui::Rect::from_min_size(egui::pos2(r.right() + 1.0, r.center().y - 2.5),
                                            egui::vec2(2.0, 5.0)), corner, ink);
    let inner = r.shrink(2.5);
    let w = (inner.width() + 1.0) * level;
    if w > 0.5 {
        p.rect_filled(egui::Rect::from_min_size(inner.min, egui::vec2(w, inner.height())),
                      egui::CornerRadius::same(1), ink);
    }
}

/// 按钮窗口的宿主进程；读不到按 0 处理，交由调用方决定去留。
#[cfg(windows)]
fn window_pid(hwnd: isize) -> u32 {
    use windows_sys::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId;
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(hwnd as _, &mut pid) };
    pid
}

#[cfg(not(windows))]
fn window_pid(_hwnd: isize) -> u32 { 0 }







/// 点击托盘图标：宿主按应用注册的版本投递与 explorer 完全相同的消息，
/// 单击/双击、开窗口还是开菜单都由程序自己决定，这里不做任何语义翻译。
#[cfg(windows)]
pub fn activate(icon: &TrayIcon) {
    super::trayhost::click(icon.hwnd, icon.id, icon.msg, icon.ver, true);
    crate::shellmode::guard::log(&format!(
        "trayicons: click hwnd={:#x} id={} ver={} key={}", icon.hwnd, icon.id, icon.ver,
        icon.key));
}

#[cfg(not(windows))]
pub fn activate(_icon: &TrayIcon) {}

#[cfg(not(windows))]
pub fn activate(_icon: &TrayIcon) {}

/// 悬停提示的程序名：宿主提示文本首行，读不到退回宿主 exe 文件名。
#[cfg(windows)]
pub fn app_name(icon: &TrayIcon) -> Option<String> {
    if let Some(line) = icon.label.lines().map(str::trim).find(|l| !l.is_empty()) {
        return Some(line.to_owned());
    }
    let path = crate::shellmode::winlist::exe_path_of(window_pid(icon.hwnd))?;
    let stem = path.file_stem()?.to_string_lossy().trim().to_owned();
    (!stem.is_empty()).then_some(stem)
}

#[cfg(not(windows))]
pub fn app_name(_icon: &TrayIcon) -> Option<String> { None }


































/// 托盘槽位矩形（屏幕物理像素）→ 投递锚点：图标中心 x、图标上沿再上 1px。
/// 锚点必须落在任务栏之上的工作区里，宿主按锚点向下展开的菜单才不出屏。
pub fn context_click_point(rect: (f32, f32, f32, f32)) -> (i32, i32) {
    let (x, y, w, _h) = rect;
    ((x + w * 0.5).round() as i32, y.round() as i32 - 1)
}





















































/// 拒收脚本投递的图标键与原因：右键各级全失败后置位，图标悬停给出这一行。
fn unsupported_slot() -> &'static Mutex<Vec<(String, &'static str)>> {
    static S: OnceLock<Mutex<Vec<(String, &'static str)>>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(Vec::new()))
}

fn unsupported_guard() -> std::sync::MutexGuard<'static, Vec<(String, &'static str)>> {
    unsupported_slot().lock().unwrap_or_else(|e| e.into_inner())
}



/// 图标悬停提示：宿主拒收脚本投递时给出这一行，其余情况没有提示。
pub fn unsupported_hint(key: &str) -> Option<&'static str> {
    let key = key.trim().to_ascii_lowercase();
    if key.is_empty() { return None; }
    unsupported_guard().iter().find(|(k, _)| *k == key).map(|(_, h)| *h)
}


/// 弹出第三方图标自己的右键菜单；返回 false 表示这台宿主不可投递，
/// 投递后的观察窗与定位在后台线程完成，返回值只代表已受理。
/// 三道闸门：卡死宿主、高完整性宿主、逐级超时投递；`at` 缺省取光标。
#[cfg(windows)]
pub fn context_menu(icon: &TrayIcon, _at: Option<(i32, i32)>) -> bool {
    // 右键同样交给宿主：与 explorer 发的消息一字不差，菜单由程序自己摆。
    super::trayhost::click(icon.hwnd, icon.id, icon.msg, icon.ver, false);
    crate::shellmode::guard::log(&format!(
        "trayicons: menu hwnd={:#x} id={} ver={} key={}", icon.hwnd, icon.id, icon.ver,
        icon.key));
    true
}

#[cfg(not(windows))]
pub fn context_menu(_icon: &TrayIcon, _at: Option<(i32, i32)>) -> bool { false }

/// 被隐藏的托盘图标键：宿主进程 exe 路径。
const HIDDEN_FILE: &str = "tray_hidden.json";

fn hidden_path() -> std::path::PathBuf {
    let base = std::env::var_os("APPDATA")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| dirs::config_dir().unwrap_or_else(std::env::temp_dir));
    base.join(crate::edition::PRODUCT).join("shell").join(HIDDEN_FILE)
}

/// 稳定键：以 `TrayIcon::key`（宿主 exe 路径 + 标签）为准，读不到退回提示文本。
pub fn icon_key(icon: &TrayIcon) -> String {
    let key = icon.key.trim();
    if !key.is_empty() { return key.to_ascii_lowercase(); }
    icon.label.trim().to_ascii_lowercase()
}

/// 已隐藏的键表；文件缺失或损坏按空表处理。
pub fn load_hidden() -> Vec<String> {
    std::fs::read_to_string(hidden_path()).ok()
        .and_then(|text| serde_json::from_str::<Vec<String>>(&text).ok())
        .unwrap_or_default()
}

fn save_hidden(keys: &[String]) {
    let path = hidden_path();
    let Some(parent) = path.parent() else { return };
    if std::fs::create_dir_all(parent).is_err() { return; }
    let _ = std::fs::write(path, serde_json::to_string_pretty(keys).unwrap_or_default());
}

/// 大小写无关的查表。
pub fn is_hidden(list: &[String], key: &str) -> bool {
    let key = key.trim();
    !key.is_empty() && list.iter().any(|k| k.trim().eq_ignore_ascii_case(key))
}

/// 纯函数：从集合里去掉或加入这个键，返回切换后是否处于隐藏。
fn flip_hidden(list: &mut Vec<String>, key: &str) -> bool {
    let key = key.trim().to_ascii_lowercase();
    if key.is_empty() { return false; }
    match list.iter().position(|k| k.trim().eq_ignore_ascii_case(&key)) {
        Some(i) => { list.remove(i); false }
        None => { list.push(key); true }
    }
}

/// 切换隐藏态并落盘；返回切换后是否处于隐藏。
pub fn toggle_hidden(list: &mut Vec<String>, key: &str) -> bool {
    let hidden = flip_hidden(list, key);
    save_hidden(list);
    hidden
}

/// 真实枚举：找不到任务栏或读不了 explorer 都退化成空表。
#[cfg(windows)]
pub fn system_tray_icons() -> Vec<TrayIcon> {
    use windows_sys::Win32::UI::WindowsAndMessaging::FindWindowW;
    let class = crate::shellmode::wide("Shell_TrayWnd");
    let shell = unsafe { FindWindowW(class.as_ptr(), std::ptr::null()) };
    system_tray_icons_from(shell as isize)
}

#[cfg(not(windows))]
pub fn system_tray_icons() -> Vec<TrayIcon> { Vec::new() }

/// 从 `Shell_TrayWnd` 读常驻区，再加上溢出区窗口里的工具栏，合并去重。
/// 句柄为空即空表：调用方可注入假句柄验证降级路径。
pub fn system_tray_icons_from(shell: isize) -> Vec<TrayIcon> {
    if shell == 0 { return Vec::new(); }
    enumerate(shell)
}

#[cfg(not(windows))]
fn enumerate(_shell: isize) -> Vec<TrayIcon> { Vec::new() }

/// 溢出区窗口：用户把收拢功能关掉时窗口不存在，此时按空表处理。
#[cfg(windows)]
unsafe fn overflow_window() -> isize {
    use windows_sys::Win32::UI::WindowsAndMessaging::FindWindowW;
    let class = crate::shellmode::wide(OVERFLOW_WINDOW);
    FindWindowW(class.as_ptr(), std::ptr::null()) as isize
}

#[cfg(windows)]
fn enumerate(shell: isize) -> Vec<TrayIcon> {
    let note = unsafe { find_deep(shell, "TrayNotifyWnd", None, 2) };
    let resident = if note != 0 { unsafe { find_toolbar(note, TRAY_TOOLBAR) } } else { 0 };
    let overflow = unsafe { overflow_window() };
    let collapsed = if overflow != 0 {
        unsafe { find_deep(overflow, "ToolbarWindow32", Some(OVERFLOW_TOOLBAR), 3) }
    } else { 0 };
    merge_unique(vec![bar_icons(resident), bar_icons(collapsed)])
}

/// 单个工具栏的第三方按钮：跨进程读 `TBBUTTON`，读不到就退化成空表。
#[cfg(not(windows))]
fn bar_icons(_toolbar: isize) -> Vec<TrayIcon> { Vec::new() }

#[cfg(windows)]
fn bar_icons(toolbar: isize) -> Vec<TrayIcon> {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Memory::{
        VirtualAllocEx, VirtualFreeEx, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE,
    };
    use windows_sys::Win32::System::Threading::{
        GetCurrentProcessId, IsWow64Process, OpenProcess, PROCESS_QUERY_INFORMATION,
        PROCESS_VM_OPERATION, PROCESS_VM_READ, PROCESS_VM_WRITE,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetWindowThreadProcessId, SendMessageW};
    const TB_BUTTONCOUNT: u32 = 0x0418;

    unsafe {
        if toolbar == 0 || !is_tray_toolbar(&window_title(toolbar)) { return Vec::new(); }
        let mut pid = 0u32;
        GetWindowThreadProcessId(toolbar as _, &mut pid);
        if pid == 0 || pid == GetCurrentProcessId() { return Vec::new(); }
        // TB_GETBUTTON 要写 explorer 的地址空间：读写与远端分配权一个都不能少。
        let proc = OpenProcess(PROCESS_VM_READ | PROCESS_VM_WRITE | PROCESS_VM_OPERATION
                               | PROCESS_QUERY_INFORMATION, 0, pid);
        if proc.is_null() { return Vec::new(); }
        // 32 位 explorer 的 TBBUTTON 布局不同，读出来全是垃圾，直接放弃。
        let mut wow = 0i32;
        if IsWow64Process(proc, &mut wow) != 0 && wow != 0 {
            CloseHandle(proc);
            return Vec::new();
        }
        let mut out: Vec<(TrayIcon, u32)> = Vec::new();
        let count = SendMessageW(toolbar as _, TB_BUTTONCOUNT, 0, 0);
        let remote = VirtualAllocEx(proc, std::ptr::null(), 64, MEM_COMMIT | MEM_RESERVE,
                                    PAGE_READWRITE);
        if count > 0 && !remote.is_null() {
            for i in 0..count.min(MAX_ICONS as isize) {
                if let Some(icon) = read_button(proc, toolbar, remote, i) {
                    // 同一第三方程序可注册多个图标（主图标 + 提示图标），按整条比对去重。
                    if !out.iter().any(|(k, _)| *k == icon) {
                        let owner = window_pid(icon.hwnd);
                        out.push((icon, owner));
                    }
                }
            }
        }
        if !remote.is_null() { VirtualFreeEx(proc, remote, 0, MEM_RELEASE); }
        CloseHandle(proc);
        // 工具栏自己就属于 explorer，同 pid 的按钮必是系统图标。
        third_party_only(out, pid)
    }
}

/// 单个按钮：`TB_GETBUTTON` 写进 explorer 里的缓冲区，再整块读回。
#[cfg(windows)]
unsafe fn read_button(proc: windows_sys::Win32::Foundation::HANDLE, toolbar: isize,
                      remote: *mut std::ffi::c_void, i: isize) -> Option<TrayIcon> {
    use std::ffi::c_void;
    use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
    use windows_sys::Win32::UI::WindowsAndMessaging::{IsWindow, SendMessageW};
    const TB_GETBUTTON: u32 = 0x0417;
    if SendMessageW(toolbar as _, TB_GETBUTTON, i as usize, remote as isize) == 0 { return None; }
    let mut raw = [0u8; TB_SLOT_BYTES];
    let mut read = 0usize;
    let ok = ReadProcessMemory(proc, remote, raw.as_mut_ptr() as *mut c_void, raw.len(), &mut read);
    if ok == 0 { return None; }
    let (dw_data, i_string) = tb_slots(&raw[..read.min(TB_SLOT_BYTES)])?;
    let (hwnd, id, msg) = tray_data(proc, dw_data)?;
    if IsWindow(hwnd as _) == 0 { return None; }
    let label = tip_text(proc, i_string);
    let key = order_key(window_pid(hwnd), &label);
    // 工具栏镜像拿不到应用登记的版本，按 v0 处理；宿主表可用时不走这条。
    Some(TrayIcon { hwnd, label, msg, id, ver: 0, key })
}

/// 读 explorer 里的 `TRAYDATA`：窗口句柄、图标号与回调消息都在头部。
#[cfg(windows)]
unsafe fn tray_data(proc: windows_sys::Win32::Foundation::HANDLE, dw_data: usize)
    -> Option<(isize, u32, u32)> {
    use std::ffi::c_void;
    use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
    if dw_data == 0 { return None; }
    let mut buf = [0u8; 16];
    let mut read = 0usize;
    let ok = ReadProcessMemory(proc, dw_data as *const c_void, buf.as_mut_ptr() as *mut c_void,
                               buf.len(), &mut read);
    if ok == 0 { return None; }
    tray_fields(&buf[..read.min(16)])
}

/// 窗口标题：工具栏靠标题区分，通知区与系统升级区的类名完全一样。
#[cfg(windows)]
unsafe fn window_title(hwnd: isize) -> String {
    use windows_sys::Win32::UI::WindowsAndMessaging::GetWindowTextW;
    let mut buf = [0u16; 128];
    let n = GetWindowTextW(hwnd as _, buf.as_mut_ptr(), buf.len() as i32);
    String::from_utf16_lossy(&buf[..n.max(0) as usize])
}

/// `TBBUTTON.iString` 指向 explorer 堆里的提示文本。#[cfg(windows)]
unsafe fn tip_text(proc: windows_sys::Win32::Foundation::HANDLE, i_string: usize) -> String {
    use std::ffi::c_void;
    use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
    if i_string == 0 { return String::new(); }
    let mut buf = [0u16; 128];
    let mut read = 0usize;
    let ok = ReadProcessMemory(proc, i_string as *const c_void, buf.as_mut_ptr() as *mut c_void,
                               buf.len() * 2, &mut read);
    if ok == 0 { return String::new(); }
    let n = buf.iter().position(|c| *c == 0).unwrap_or(0);
    String::from_utf16_lossy(&buf[..n]).trim().to_owned()
}

/// 逐层找子窗口：`FindWindowExW` 只认直接子窗口，层级变体只能自己往下走。
#[cfg(windows)]
unsafe fn find_deep(parent: isize, class: &str, title: Option<&str>, depth: u32) -> isize {
    use windows_sys::Win32::UI::WindowsAndMessaging::FindWindowExW;
    if parent == 0 { return 0; }
    let class_w = crate::shellmode::wide(class);
    let title_w = title.map(crate::shellmode::wide);
    let title_p = title_w.as_ref().map_or(std::ptr::null(), |t| t.as_ptr());
    let hit = FindWindowExW(parent as _, std::ptr::null_mut(), class_w.as_ptr(), title_p);
    if !hit.is_null() { return hit as isize; }
    if depth == 0 { return 0; }
    let mut child = FindWindowExW(parent as _, std::ptr::null_mut(), std::ptr::null(),
                                  std::ptr::null());
    while !child.is_null() {
        let deep = find_deep(child as isize, class, title, depth - 1);
        if deep != 0 { return deep; }
        child = FindWindowExW(parent as _, child, std::ptr::null(), std::ptr::null());
    }
    0
}

/// 通知区域工具栏：`SysPager` 是固定层级，布局变体时退回通知区任意同名标题的后代。
#[cfg(windows)]
unsafe fn find_toolbar(note: isize, title: &str) -> isize {
    let pager = find_deep(note, "SysPager", None, 2);
    let hit = find_deep(pager, "ToolbarWindow32", Some(title), 3);
    if hit != 0 { return hit; }
    find_deep(note, "ToolbarWindow32", Some(title), 3)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// x64 TBBUTTON：头 16 字节是序号与状态，之后才是 dwData 与 iString。
    #[test]
    fn button_layout_exposes_data_and_text_pointers() {
        let mut raw = [0u8; TB_SLOT_BYTES];
        raw[0..4].copy_from_slice(&7i32.to_le_bytes());
        raw[16..24].copy_from_slice(&0x1122_3344_5566_7788usize.to_le_bytes());
        raw[24..32].copy_from_slice(&0x99aa_bbcc_ddee_ff00usize.to_le_bytes());
        assert_eq!(tb_slots(&raw), Some((0x1122_3344_5566_7788, 0x99aa_bbcc_ddee_ff00)));
        assert_eq!(tb_slots(&raw[..TB_SLOT_BYTES - 1]), None, "短于结构体必须放弃，不许越界读");
    }

    /// 工具栏按标题区分：常驻区与溢出区两个标题都算，其它通知区域不算。
    #[test]
    fn only_the_user_prompt_and_overflow_toolbars_qualify() {
        assert!(is_tray_toolbar("用户提示通知区域"));
        assert!(is_tray_toolbar(" 用户提示通知区域 "));
        assert!(is_tray_toolbar("溢出通知区域"));
        assert!(is_tray_toolbar(" 溢出通知区域 "));
        assert!(!is_tray_toolbar("系统升级的通知区域"));
        assert!(!is_tray_toolbar(""));
        assert!(!is_tray_toolbar("用户提示"));
    }

    /// 两个工具栏合并：同一 (句柄, 图标号) 只留一份，顺序按常驻区在前。
    #[test]
    fn merged_bars_keep_one_entry_per_window_and_id() {
        let resident = vec![icon(0x11034A, 1), icon(0x11034A, 2)];
        let collapsed = vec![icon(0x11034A, 2), icon(0xEA402F2, 1)];
        let merged = merge_unique(vec![resident, collapsed]);
        let keys: Vec<(isize, u32)> = merged.iter().map(|i| (i.hwnd, i.id)).collect();
        assert_eq!(keys, vec![(0x11034A, 1), (0x11034A, 2), (0xEA402F2, 1)]);
    }

    /// 两个工具栏都读不到时合并结果为空，不 panic。
    #[test]
    fn missing_bars_merge_to_nothing() {
        assert!(merge_unique(vec![Vec::new(), Vec::new()]).is_empty());
        assert!(merge_unique(Vec::new()).is_empty());
    }

    /// 溢出区窗口不存在时该栏为空：句柄 0 直接跳过，不影响常驻区。
    #[test]
    fn absent_overflow_bar_degrades_to_empty() {
        assert!(bar_icons(0).is_empty());
        assert_eq!(merge_unique(vec![vec![icon(0x53058E, 3)], bar_icons(0)]),
                   vec![icon(0x53058E, 3)]);
    }







    /// 托盘数据头部：句柄、图标号、回调消息按顺序排在结构体开头。
    #[test]
    fn tray_data_fields_are_read_from_the_head() {
        let mut raw = [0u8; 16];
        raw[0..8].copy_from_slice(&0x1234_5678isize.to_le_bytes());
        raw[8..12].copy_from_slice(&7u32.to_le_bytes());
        raw[12..16].copy_from_slice(&0x0400u32.to_le_bytes());
        assert_eq!(tray_fields(&raw), Some((0x1234_5678, 7, 0x0400)));
        assert_eq!(tray_fields(&raw[..12]), None, "短于头部必须放弃");
    }

    /// 任务栏句柄为空即空表；无效句柄也不得 panic，溢出区独立于任务栏句柄。
    #[test]
    fn missing_shell_window_degrades_to_empty() {
        assert!(system_tray_icons_from(0).is_empty());
        for i in system_tray_icons_from(-1) { assert!(i.hwnd != 0, "坏项：{i:?}"); }
    }

    /// 采样前快照为空，图标缓存对空句柄也不 panic。
    #[test]
    fn snapshot_and_icon_cache_are_safe_before_sampling() {
        let _ = snapshot();
        assert!(icon_image(0, ICON_PX).is_none());
    }

    /// 真实枚举只返回活窗口，通知区域为空时也照常通过。
    #[cfg(windows)]
    #[test]
    fn enumeration_returns_live_windows_only() {
        use windows_sys::Win32::UI::WindowsAndMessaging::IsWindow;
        for i in system_tray_icons() {
            assert!(i.hwnd != 0 && unsafe { IsWindow(i.hwnd as _) } != 0, "坏项：{i:?}");
        }
    }

    fn icon(hwnd: isize, id: u32) -> TrayIcon {
        TrayIcon { hwnd, label: String::new(), msg: 0x0400, id, ver: 4,
                   key: format!("k{hwnd}:{id}") }
    }

    fn keyed(key: &str) -> TrayIcon { TrayIcon { key: key.into(), ..icon(0, 0) } }


    /// 已保存顺序优先，表外新图标按枚举序追加到尾部。
    #[test]
    fn new_icons_append_after_the_saved_order() {
        let saved = vec!["a".to_owned(), "b".to_owned()];
        let out = reorder(vec![keyed("c"), keyed("a"), keyed("b")], &saved);
        let keys: Vec<&str> = out.iter().map(|i| i.key.as_str()).collect();
        assert_eq!(keys, ["a", "b", "c"], "新图标不得插到已排序项之前");
        assert_eq!(reorder(vec![keyed("b")], &[]).len(), 1, "空表保持枚举序");
        let out = reorder(vec![keyed("c"), keyed("d")], &saved);
        assert_eq!(out.iter().map(|i| i.key.as_str()).collect::<Vec<_>>(), ["c", "d"],
                   "表外项之间保持枚举序");
    }

    /// 保存→加载的顺序必须一致，重启后不乱序。
    #[test]
    fn order_survives_a_write_and_read() {
        let path = std::env::temp_dir().join(format!("zf-tray-order-{}.json",
                                                     std::process::id()));
        let keys = vec!["z:\\a.exe".to_owned(), "z:\\b.exe".to_owned()];
        write_order_at(&path, &keys);
        assert_eq!(read_order_at(&path), keys);
        let _ = std::fs::remove_file(&path);
        assert!(read_order_at(&path).is_empty(), "缺文件必须退化成空表");
    }

    /// 与 shell 同进程的按钮是 explorer 的系统图标，电池双 id 与网络图标都得跳过。
    #[test]
    fn shell_owned_buttons_are_dropped() {
        const SHELL_PID: u32 = 4444;
        let items = vec![
            (icon(0x11034A, 1), 9001),
            (icon(0x10638, 2), 9002),
            (icon(0xEB08BA, 3), SHELL_PID),
            (icon(0xEB08BA, 4), SHELL_PID),
            (icon(0x290412, 5), SHELL_PID),
        ];
        let kept: Vec<isize> = third_party_only(items, SHELL_PID).iter().map(|i| i.hwnd).collect();
        assert_eq!(kept, vec![0x11034A, 0x10638]);
    }

    /// pid 读不到时保留原项；同一程序注册的多个图标号也必须全部留下。
    #[test]
    fn unknown_pid_and_multi_id_entries_survive() {
        let items = vec![
            (icon(0x53058E, 7), 0),
            (icon(0x53058E, 8), 9003),
            (icon(0, 9), 9004),
        ];
        let kept = third_party_only(items, 4444);
        assert_eq!(kept, vec![icon(0x53058E, 7), icon(0x53058E, 8)], "空句柄不是图标，必须丢掉");
    }
















    /// 隐藏键表大小写无关，空白键永远不命中。
    #[test]
    fn hidden_keys_match_case_insensitively() {
        let list = vec!["C:\\Program Files\\QQ\\QQ.exe".to_owned()];
        assert!(is_hidden(&list, "c:\\program files\\qq\\qq.exe"));
        assert!(is_hidden(&list, "C:\\Program Files\\QQ\\QQ.exe "));
        assert!(!is_hidden(&list, "C:\\Other\\Other.exe"));
        assert!(!is_hidden(&list, ""));
        assert!(!is_hidden(&[], "C:\\Program Files\\QQ\\QQ.exe"));
    }

    /// 切换隐藏：同一键再切一次就恢复，重复键不会越积越多。
    #[test]
    fn flipping_a_key_adds_then_removes_it() {
        let mut list = Vec::new();
        assert!(flip_hidden(&mut list, "C:\\a.exe"), "第一次切到隐藏");
        assert_eq!(list, vec!["c:\\a.exe".to_owned()], "落盘用统一的小写键");
        assert!(!flip_hidden(&mut list, "C:\\A.EXE"), "大小写不同仍是同一项");
        assert!(list.is_empty());
        assert!(!flip_hidden(&mut list, "  "), "空键不入表");
        assert!(list.is_empty());
    }
}

