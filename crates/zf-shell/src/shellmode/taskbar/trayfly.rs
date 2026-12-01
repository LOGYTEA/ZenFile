//! 托盘按溢出、通知、控制、网络、音量、语言栏排列，语言栏贴时钟。
//! 溢出按钮收起隐藏项，展开按进度淡入；窄屏先压缩普通按钮。
//! Win32 读写只在 `#[cfg(windows)]` 下，非 Windows 走空实现。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use egui::{pos2, Align2, Color32, CornerRadius, FontId, Rect, Stroke, StrokeKind};

use super::imebar::Layout;
use super::layout::{CLOCK_W, DESKTOP_W};
use super::panels::{PanelKind, PanelState};
use super::{BAR_ACCENT, BAR_DIVIDER, BAR_HOVER, BAR_TEXT, BAR_TEXT_FAINT, BAR_TEXT_SUB};
use crate::monoicons::{MonoIcon, MonoIconCache};

/// 托盘项：`ORDER` 顺序即几何与绘制顺序，时钟永远在最右。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Item { Overflow, Notify, Control, Net, Volume, Ime }

pub const ORDER: [Item; 6] = [
    Item::Overflow, Item::Notify, Item::Control, Item::Net, Item::Volume, Item::Ime,
];

const HIDDEN_END: usize = 3;
pub const IME_INDEX: usize = 5;
/// 溢出区动画：展开 160ms、收起 120ms。
pub const TRAY_EXPAND_IN: f32 = 0.16;
pub const TRAY_EXPAND_OUT: f32 = 0.12;
const TRAY_EXPAND_KEY: &str = "zf-tray-overflow";

impl Item {
    /// 通知与控制仍然落到原来的两个面板，点击行为不变。
    pub fn panel(self) -> Option<PanelKind> {
        match self {
            Item::Notify => Some(PanelKind::Notify),
            Item::Control => Some(PanelKind::Control),
            _ => None,
        }
    }

    fn is_hidden(self) -> bool { matches!(self, Item::Notify | Item::Control) }

    fn visibility(self, t: f32) -> f32 {
        if self.is_hidden() { t.clamp(0.0, 1.0) } else { 1.0 }
    }

    /// MonoIcon 图标；音量用图标字体的扬声器字形（MonoIcon 里没有扬声器）。
    fn mono(self) -> Option<MonoIcon> {
        Some(match self {
            // 溢出箭头与语言栏槽分别画内置字形和文字。
            Item::Overflow | Item::Ime => return None,
            Item::Net => MonoIcon::Cloud,
            Item::Volume => return None,
            Item::Notify => MonoIcon::Info,
            Item::Control => MonoIcon::Settings,
        })
    }

    /// 只有网络与音量还带悬停浮层：输入法改走点击下拉菜单。
    fn has_flyout(self) -> bool { matches!(self, Item::Net | Item::Volume) }
}

// ---------------------------------------------------------------------------
// 几何：纯计算
// ---------------------------------------------------------------------------

/// 普通托盘按钮宽度；空间不足时只压缩到 `MIN_SLOT_W`。
pub const SLOT_W: f32 = 24.0;
pub const MIN_SLOT_W: f32 = 18.0;
/// 输入法语言栏槽宽：槽里直接显示「中 / 英 + 输入模式」两行文字。
pub const IME_SLOT_W: f32 = 62.0;

/// 托盘最多占任务栏宽度的这一比例，其余宽度留给搜索框与窗口按钮。
const TRAY_BUDGET: f32 = 0.26;

/// 单项宽度：语言栏必须保持可读宽度，普通按钮在窄屏先压缩。
pub fn item_w(item: Item, scale: f32) -> f32 {
    match item {
        Item::Ime => IME_SLOT_W,
        _ => (SLOT_W * scale).clamp(MIN_SLOT_W, SLOT_W),
    }
}

/// 普通按钮的压缩系数：隐藏槽按展开进度计入预算，语言栏宽度不压缩。
pub fn slot_scale(full: Rect, expanded: f32) -> f32 {
    let t = expanded.clamp(0.0, 1.0);
    let normal = 3.0 + 2.0 * t;
    let budget = full.width() * TRAY_BUDGET - IME_SLOT_W;
    (budget / (normal * SLOT_W)).clamp(MIN_SLOT_W / SLOT_W, 1.0)
}

/// 按钮区总宽：收起态不含隐藏槽，展开态按进度计入隐藏槽。
pub fn tray_width(full: Rect, expanded: f32) -> f32 {
    let t = expanded.clamp(0.0, 1.0);
    let scale = slot_scale(full, t);
    ORDER.iter().map(|i| item_w(*i, scale) * i.visibility(t)).sum()
}

/// 时钟矩形：贴显示桌面区左缘，时间与日期两行都画在这里，永远是最右一块。
pub fn clock_rect(full: Rect) -> Rect {
    let right = (full.right() - DESKTOP_W).max(full.left());
    Rect::from_min_max(
        pos2((right - CLOCK_W).max(full.left()), full.top()),
        pos2(right, full.bottom()),
    )
}

/// 按钮区：紧贴时钟左侧，宽度 = 各按钮当前可见宽度之和。
pub fn tray_rect(full: Rect, expanded: f32) -> Rect {
    let w = tray_width(full, expanded);
    let right = clock_rect(full).left();
    Rect::from_min_max(
        pos2((right - w).max(full.left()), full.top()),
        pos2(right, full.bottom()),
    )
}

/// 隐藏区与常驻区的分隔线：位于溢出按钮和隐藏槽之后。
pub fn overflow_divider_x(full: Rect, tray: Rect, expanded: f32) -> f32 {
    let t = expanded.clamp(0.0, 1.0);
    let scale = slot_scale(full, t);
    let w = ORDER.iter().take(HIDDEN_END)
        .map(|it| item_w(*it, scale) * it.visibility(t)).sum::<f32>();
    tray.left() + w
}

/// 单个托盘按钮：按当前可见宽度依次排布，上下各留 4px、左右各留 1px。
pub fn button_rect(full: Rect, tray: Rect, expanded: f32, i: usize) -> Rect {
    let t = expanded.clamp(0.0, 1.0);
    let Some(&item) = ORDER.get(i) else { return Rect::NOTHING; };
    let scale = slot_scale(full, t);
    let w = item_w(item, scale) * item.visibility(t);
    let x = tray.left() + ORDER.iter().take(i)
        .map(|it| item_w(*it, scale) * it.visibility(t)).sum::<f32>();
    Rect::from_min_size(
        pos2(x + 1.0, tray.top() + 4.0),
        egui::vec2((w - 2.0).max(0.0), (tray.height() - 8.0).max(1.0)),
    )
}

// ---------------------------------------------------------------------------
// 输入法
// ---------------------------------------------------------------------------

/// 语言 ID 的主语言是中文（0x04）即为中文布局。
pub fn ime_is_chinese(langid: u16) -> bool { langid & 0xff == 0x04 }

pub fn ime_label(langid: u16) -> &'static str {
    if ime_is_chinese(langid) { "中" } else { "英" }
}

/// 语言栏第二行：输入法 / 布局名；名称都读不到时落到语言 ID，绝不留空。
pub fn ime_mode(langid: u16, layout: Option<&Layout>) -> String {
    let text = match layout {
        Some(l) if !l.ime.trim().is_empty() => l.ime.trim().to_owned(),
        // 「中文(简体, 中国)」这类名字太长，语言栏只要语言本身。
        Some(l) if !l.locale.trim().is_empty() => short_name(l.locale.trim()),
        Some(l) => super::imebar::fallback_locale(l.langid),
        None => super::imebar::fallback_locale(langid),
    };
    if text.trim().is_empty() { format!("{langid:04X}") } else { text }
}

/// 去掉语言名里的括号补充：「中文(简体, 中国)」→「中文」。
fn short_name(s: &str) -> String {
    match s.find(['(', '（']) {
        Some(i) if i > 0 => s[..i].trim_end().to_owned(),
        _ => s.to_owned(),
    }
}

/// 按槽宽截断标签：全角按字号宽、半角按 0.55 字号估算，末尾留一个省略号的位置。
pub fn fit_label(text: &str, max_px: f32, px: f32) -> String {
    let w = |c: char| if c.is_ascii() { px * 0.55 } else { px };
    if text.chars().map(w).sum::<f32>() <= max_px { return text.to_owned(); }
    let mut out = String::new();
    let mut acc = 0.0;
    for c in text.chars() {
        let cw = w(c);
        if acc + cw + px > max_px { break; }
        acc += cw;
        out.push(c);
    }
    let out = out.trim_end();
    if out.is_empty() { "…".to_owned() } else { format!("{out}…") }
}

/// 语言栏两行文字的锚点与字号：上一行「中 / 英」13px，下一行输入模式 8.5px。
pub fn ime_slot_lines(r: Rect) -> [(egui::Pos2, f32); 2] {
    [(pos2(r.center().x, r.center().y - 6.0), 13.0),
     (pos2(r.center().x, r.center().y + 7.5), 8.5)]
}

/// 前台窗口所在线程的键盘布局句柄：同一个语言 ID 下的多个输入法只有 HKL 能区分，
/// 语言栏据此判定「当前用的是哪一个」。
#[cfg(windows)]
pub(super) fn ime_hkl_now() -> isize {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetKeyboardLayout;
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};
    unsafe {
        // 前台窗口所在线程的布局才是用户当前真正在用的那个；没有前台窗口退回本线程。
        let fg = GetForegroundWindow();
        let tid = if fg.is_null() { 0 } else { GetWindowThreadProcessId(fg, std::ptr::null_mut()) };
        GetKeyboardLayout(tid) as isize
    }
}

#[cfg(not(windows))]
pub(super) fn ime_hkl_now() -> isize { 0 }

/// 布局切换的去向。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImePlan {
    /// 其它进程的前台窗口：投递请求，由它自己的线程处理。
    Post(isize),
    /// 前台是本进程的窗口（任务栏 / 面板 / 预览 / 浮层）：消息回流到任务栏线程会自锁。
    Local,
    /// 没有前台窗口：只刷新显示。
    None,
}

/// 前台窗口归属决定消息去向；本进程 PID 的窗口永远收不到输入语言请求。
pub fn ime_plan(fg: Option<(isize, u32)>, me: u32) -> ImePlan {
    match fg {
        None => ImePlan::None,
        Some((hwnd, pid)) if pid != me => ImePlan::Post(hwnd),
        Some(_) => ImePlan::Local,
    }
}

/// 切换一律交给后台线程：布局枚举与加载都可能读盘，落在 UI 线程上就是任务栏卡死。
fn ime_spawn<F: FnOnce() + Send + 'static>(act: F) {
    let _ = std::thread::Builder::new().name("zf-tray-ime".into()).spawn(act);
}

/// 指定布局的切换：菜单里选中哪一项就切到哪一项。
#[cfg(windows)]
pub(super) fn ime_switch_to(hkl: isize) {
    if hkl == 0 { return; }
    ime_spawn(move || ime_apply_now(hkl));
}

#[cfg(not(windows))]
pub(super) fn ime_switch_to(_hkl: isize) {}

/// 后台线程里的真实切换：跨进程只投递请求，本进程只落布局，绝不自投消息。
#[cfg(windows)]
fn ime_apply_now(hkl: isize) {
    use std::ffi::c_void;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        ActivateKeyboardLayout, KLF_SETFORPROCESS,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetForegroundWindow, GetWindowThreadProcessId, PostMessageW, SystemParametersInfoW,
        SPI_SETDEFAULTINPUTLANG, SPIF_SENDCHANGE, WM_INPUTLANGCHANGEREQUEST,
    };
    unsafe {
        let fg = GetForegroundWindow();
        // 点击到执行之间前台可能已经变了，投递前重新确认归属。
        let plan = if fg.is_null() { ImePlan::None } else {
            let mut pid = 0u32;
            GetWindowThreadProcessId(fg, &mut pid);
            ime_plan(Some((fg as isize, pid)), std::process::id())
        };
        match plan {
            // 跨进程：目标窗口自己的线程处理，投递完立刻返回，不等结果。
            ImePlan::Post(hwnd) => {
                PostMessageW(hwnd as _, WM_INPUTLANGCHANGEREQUEST, 0, hkl as isize);
            }
            // 本进程窗口：一个消息都不发，只把本进程布局落成目标语言。
            ImePlan::Local => {
                ActivateKeyboardLayout(hkl as _, KLF_SETFORPROCESS);
                SystemParametersInfoW(SPI_SETDEFAULTINPUTLANG, 0, hkl as *mut c_void,
                                      SPIF_SENDCHANGE);
            }
            ImePlan::None => {}
        }
    }
}

// ---------------------------------------------------------------------------
// 语言栏下拉：真实布局表
// ---------------------------------------------------------------------------

/// 下拉菜单尺寸与动画：展开 160ms 淡入并上浮 5px，收起 120ms 淡出。
const IME_MENU_W: f32 = 208.0;
const IME_ROW_H: f32 = 26.0;
const IME_MENU_PAD: f32 = 4.0;
const IME_MENU_MAX_ROWS: usize = 12;
pub const IME_MENU_IN: f32 = 0.16;
pub const IME_MENU_OUT: f32 = 0.12;
pub const IME_MENU_RISE: f32 = 5.0;
/// 切换布局后的高亮脉冲时长。
pub const IME_PULSE_SECS: f32 = 0.12;
const IME_MENU_KEY: &str = "zf-tray-ime-menu";
/// 布局表刷新间隔：装了新输入法后下拉要能跟上。
const IME_LIST_MS: u128 = 3_000;

/// 下拉满展开高度：行高 × 行数 + 上下留白。
pub fn ime_menu_height(rows: usize) -> f32 {
    IME_MENU_PAD * 2.0 + rows.clamp(1, IME_MENU_MAX_ROWS) as f32 * IME_ROW_H
}

/// 屏幕点落在第几行；留白或菜单外返回 `None`。
pub fn ime_row_at(p: egui::Pos2, menu: Rect, rows: usize) -> Option<usize> {
    let rows = rows.min(IME_MENU_MAX_ROWS);
    if !Rect::from_min_max(menu.min, menu.max).contains(p) { return None; }
    let local = p.y - menu.top() - IME_MENU_PAD;
    if local < 0.0 { return None; }
    let i = (local / IME_ROW_H) as usize;
    (i < rows).then_some(i)
}

/// 按下位置的下场：选中某行 / 收起下拉 / 交给任务栏自己处理。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImePress { Row(usize), Close, Ignore }

pub fn ime_menu_press(at: egui::Pos2, menu: Rect, bar: Rect, rows: usize) -> ImePress {
    match ime_row_at(at, menu, rows) {
        Some(i) => ImePress::Row(i),
        // 菜单留白与任务栏本身由各自的逻辑处理。
        None if menu.contains(at) || bar.contains(at) => ImePress::Ignore,
        None => ImePress::Close,
    }
}

fn ime_layout_slot() -> &'static Mutex<Vec<Layout>> {
    static S: OnceLock<Mutex<Vec<Layout>>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(Vec::new()))
}

/// 布局枚举要读注册表与输入法 DLL，落在后台线程；下拉打开时只读快照。
fn start_ime_layout_worker() {
    static STARTED: AtomicBool = AtomicBool::new(false);
    if STARTED.swap(true, Ordering::Relaxed) { return; }
    let _ = std::thread::Builder::new().name("zf-tray-ime-list".into()).spawn(|| loop {
        let list = super::imebar::read_layouts();
        if let Ok(mut slot) = ime_layout_slot().lock() {
            if !list.is_empty() && *slot != list { *slot = list; }
        }
        std::thread::sleep(Duration::from_millis(IME_LIST_MS as u64));
    });
}

fn ime_layout_snapshot() -> Vec<Layout> {
    ime_layout_slot().lock().map(|g| g.clone()).unwrap_or_default()
}

/// 立即视口收不到鼠标事件，下拉的命中判定直接读系统指针。
#[cfg(windows)]
fn cursor_now() -> Option<egui::Pos2> {
    use windows_sys::Win32::Foundation::POINT;
    use windows_sys::Win32::UI::WindowsAndMessaging::GetCursorPos;
    let mut p = POINT { x: 0, y: 0 };
    (unsafe { GetCursorPos(&mut p) } != 0).then(|| pos2(p.x as f32, p.y as f32))
}

#[cfg(not(windows))]
fn cursor_now() -> Option<egui::Pos2> { None }

#[cfg(windows)]
fn lbutton_now() -> bool {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON};
    (unsafe { GetAsyncKeyState(VK_LBUTTON as i32) } as u16) & 0x8000 != 0
}

#[cfg(not(windows))]
fn lbutton_now() -> bool { false }

// ---------------------------------------------------------------------------
// 网络
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NetKind { Wifi, Ethernet, Disconnected }

impl NetKind {
    pub fn label(self) -> &'static str {
        match self {
            NetKind::Wifi => "Wi-Fi",
            NetKind::Ethernet => "以太网",
            NetKind::Disconnected => "断开",
        }
    }
}

/// 网卡介质类型 → 连接类型；回环、隧道等其余介质不算用户连接。
pub fn kind_from_iftype(if_type: u32) -> Option<NetKind> {
    match if_type {
        71 => Some(NetKind::Wifi),     // IF_TYPE_IEEE80211
        6 => Some(NetKind::Ethernet),  // IF_TYPE_ETHERNET_CSMACD
        _ => None,
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Net {
    kind: Option<NetKind>,
    pub name: String,
    pub ip: String,
}

impl Net {
    pub fn new(kind: Option<NetKind>, name: String, ip: String) -> Self {
        Self { kind, name, ip }
    }

    pub fn kind(&self) -> NetKind { self.kind.unwrap_or(NetKind::Disconnected) }

    pub fn label(&self) -> &'static str { self.kind().label() }

    /// 浮层第二行：连接名 + IPv4；未连接时给出明确文字。
    pub fn detail(&self) -> String {
        match (self.name.is_empty(), self.ip.is_empty()) {
            (false, false) => format!("{} · {}", self.name, self.ip),
            (false, true) => self.name.clone(),
            (true, false) => self.ip.clone(),
            (true, true) => "未连接".to_owned(),
        }
    }
}

/// 名字里带这些关键字的不是用户实际在用的链路（虚拟网卡会抢在前面）。
const VIRTUAL_HINTS: [&str; 8] = [
    "vmware", "virtualbox", "vethernet", "hyper-v", "loopback", "tap-", "bluetooth", "tailscale",
];

fn looks_virtual(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    VIRTUAL_HINTS.iter().any(|h| lower.contains(h))
}

#[cfg(windows)]
fn net_now() -> Net {
    use std::ffi::c_void;
    use windows_sys::Win32::NetworkManagement::IpHelper::{
        FreeMibTable, GetAdaptersInfo, GetIfTable2, IP_ADAPTER_INFO, MIB_IF_ROW2, MIB_IF_TABLE2,
    };

    fn ip_string(raw: &[i8]) -> String {
        let n = raw.iter().position(|c| *c == 0).unwrap_or(raw.len());
        let bytes: Vec<u8> = raw[..n].iter().map(|c| *c as u8).collect();
        String::from_utf8_lossy(&bytes).trim().to_owned()
    }

    // 链路状态与连接名：OperStatus 为 Up 的以太网 / Wi-Fi 才算连上。
    let mut links: Vec<(u32, NetKind, String)> = Vec::new();
    let t_if = std::time::Instant::now();
    unsafe {
        let mut table: *mut MIB_IF_TABLE2 = std::ptr::null_mut();
        if GetIfTable2(&mut table) == 0 && !table.is_null() {
            let rows = std::slice::from_raw_parts(
                &(*table).Table as *const _ as *const MIB_IF_ROW2,
                (*table).NumEntries as usize);
            for row in rows {
                if row.OperStatus != 1 || row.MediaConnectState != 1 { continue; }
                // WFP 过滤层与物理网卡同名同型，位标志能唯一区分（bit1 = FilterInterface）。
                if row.InterfaceAndOperStatusFlags._bitfield & 0x02 != 0 { continue; }
                let Some(kind) = kind_from_iftype(row.Type) else { continue };
                let alias = String::from_utf16_lossy(
                    &row.Alias[..row.Alias.iter().position(|c| *c == 0).unwrap_or(row.Alias.len())]);
                if alias.is_empty() || looks_virtual(&alias) { continue; }
                links.push((row.InterfaceIndex, kind, alias));
            }
            FreeMibTable(table as *const c_void);
        }
    }
    let p_if = t_if.elapsed().as_micros();
    let t_ip = std::time::Instant::now();
    if links.is_empty() {
        return Net::default();
    }
    // 同时插网线又连 Wi-Fi 时以 Wi-Fi 为准，和系统托盘的显示一致。
    links.sort_by_key(|(_, k, _)| if *k == NetKind::Wifi { 0 } else { 1 });
    let (index, kind, name) = links.remove(0);

    // IPv4：GetAdaptersInfo 的 Index 与 InterfaceIndex 同源。
    let mut ip = String::new();
    unsafe {
        let mut size = 0u32;
        GetAdaptersInfo(std::ptr::null_mut(), &mut size);
        if size > 0 {
            let mut buf = vec![0u8; size as usize];
            if GetAdaptersInfo(buf.as_mut_ptr() as *mut IP_ADAPTER_INFO, &mut size) == 0 {
                let mut cur = buf.as_ptr() as *const IP_ADAPTER_INFO;
                while !cur.is_null() {
                    let a = &*cur;
                    if a.Index == index {
                        let s = ip_string(&a.IpAddressList.IpAddress.String);
                        if !s.is_empty() && s != "0.0.0.0" { ip = s; }
                        break;
                    }
                    cur = a.Next;
                }
            }
        }
    }
    let p_ip = t_ip.elapsed().as_micros();
    // GetIfTable2 在部分机器上要 3~5 秒：只在慢的时候留痕，正常情况不刷日志。
    if p_if > 500_000 || p_ip > 500_000 {
        crate::shellmode::guard::log(&format!(
            "taskbar: netprobe slow if={p_if}us ip={p_ip}us links={}", links.len()));
    }
    Net::new(Some(kind), name, ip)
}

/// 网卡快照：后台线程填，UI 线程只读。
fn net_slot() -> &'static Mutex<Option<Net>> {
    static S: OnceLock<Mutex<Option<Net>>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(None))
}

/// 起一次网卡采样线程。`GetIfTable2` 会阻塞数秒，绝不能落在 UI 线程上，
/// 否则任务栏窗口几秒不取消息，系统判定「未响应」。
fn start_net_worker() {
    static STARTED: AtomicBool = AtomicBool::new(false);
    if STARTED.swap(true, Ordering::Relaxed) { return; }
    let _ = std::thread::Builder::new().name("zf-tray-net".into()).spawn(|| loop {
        let net = net_now();
        if let Ok(mut slot) = net_slot().lock() { *slot = Some(net); }
        std::thread::sleep(Duration::from_secs(1));
    });
}

/// 当前网卡快照；后台线程还没采到时按「未连接」处理。
fn net_snapshot() -> Option<Net> { net_slot().lock().ok().and_then(|g| g.clone()) }

/// 控制中心的网络开关：有已连接的硬件网卡才算联网。
pub fn net_online() -> bool {
    net_snapshot().is_some_and(|n| n.kind() != NetKind::Disconnected)
}

#[cfg(not(windows))]
fn net_now() -> Net { Net::default() }

#[cfg(windows)]
fn open_settings(uri: &str) {
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    let verb = crate::shellmode::wide("open");
    let path = crate::shellmode::wide(uri);
    unsafe {
        ShellExecuteW(std::ptr::null_mut(), verb.as_ptr(), path.as_ptr(),
                      std::ptr::null(), std::ptr::null(), SW_SHOWNORMAL);
    }
}

#[cfg(not(windows))]
fn open_settings(_uri: &str) {}

// ---------------------------------------------------------------------------
// 音量
// ---------------------------------------------------------------------------

pub fn clamp_percent(p: i32) -> u32 { p.clamp(0, 100) as u32 }

/// 滑条轨道上的横坐标 → 百分比，越界一律夹到 0..=100。
pub fn volume_at(track: Rect, x: f32) -> u32 {
    if track.width() <= 0.0 { return 0; }
    clamp_percent((((x - track.left()) / track.width()) * 100.0).round() as i32)
}

// ---------------------------------------------------------------------------
// 浮层
// ---------------------------------------------------------------------------

const DWELL_MS: u128 = 150;
/// 指针离开按钮后浮层还能活多久：留出「从按钮移到浮层」的时间。
const GRACE_MS: u128 = 260;
const FLYOUT_GAP: f32 = 6.0;
const FLYOUT_KEY: &str = "zf-tray-flyout";

fn flyout_size(item: Item) -> (f32, f32) {
    match item {
        // 输入法槽点击出下拉菜单，不再有悬停浮层。
        Item::Overflow | Item::Ime => (0.0, 0.0),
        Item::Net => (216.0, 70.0),
        Item::Volume => (208.0, 76.0),
        Item::Notify | Item::Control => (0.0, 0.0),
    }
}

#[cfg(windows)]
fn work_area() -> Option<(f32, f32, f32, f32)> {
    use windows_sys::Win32::Foundation::RECT;
    use windows_sys::Win32::UI::WindowsAndMessaging::{SystemParametersInfoW, SPI_GETWORKAREA};
    let mut r = RECT { left: 0, top: 0, right: 0, bottom: 0 };
    let ok = unsafe { SystemParametersInfoW(SPI_GETWORKAREA, 0, &mut r as *mut _ as *mut _, 0) };
    (ok != 0 && r.right > r.left).then(|| {
        (r.left as f32, r.top as f32, r.right as f32, r.bottom as f32)
    })
}

#[cfg(not(windows))]
fn work_area() -> Option<(f32, f32, f32, f32)> { None }

fn work_area_pt(ppp: f32) -> Option<(f32, f32, f32, f32)> {
    let ppp = ppp.max(0.01);
    work_area().map(|(l, t, r, b)| (l / ppp, t / ppp, r / ppp, b / ppp))
}

/// 浮层落点：水平对齐按钮，垂直贴任务栏上沿之上；工作区内夹住。
fn flyout_origin(btn_x: f32, btn_w: f32, bar_top: f32, size: (f32, f32),
                 work: Option<(f32, f32, f32, f32)>) -> (f32, f32) {
    let (w, h) = size;
    let mut x = btn_x + btn_w * 0.5 - w * 0.5;
    let mut y = bar_top - h - FLYOUT_GAP;
    if let Some((l, t, r, b)) = work {
        x = x.clamp(l, (r - w).max(l));
        y = y.clamp(t, (b - h).max(t));
    } else {
        x = x.max(0.0);
        y = y.max(0.0);
    }
    (x, y)
}

/// 图标字体可能因为素材缺失没被绑定（此时用 `icon_font` 会 panic）。
pub(super) fn icon_font_ready(ctx: &egui::Context) -> bool {
    ctx.fonts(|f| f.families().contains(&crate::theme::icon_font_id()))
}

// ---------------------------------------------------------------------------
// 托盘状态
// ---------------------------------------------------------------------------

const QUICK_MS: u128 = 500;

pub struct Tray {
    /// 当前布局的语言 ID（「中 / 英」由它判定）。
    ime: u16,
    /// 当前布局句柄：下拉里据此标出选中项。
    ime_hkl: isize,
    /// 语言栏第二行：输入模式 / 布局名。
    ime_mode: String,
    /// 真实布局表快照，由后台线程填充。
    layouts: Vec<Layout>,
    /// 语言栏下拉是否打开；`menu_t` 是展开 / 收起进度。
    menu_open: bool,
    menu_was_open: bool,
    menu_t: f32,
    /// 上一帧左键是否按下：系统按键状态只能靠跳变识别「按下这一下」。
    menu_was_down: bool,
    /// 语言栏槽矩形（任务栏内坐标）：下拉锚点与「点外部关闭」都靠它。
    ime_rect: Rect,
    /// 溢出区是否展开；`expanded_t` 是 0..=1 几何进度。
    expanded: bool,
    expanded_t: f32,
    last_layouts: Instant,
    net: Net,
    vol: u32,
    /// 本帧指针所在的按钮。
    hot: Option<Item>,
    hot_at: Instant,
    /// 浮层当前对应的项（按钮移开后靠 `seen` 续命）。
    open: Option<Item>,
    seen: Instant,
    /// 上一帧指针是否落在浮层窗口内：浮层是独立视口，任务栏看不到它的指针。
    in_flyout: bool,
    /// 浮层锚点按钮，任务栏内坐标。
    anchor: Rect,
    flashes: u64,
    /// 点完输入法后要跳过的重采样轮数：切换还在目标窗口队列里。
    ime_hold: u8,
    last_quick: Instant,
    /// 本帧点了带面板的托盘按钮：任务栏根视口据此同帧清掉预览。
    panel_clicked: bool,
}

impl Default for Tray {
    fn default() -> Self {
        start_net_worker();
        start_ime_layout_worker();
        let hkl = ime_hkl_now();
        let langid = (hkl as usize & 0xffff) as u16;
        Self {
            ime: langid,
            ime_hkl: hkl,
            ime_mode: ime_mode(langid, None),
            layouts: Vec::new(),
            menu_open: false,
            menu_was_open: false,
            menu_t: 0.0,
            menu_was_down: false,
            ime_rect: Rect::NOTHING,
            expanded: false,
            expanded_t: 0.0,
            last_layouts: Instant::now() - Duration::from_millis(IME_LIST_MS as u64),
            net: Net::default(),
            vol: super::quick::volume_percent().min(100),
            hot: None,
            hot_at: Instant::now(),
            open: None,
            seen: Instant::now(),
            in_flyout: false,
            anchor: Rect::NOTHING,
            flashes: 0,
            ime_hold: 0,
            last_quick: Instant::now(),
            panel_clicked: false,
        }
    }
}

impl Tray {
    /// 推进溢出区动画：展开 160ms、收起 120ms。
    pub fn advance(&mut self, ctx: &egui::Context) {
        let (target, secs) = if self.expanded { (1.0, TRAY_EXPAND_IN) }
                             else { (0.0, TRAY_EXPAND_OUT) };
        self.expanded_t = crate::anim::number(ctx, TRAY_EXPAND_KEY, target, secs);
    }

    pub fn expanded_t(&self) -> f32 { self.expanded_t }

    /// 刷新真实状态：布局号与音量每 0.5s 直接问系统（微秒级），
    /// 网卡只读后台线程的快照——枚举网卡会阻塞数秒，不能占 UI 线程。
    pub fn sample(&mut self) {
        start_net_worker();
        start_ime_layout_worker();
        if self.last_quick.elapsed().as_millis() >= QUICK_MS {
            self.last_quick = Instant::now();
            // 刚切过的布局先让后台线程跑完，否则重采样会把标签读回旧值闪一下。
            if self.ime_hold > 0 {
                self.ime_hold -= 1;
            } else {
                self.ime_hkl = ime_hkl_now();
                self.ime = (self.ime_hkl as usize & 0xffff) as u16;
            }
            self.ime_mode = ime_mode(self.ime, self.layout_at(self.ime_hkl));
            self.vol = super::quick::volume_percent().min(100);
        }
        if self.last_layouts.elapsed().as_millis() >= IME_LIST_MS {
            self.last_layouts = Instant::now();
            let list = ime_layout_snapshot();
            if !list.is_empty() { self.layouts = list; }
            self.ime_mode = ime_mode(self.ime, self.layout_at(self.ime_hkl));
        }
        if let Some(net) = net_snapshot() {
            if net != self.net { self.net = net; }
        }
    }

    fn layout_at(&self, hkl: isize) -> Option<&Layout> {
        self.layouts.iter().find(|l| l.hkl == hkl)
    }

    /// 下拉行：真实布局表；后台线程还没采到时用当前布局兜底，绝不留一个空菜单。
    fn ime_rows(&self) -> Vec<Layout> {
        if !self.layouts.is_empty() { return self.layouts.clone(); }
        vec![Layout { hkl: self.ime_hkl, langid: self.ime,
                      locale: String::new(), ime: String::new() }]
    }

    /// 点语言栏槽：面板 / 托盘浮层 / 预览在屏时不弹，其余情况开关下拉。
    fn toggle_ime_menu(&mut self, blocked: bool) {
        self.menu_open = if blocked { false } else { !self.menu_open };
        crate::shellmode::guard::log(&format!("taskbar: ime toggle blocked={blocked} open={}",
                                   self.menu_open));
    }

    pub fn ime_menu_open(&self) -> bool { self.menu_open }

    /// 下拉是否占屏（含淡出）：根视口据此停掉预览与托盘浮层。
    pub fn ime_menu_blocking(&self) -> bool { self.menu_open || self.menu_t > 0.001 }

    pub fn close_ime_menu(&mut self) {
        self.menu_open = false;
        self.menu_was_open = false;
    }

    /// 选中菜单项：显示立刻跟上目标，真实切换交给后台线程。
    fn switch_ime(&mut self, hkl: isize) {
        self.apply_ime(hkl);
        ime_switch_to(hkl);
    }

    /// 只改显示状态：语言 ID、第二行文字与 120ms 高亮，不碰任何系统调用。
    fn apply_ime(&mut self, hkl: isize) {
        if hkl == 0 { return; }
        self.ime_hkl = hkl;
        self.ime = (hkl as usize & 0xffff) as u16;
        self.ime_mode = ime_mode(self.ime, self.layout_at(hkl));
        self.ime_hold = 2;
        self.flashes = self.flashes.wrapping_add(1);
        self.last_quick = Instant::now();
        self.close_ime_menu();
    }

    fn click(&mut self, item: Item, panel: &mut PanelState, blocked: bool) {
        match item {
            Item::Overflow => self.expanded = !self.expanded,
            Item::Ime => self.toggle_ime_menu(blocked),
            Item::Net => open_settings("ms-settings:network"),
            Item::Volume => super::quick::toggle_mute(),
            Item::Notify | Item::Control => {}
        }
        if let Some(kind) = item.panel() {
            panel.toggle(kind);
            // 面板与浮层、预览是三个 always-on-top 视口：开面板的同帧先让浮层退场。
            self.open = None;
            self.in_flyout = false;
            self.panel_clicked = true;
        }
        self.vol = super::quick::volume_percent().min(100);
    }

    /// 浮层当前是否占屏：任务栏根视口据此停掉悬停预览。
    pub fn open(&self) -> bool { self.open.is_some() }

    /// 指针换到别的按钮才算「重新停留」；同一按钮上停住不能重置计时，
    /// 否则 `hot_at` 每帧刷新，浮层永远不会弹出来。
    fn hover_changed(&self, item: Item) -> bool { self.hot != Some(item) }

    /// 取走「点了带面板的按钮」标记，一帧只生效一次。
    pub fn take_panel_click(&mut self) -> bool { std::mem::take(&mut self.panel_clicked) }

    fn set_vol(&mut self, p: u32) {
        super::quick::set_volume_percent(clamp_percent(p as i32));
        self.vol = super::quick::volume_percent().min(100);
    }

    /// 任务栏内的按钮区：hover / 按下 / 切换三种背景各有独立缓动；
    /// 语言栏恒在最右，隐藏槽按展开进度淡入。
    pub fn bar(&mut self, ui: &egui::Ui, full: Rect, panel: &mut PanelState,
               icons: &mut MonoIconCache, preview_shown: bool) {
        let ctx = ui.ctx();
        let t = self.expanded_t.clamp(0.0, 1.0);
        let tray = tray_rect(full, t);
        let scroll = ui.input(|i| i.smooth_scroll_delta.y);
        let mut hot_now = None;
        // 面板（含淡出）、托盘浮层或悬停预览在屏时，语言栏下拉不许弹出来。
        let blocked = preview_shown || panel.open.is_some() || panel.shown.is_some()
            || self.open.is_some();
        let ime_r = button_rect(full, tray, t, IME_INDEX);
        self.ime_rect = ime_r;
        // 下拉打开时按到任务栏别处先收起；按在语言栏槽上交给 clicked() 自己开关。
        let (pressed, at) = ctx.input(|i| (i.pointer.any_pressed(), i.pointer.interact_pos()));
        if self.menu_open && pressed && !at.is_some_and(|p| ime_r.contains(p)) {
            self.menu_open = false;
        }
        let p = ui.painter();
        p.vline(tray.left(), tray.y_range(), Stroke::new(1.0_f32, BAR_DIVIDER));
        p.vline(overflow_divider_x(full, tray, t), tray.y_range(),
                Stroke::new(1.0_f32, BAR_DIVIDER));
        for (i, item) in ORDER.iter().enumerate() {
            let vis = item.visibility(t);
            if vis <= 0.004 { continue; }
            let r = button_rect(full, tray, t, i);
            let resp = ui.interact(r, ui.id().with(("tray", i)), egui::Sense::click());
            let ht = crate::anim::fade(ctx, ("zf-tray-hover", i), resp.hovered(), crate::anim::HOVER);
            let down_at = resp.is_pointer_button_down_on();
            let down = crate::anim::fade(ctx, ("zf-tray-press", i), down_at, crate::anim::FAST);
            let lit = (ht * 0.55).max(down * 0.85);
            let body = crate::anim::scale(r,
                crate::anim::pressed_scale(ctx, ("zf-tray-scale", i), down_at));
            if lit > 0.004 {
                p.rect_filled(body, CornerRadius::same(6), crate::anim::dim(BAR_HOVER, lit));
            }
            // 切换输入法后 120ms 高亮，明确告诉用户这一下切到了哪个布局（首帧不闪）。
            if *item == Item::Ime && self.flashes > 0 {
                let flash = crate::anim::pulse(ctx, "zf-tray-ime-flash", self.flashes,
                                               IME_PULSE_SECS);
                if flash > 0.004 {
                    p.rect_filled(body, CornerRadius::same(6),
                                  crate::anim::dim(BAR_ACCENT, flash * 0.35));
                }
            }
            match item {
                Item::Ime => self.paint_ime_slot(p, r),
                Item::Overflow => self.paint_overflow(ui, r, t),
                _ => self.paint_icon(ui, icons, *item, r, vis),
            }
            if resp.clicked() { self.click(*item, panel, blocked); }
            if resp.hovered() {
                if self.hover_changed(*item) { self.hot_at = Instant::now(); }
                hot_now = Some(*item);
                self.anchor = r;
                if item.has_flyout() {
                    // 停留够 DWELL_MS 才展开；空闲时 egui 不重绘，必须自己约一次。
                    let left = DWELL_MS.saturating_sub(self.hot_at.elapsed().as_millis());
                    if left > 0 {
                        ctx.request_repaint_after(Duration::from_millis(left as u64 + 1));
                    }
                }
                if *item == Item::Volume && scroll.abs() > 0.5 {
                    let notches = (scroll.abs() / 50.0).round().max(1.0) as i32;
                    let step = 2 * notches;
                    let target = if scroll > 0.0 { self.vol as i32 + step }
                                 else { self.vol as i32 - step };
                    self.set_vol(clamp_percent(target));
                }
            }
        }
        self.hot = hot_now;
    }

    fn paint_icon(&self, ui: &egui::Ui, icons: &mut MonoIconCache, item: Item, r: Rect,
                  alpha: f32) {
        // 通知与控制的图标颜色与接管前一致，只补 hover / 按下动画。
        let base = if item == Item::Volume && self.vol == 0 { BAR_TEXT_FAINT } else { BAR_TEXT };
        match item.mono() {
            Some(icon) => {
                if let Some(tex) = icons.get(ui.ctx(), icon, 32, base) {
                    let dr = Rect::from_center_size(r.center(), egui::vec2(16.0, 16.0));
                    ui.painter().image(tex.id(), dr,
                                       Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                                       crate::anim::dim(Color32::WHITE, alpha));
                }
            }
            None => {
                // 扬声器：MonoIcon 无此字形，用项目图标字体的 AUDIO 字形，同样吃主题色。
                if item == Item::Volume && icon_font_ready(ui.ctx()) {
                    ui.painter().text(r.center(), Align2::CENTER_CENTER,
                                      crate::theme::ic::AUDIO, crate::theme::icon_font(15.0),
                                      crate::anim::dim(base, alpha));
                }
            }
        }
    }

    /// 溢出箭头用字体内置的上下字形交叉淡入，状态变化不瞬切。
    fn paint_overflow(&self, ui: &egui::Ui, r: Rect, t: f32) {
        if !icon_font_ready(ui.ctx()) { return; }
        let p = ui.painter();
        let center = r.center();
        if t < 0.996 {
            p.text(center, Align2::CENTER_CENTER, crate::theme::ic::CHEVRON_DOWN,
                   crate::theme::icon_font(9.0), crate::anim::dim(BAR_TEXT_SUB, 1.0 - t));
        }
        if t > 0.004 {
            p.text(center, Align2::CENTER_CENTER, crate::theme::ic::CHEVRON_UP,
                   crate::theme::icon_font(9.0), crate::anim::dim(BAR_TEXT, t));
        }
    }

    /// 任务栏内的语言栏：上一行「中 / 英」13px，下一行输入模式 8.5px，
    /// 两行都居中并按槽宽截断，不溢出槽、不溢出任务栏高度。
    fn paint_ime_slot(&self, p: &egui::Painter, r: Rect) {
        let zh = ime_is_chinese(self.ime);
        let [(top, top_px), (bottom, bottom_px)] = ime_slot_lines(r);
        let p = p.with_clip_rect(r);
        p.text(top, Align2::CENTER_CENTER, ime_label(self.ime), FontId::proportional(top_px),
               if zh { BAR_ACCENT } else { BAR_TEXT });
        let mode = fit_label(&self.ime_mode, (r.width() - 4.0).max(8.0), bottom_px);
        p.text(bottom, Align2::CENTER_CENTER, mode, FontId::proportional(bottom_px),
               BAR_TEXT_SUB);
    }

    /// 推进浮层状态机；`blocked` = 面板（含淡出）或悬停预览正在占屏。
    fn step(&mut self, now: Instant, blocked: bool) -> Option<Item> {
        if blocked {
            // 三种视口几何相交且 z-order 不可控，任一方在屏上浮层就立即让位。
            self.open = None;
            self.in_flyout = false;
            return None;
        }
        if self.in_flyout { self.seen = now; }
        let dwell_done = self.hot_at.elapsed().as_millis() >= DWELL_MS;
        if let Some(i) = self.hot.filter(|i| i.has_flyout() && dwell_done) {
            self.open = Some(i);
            self.seen = now;
        }
        if self.open.is_some() && now.duration_since(self.seen).as_millis() > GRACE_MS {
            self.open = None;
        }
        self.open
    }

    /// 悬停浮层：独立视口，指针移到浮层上时靠 `in_flyout` 续命。
    pub fn flyout(&mut self, ctx: &egui::Context, bar_rect: (f32, f32, f32, f32),
                  theme: &crate::theme::Theme, blocked: bool) {
        let Some(item) = self.step(Instant::now(), blocked) else {
            self.in_flyout = false;
            crate::popup::reset(ctx, FLYOUT_KEY);
            return;
        };
        let ppp = ctx.pixels_per_point().max(0.01);
        let (w, h) = flyout_size(item);
        let anchor = self.anchor;
        let btn_x = bar_rect.0 / ppp + anchor.left();
        let btn_w = anchor.width() / ppp;
        let origin = flyout_origin(btn_x, btn_w, bar_rect.1 / ppp, (w, h), work_area_pt(ppp));
        let gate = crate::popup::frame(ctx, FLYOUT_KEY, true);
        // 浮层要淡入：动画跑在浮层自己的上下文里，帧率由它自己申请。
        ctx.request_repaint_after(Duration::from_millis(16));
        let mut hovered = false;
        let mut new_vol = None;
        let builder = egui::ViewportBuilder::default()
            .with_title("ZenFile 托盘")
            .with_decorations(false)
            .with_resizable(false)
            .with_inner_size([w, h])
            .with_min_inner_size([w, h])
            .with_max_inner_size([w, h])
            .with_position([origin.0, origin.1])
            .with_always_on_top()
            .with_taskbar(false)
            .with_visible(gate.visible);
        let net = self.net.clone();
        let vol = self.vol;
        ctx.show_viewport_immediate(
            egui::ViewportId::from_hash_of(FLYOUT_KEY),
            builder,
            |vctx, class| {
                if class == egui::ViewportClass::Embedded { return; }
                hovered = vctx.input(|i| i.pointer.has_pointer());
                let t = crate::anim::since_change(vctx, "zf-tray-fly", item as u8, 0.20);
                egui::CentralPanel::default()
                    .frame(egui::Frame::NONE.fill(theme.popup))
                    .show(vctx, |ui| {
                        new_vol = paint_flyout(ui, item, (w, h), &net, vol, theme, t);
                    });
            },
        );
        self.in_flyout = hovered;
        if let Some(v) = new_vol { self.set_vol(v); }
    }

    /// 语言栏下拉：列出 `GetKeyboardLayoutList` 的真实布局，临时浮层视口。
    /// 展开 160ms 淡入并上浮 5px，收起 120ms 淡出；`blocked` = 面板 / 浮层 / 预览在屏。
    pub fn ime_menu(&mut self, ctx: &egui::Context, bar_rect: (f32, f32, f32, f32),
                    theme: &crate::theme::Theme, blocked: bool) {
        if blocked {
            // 任一方占屏：下拉立即收场，动画状态归零，不与它们同屏。
            self.close_ime_menu();
            self.menu_t = 0.0;
            crate::anim::snap(ctx, IME_MENU_KEY, 0.0);
            crate::popup::reset(ctx, IME_MENU_KEY);
            return;
        }
        // 打开的首帧必须从 0 出发，否则缓动会直接跳到满展开。
        if self.menu_open && !self.menu_was_open { crate::anim::snap(ctx, IME_MENU_KEY, 0.0); }
        self.menu_was_open = self.menu_open;
        let (target, secs) = if self.menu_open { (1.0, IME_MENU_IN) } else { (0.0, IME_MENU_OUT) };
        self.menu_t = crate::anim::number(ctx, IME_MENU_KEY, target, secs);
        crate::shellmode::guard::log(&format!("taskbar: ime menu t={:.3} open={}", self.menu_t,
                                   self.menu_open));
        if self.menu_t <= 0.004 {
            crate::popup::reset(ctx, IME_MENU_KEY);
            return;
        }

        let ppp = ctx.pixels_per_point().max(0.01);
        let (w, h) = (IME_MENU_W, ime_menu_height(self.layouts.len()));
        let anchor = self.ime_rect;
        let btn_x = bar_rect.0 / ppp + anchor.left();
        let btn_w = anchor.width() / ppp;
        let origin = flyout_origin(btn_x, btn_w, bar_rect.1 / ppp, (w, h), work_area_pt(ppp));
        let gate = crate::popup::frame(ctx, IME_MENU_KEY, true);
        // 下拉要跟手的悬停与按下：帧率由根视口自己续上。
        ctx.request_repaint_after(Duration::from_millis(16));
        let t = self.menu_t;
        let (langid, hkl) = (self.ime, self.ime_hkl);
        let layouts = self.ime_rows();
        // 立即视口的鼠标事件不回流到根视口，命中判定统一用系统指针与按键状态。
        let bar_pt = Rect::from_min_size(pos2(bar_rect.0 / ppp, bar_rect.1 / ppp),
                                         egui::vec2(bar_rect.2 / ppp, bar_rect.3 / ppp));
        let menu_rect = Rect::from_min_size(pos2(origin.0, origin.1), egui::vec2(w, h));
        let cursor = cursor_now().map(|p| pos2(p.x / ppp, p.y / ppp));
        let down = lbutton_now();
        let pressed = down && !self.menu_was_down;
        self.menu_was_down = down;
        let hover_row = cursor.and_then(|p| ime_row_at(p, menu_rect, layouts.len()));
        let mut close = false;
        let mut pick = None;
        if pressed && self.menu_open {
            if let Some(p) = cursor {
                match ime_menu_press(p, menu_rect, bar_pt, layouts.len()) {
                    ImePress::Row(i) => pick = layouts.get(i).map(|l| l.hkl),
                    ImePress::Close => close = true,
                    ImePress::Ignore => {}
                }
            }
        }
        let theme = *theme;
        let builder = egui::ViewportBuilder::default()
            .with_title("ZenFile 输入法")
            .with_decorations(false)
            .with_resizable(false)
            .with_inner_size([w, h])
            .with_min_inner_size([w, h])
            .with_max_inner_size([w, h])
            .with_position([origin.0, origin.1])
            .with_always_on_top()
            .with_taskbar(false)
            .with_visible(gate.visible);
        ctx.show_viewport_immediate(
            egui::ViewportId::from_hash_of(IME_MENU_KEY),
            builder,
            |vctx, class| {
                if class == egui::ViewportClass::Embedded { return; }
                if vctx.input(|i| i.key_pressed(egui::Key::Escape)) { close = true; }
                egui::CentralPanel::default()
                    .frame(egui::Frame::NONE.fill(theme.popup))
                    .show(vctx, |ui| {
                        paint_ime_menu(ui, (w, h), t, (langid, hkl), &layouts, &theme,
                                       hover_row, down);
                    });
            },
        );
        if let Some(h) = pick { self.switch_ime(h); }
        if close { self.close_ime_menu(); }
        crate::shellmode::guard::log(&format!("taskbar: ime menu frame pick={pick:?} close={close}"));
    }

    #[cfg(test)]
    fn with_state(ime: u16, net: Net, vol: u32) -> Self {
        let mut t = Self { ime, net, vol, ..Self::default() };
        t.ime_mode = ime_mode(ime, None);
        t
    }
}

/// 画浮层正文；返回用户拖出 / 点出的新音量。
fn paint_flyout(ui: &egui::Ui, item: Item, size: (f32, f32), net: &Net,
                vol: u32, theme: &crate::theme::Theme, t: f32) -> Option<u32> {
    let (w, h) = size;
    let rect = Rect::from_min_size(pos2(0.0, 0.0), egui::vec2(w, h));
    let p = ui.painter();
    p.rect_filled(rect, CornerRadius::same(8), theme.popup);
    p.rect_stroke(rect, CornerRadius::same(8),
                  Stroke::new(1.0_f32, crate::anim::mix(theme.popup, theme.text, 0.3)),
                  StrokeKind::Inside);
    // 淡入：内容整体上浮几个像素并逐帧变亮，首帧不会整块跳出来。
    let rise = (1.0 - t) * 8.0;
    let a = 0.25 + 0.75 * t;
    let text = crate::anim::dim(theme.text, a);
    let sub = crate::anim::dim(theme.text_sub, a);
    let faint = crate::anim::dim(theme.text_faint, a);
    let p = p.with_clip_rect(rect);
    let title_pos = pos2(12.0, 16.0 + rise);
    let value_pos = pos2(12.0, 36.0 + rise);
    let hint = match item {
        Item::Net => "点击打开网络设置",
        _ => "滚轮调节 · 点击图标静音",
    };
    p.text(pos2(12.0, h - 10.0 + rise), Align2::LEFT_CENTER, hint,
           FontId::proportional(9.5), faint);

    match item {
        Item::Net => {
            p.text(title_pos, Align2::LEFT_CENTER, net.label(), FontId::proportional(11.0), sub);
            p.text(value_pos, Align2::LEFT_CENTER, elide(&net.detail(), 26),
                   FontId::proportional(12.5), text);
        }
        Item::Volume => {
            let head = if vol == 0 { "已静音".to_owned() } else { format!("音量 {vol}%") };
            let head_color = if vol == 0 { BAR_TEXT_FAINT } else { theme.text };
            p.text(title_pos, Align2::LEFT_CENTER, head, FontId::proportional(11.5),
                   crate::anim::dim(head_color, a));
            let track = Rect::from_min_size(pos2(12.0, 40.0 + rise),
                                            egui::vec2((w - 24.0).max(20.0), 6.0));
            let hit = Rect::from_min_max(track.min - egui::vec2(6.0, 9.0),
                                         track.max + egui::vec2(6.0, 9.0));
            let resp = ui.interact(hit, ui.id().with("zf-tray-vol"), egui::Sense::click_and_drag());
            // 填充量本身也走缓动：点一下不会瞬间跳到位。
            let fill = crate::anim::number(ui.ctx(), "zf-tray-vol-fill",
                                           vol as f32 / 100.0, crate::anim::NORMAL);
            let hover = crate::anim::fade(ui.ctx(), "zf-tray-vol-hover",
                                          resp.hovered() || resp.dragged(), crate::anim::HOVER);
            let ratio = fill.clamp(0.0, 1.0);
            p.rect_filled(track, CornerRadius::same(3),
                          crate::anim::mix(theme.popup, theme.text, 0.18));
            p.rect_filled(Rect::from_min_size(track.min,
                                              egui::vec2(track.width() * ratio, track.height())),
                          CornerRadius::same(3),
                          crate::anim::mix(theme.text_faint, theme.text, hover));
            p.circle_filled(pos2((track.left() + track.width() * ratio)
                                 .clamp(track.left(), track.right()), track.center().y),
                            5.0, crate::anim::dim(theme.text, a));
            if resp.dragged() || resp.clicked() {
                if let Some(x) = resp.interact_pointer_pos() { return Some(volume_at(track, x.x)); }
            }
        }
        Item::Ime | Item::Notify | Item::Control | Item::Overflow => {}
    }
    None
}

/// 画语言栏下拉：逐行画出真实布局，当前布局带强调条；命中由根视口决定。
fn paint_ime_menu(ui: &egui::Ui, size: (f32, f32), t: f32, cur: (u16, isize),
                  layouts: &[Layout], theme: &crate::theme::Theme, hover_row: Option<usize>,
                  down: bool) {
    let (w, h) = size;
    let full = Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(w, h));
    let p = ui.painter();
    p.rect_filled(full, CornerRadius::same(8), theme.popup);
    p.rect_stroke(full, CornerRadius::same(8),
                  Stroke::new(1.0_f32, crate::anim::mix(theme.popup, theme.text, 0.3)),
                  StrokeKind::Inside);
    // 展开：内容从下方 5px 浮上来并按 160ms 淡入；收起按 120ms 淡出。
    let p = p.with_clip_rect(full);
    let rise = (1.0 - t) * IME_MENU_RISE;
    let a = t.clamp(0.0, 1.0);
    for (i, l) in layouts.iter().take(IME_MENU_MAX_ROWS).enumerate() {
        let row = Rect::from_min_size(
            pos2(IME_MENU_PAD, IME_MENU_PAD + i as f32 * IME_ROW_H + rise),
            egui::vec2(w - IME_MENU_PAD * 2.0, IME_ROW_H));
        let lit = crate::anim::fade(ui.ctx(), ("zf-ime-row-hover", i), hover_row == Some(i),
                                    crate::anim::HOVER);
        let tint = if down && hover_row == Some(i) { lit.max(1.0) } else { lit };
        let selected = l.hkl == cur.1 || (cur.1 == 0 && l.langid == cur.0);
        if tint > 0.004 {
            p.rect_filled(row, CornerRadius::same(4),
                          crate::anim::mix(theme.popup, theme.control_hover, tint * a));
        }
        if selected {
            p.rect_filled(Rect::from_min_size(pos2(row.left() + 2.0, row.top() + 6.0),
                                              egui::vec2(2.0, row.height() - 12.0)),
                          CornerRadius::same(1), crate::anim::dim(theme.accent, a));
        }
        let text_r = Rect::from_min_max(pos2(row.left() + 10.0, row.top()),
                                        pos2(row.right() - 6.0, row.bottom()));
        let color = if selected { theme.text } else { theme.text_sub };
        super::paint_label(&p, text_r, text_r.left_center(), &l.label(),
                           FontId::proportional(11.0), crate::anim::dim(color, a));
    }
}

fn elide(s: &str, max: usize) -> String {
    if s.chars().count() <= max { return s.to_owned(); }
    let mut out: String = s.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn full(w: f32) -> Rect {
        Rect::from_min_size(pos2(0.0, 0.0), egui::vec2(w, 36.0))
    }

    fn advance_frame(tray: &mut Tray, ctx: &egui::Context, time: f64) {
        let input = egui::RawInput { time: Some(time), ..Default::default() };
        let _ = ctx.run(input, |c| tray.advance(c));
    }

    fn menu_frame(tray: &mut Tray, ctx: &egui::Context, time: f64, blocked: bool) {
        let theme = crate::theme::Theme::dark();
        let input = egui::RawInput { time: Some(time), ..Default::default() };
        let _ = ctx.run(input, |c| {
            tray.ime_menu(c, (0.0, 1000.0, 1920.0, 36.0), &theme, blocked);
        });
    }

    /// 托盘项顺序固定：溢出、通知、控制、网络、音量、语言栏。
    #[test]
    fn tray_keeps_the_system_order() {
        assert_eq!(ORDER.len(), 6);
        assert_eq!(ORDER, [Item::Overflow, Item::Notify, Item::Control,
                           Item::Net, Item::Volume, Item::Ime]);
        assert_eq!(IME_INDEX, ORDER.len() - 1, "语言栏必须最右");
        assert_eq!(ORDER.iter().filter(|i| i.panel().is_some()).count(), 2,
                   "通知与控制必须保留入口");
        assert_eq!(Item::Notify.panel(), Some(PanelKind::Notify));
        assert_eq!(Item::Control.panel(), Some(PanelKind::Control));
        assert_eq!(Item::Volume.panel(), None, "音量走系统音量，不开面板");
        assert_eq!(Item::Overflow.panel(), None);
        assert!(!Item::Overflow.has_flyout());
        assert!(Item::Notify.is_hidden() && Item::Control.is_hidden());
        assert!(!Item::Overflow.is_hidden() && !Item::Net.is_hidden());
        assert!(!Item::Volume.is_hidden() && !Item::Ime.is_hidden());
    }

    /// 时钟永远在最右：收拢态与展开态的托盘都贴时钟左侧。
    #[test]
    fn clock_stays_right_of_the_tray() {
        for progress in [0.0, 1.0] {
            for w in [1920.0, 1280.0, 1024.0, 800.0, 640.0] {
                let f = full(w);
                let clock = clock_rect(f);
                let tray = tray_rect(f, progress);
                assert!((clock.right() - (f.right() - DESKTOP_W)).abs() < 0.01,
                        "w={w} 时钟不靠右");
                assert!((tray.right() - clock.left()).abs() < 0.01, "w={w} 按钮区不贴时钟");
                assert!(f.contains_rect(tray), "w={w} 按钮区被挤出任务栏");
                assert!(clock.width() <= CLOCK_W + 0.01, "w={w} 时钟宽于预留宽度");
                if w >= 1024.0 {
                    assert!(tray.left() > 200.0, "w={w} 按钮区不许压到搜索框");
                }
            }
        }
    }

    /// 每个可见按钮都落在按钮区内，彼此不重叠且宽度按展开进度逐项正确。
    #[test]
    fn buttons_stay_inside_the_bar() {
        for progress in [0.0, 0.5, 1.0] {
            for w in [1920.0, 1280.0, 640.0] {
                let f = full(w);
                let tray = tray_rect(f, progress);
                let scale = slot_scale(f, progress);
                assert!(f.contains_rect(tray), "w={w} 托盘溢出任务栏");
                assert!((tray.width() - tray_width(f, progress)).abs() < 0.01,
                        "w={w} 宽度不按逐项累加");
                let mut prev = tray.left();
                for (i, item) in ORDER.iter().enumerate() {
                    let vis = item.visibility(progress);
                    if vis <= 0.004 { continue; }
                    let r = button_rect(f, tray, progress, i);
                    assert!(tray.contains_rect(r), "w={w} p={progress} 第 {i} 个按钮溢出托盘");
                    assert!(r.left() >= prev - 0.01, "w={w} p={progress} 第 {i} 个按钮重叠");
                    let want = item_w(*item, scale) * vis;
                    assert!((r.width() - (want - 2.0).max(0.0)).abs() < 0.01,
                            "w={w} p={progress} 第 {i} 个按钮宽 {} 应为 {}",
                            r.width(), (want - 2.0).max(0.0));
                    prev = r.right();
                }
                assert!((MIN_SLOT_W / SLOT_W..=1.0).contains(&scale),
                        "w={w} scale={scale}");
            }
        }
    }

    /// 语言栏槽恒在最右、紧贴时钟，两行文字都落在任务栏高度里。
    #[test]
    fn ime_slot_holds_two_lines_inside_the_bar() {
        for progress in [0.0, 0.5, 1.0] {
            for w in [1920.0, 1280.0, 800.0] {
                let f = full(w);
                let clock = clock_rect(f);
                let tray = tray_rect(f, progress);
                let ime = button_rect(f, tray, progress, IME_INDEX);
                assert!((56.0..=64.0).contains(&ime.width()),
                        "w={w} 语言栏槽宽 {}", ime.width());
                assert!((clock.left() - ime.right()).abs() < 1.01, "语言栏必须贴时钟");
                assert!(ime.right() <= clock.left(), "w={w} 语言栏不许压到时钟");
                let [(top, top_px), (bottom, bottom_px)] = ime_slot_lines(ime);
                assert!((12.0..=13.0).contains(&top_px), "「中/英」字号 {top_px}");
                assert!((8.0..=9.0).contains(&bottom_px), "模式名字号 {bottom_px}");
                assert!(top.y - top_px * 0.5 >= f.top(), "w={w} 第一行冲出任务栏上沿");
                assert!(bottom.y + bottom_px * 0.5 <= f.bottom(), "w={w} 第二行冲出任务栏下沿");
                assert!(top.y + top_px * 0.5 <= bottom.y - bottom_px * 0.5, "w={w} 两行重叠");
                assert!(ime.contains(top) && ime.contains(bottom), "w={w} 文字锚点必须落在槽内");
                assert!((top.x - ime.center().x).abs() < 0.01
                        && (bottom.x - ime.center().x).abs() < 0.01, "w={w} 两行都要居中对齐");
            }
        }
    }

    /// 分隔线落在隐藏区与常驻区之间，展开时随隐藏槽右移。
    #[test]
    fn overflow_divider_splits_the_two_groups() {
        let f = full(1280.0);
        let collapsed = tray_rect(f, 0.0);
        let collapsed_x = overflow_divider_x(f, collapsed, 0.0);
        let overflow = button_rect(f, collapsed, 0.0, 0);
        assert!((collapsed_x - overflow.right() - 1.0).abs() < 0.01);

        let expanded = tray_rect(f, 1.0);
        let expanded_x = overflow_divider_x(f, expanded, 1.0);
        let control = button_rect(f, expanded, 1.0, 2);
        let net = button_rect(f, expanded, 1.0, 3);
        assert!((expanded_x - control.right() - 1.0).abs() < 0.01);
        assert!(expanded_x <= net.left() + 0.01);
        assert!(expanded.left() < collapsed.left());
        assert!(expanded_x - expanded.left() > collapsed_x - collapsed.left() + 0.01);
    }

    /// 收拢态窄于展开态，任意进度的可见槽都不越出任务栏与时钟。
    #[test]
    fn overflow_geometry_never_exceeds_the_bar() {
        let f = full(1280.0);
        assert!(tray_width(f, 0.0) < tray_width(f, 1.0));
        for w in [1920.0, 1280.0, 800.0, 640.0] {
            let f = full(w);
            let clock = clock_rect(f);
            let mut prev_left = f.right();
            for step in 0..=8 {
                let progress = step as f32 / 8.0;
                let tray = tray_rect(f, progress);
                assert!(f.contains_rect(tray), "w={w} p={progress} 托盘溢出任务栏");
                assert!((tray.right() - clock.left()).abs() < 0.01, "w={w} 托盘不贴时钟");
                assert!(tray.left() <= prev_left + 0.01, "w={w} p={progress} 左缘反向移动");
                prev_left = tray.left();
                for (i, item) in ORDER.iter().enumerate() {
                    if item.visibility(progress) <= 0.004 { continue; }
                    let r = button_rect(f, tray, progress, i);
                    assert!(tray.contains_rect(r), "w={w} p={progress} 第 {i} 项越界");
                }
                let ime = button_rect(f, tray, progress, IME_INDEX);
                assert!(ime.right() <= clock.left(), "w={w} p={progress} 语言栏压到时钟");
            }
        }
    }

    /// 溢出按钮切换状态；展开 / 收起都走计时动画，不瞬切。
    #[test]
    fn overflow_toggle_and_progress_are_animated() {
        let mut tray = Tray::default();
        let mut panel = PanelState::default();
        let ctx = egui::Context::default();
        advance_frame(&mut tray, &ctx, 0.0);
        assert!(tray.expanded_t() < 0.01, "初始必须收拢");

        tray.click(Item::Overflow, &mut panel, false);
        assert!(tray.expanded);
        assert!(panel.open.is_none(), "溢出按钮不开面板");
        advance_frame(&mut tray, &ctx, 0.0);
        assert!(tray.expanded_t() < 0.01, "首帧不能瞬切");
        advance_frame(&mut tray, &ctx, TRAY_EXPAND_IN as f64 * 0.5);
        let mid = tray.expanded_t();
        assert!(mid > 0.1 && mid < 0.99, "展开要有中间帧：{mid}");
        advance_frame(&mut tray, &ctx, TRAY_EXPAND_IN as f64 + 0.02);
        assert!(tray.expanded_t() > 0.99, "展开要收敛到满值");

        tray.click(Item::Overflow, &mut panel, false);
        assert!(!tray.expanded);
        let flip = TRAY_EXPAND_IN as f64 + 0.04;
        advance_frame(&mut tray, &ctx, flip);
        assert!(tray.expanded_t() > 0.99, "翻转帧仍在原位");
        advance_frame(&mut tray, &ctx, flip + TRAY_EXPAND_OUT as f64 * 0.5);
        let out = tray.expanded_t();
        assert!(out > 0.01 && out < 0.99, "收起要有中间帧：{out}");
    }

    /// 溢出动画时长必须看得见：展开 160ms、收起 120ms。
    #[test]
    fn overflow_animations_are_visible() {
        assert!(TRAY_EXPAND_IN >= 0.16, "展开只有 {TRAY_EXPAND_IN}s");
        assert!(TRAY_EXPAND_OUT >= 0.12, "收起只有 {TRAY_EXPAND_OUT}s");
        assert!(TRAY_EXPAND_IN > TRAY_EXPAND_OUT);
    }

    /// 语言栏第二行必须是真实名字；名字读不到时落到语言 ID，绝不留空。
    #[test]
    fn ime_mode_never_renders_an_empty_line() {
        let pinyin = Layout { hkl: 0x0804_0804, langid: 0x0804, locale: "中文(简体)".into(),
                              ime: "微软拼音".into() };
        assert_eq!(ime_mode(0x0804, Some(&pinyin)), "微软拼音");
        let us = Layout { hkl: 0x0409_0409, langid: 0x0409, locale: "英语(美国)".into(),
                          ime: "US".into() };
        assert_eq!(ime_mode(0x0409, Some(&us)), "US", "英文布局显示输入法短名");
        let locale_only = Layout { hkl: 0x0804_0409, langid: 0x0804,
                                   locale: "中文(简体, 中国)".into(), ime: String::new() };
        assert_eq!(ime_mode(0x0804, Some(&locale_only)), "中文", "长语言名去掉括号补充");
        let bare = Layout { hkl: 0x0409_0409, langid: 0x0409, locale: String::new(),
                            ime: String::new() };
        assert_eq!(ime_mode(0x0409, Some(&bare)), "英语", "读不到名字落到语言名");
        for langid in [0x0804u16, 0x0409, 0x0411, 0x0000, 0x7fff] {
            assert!(!ime_mode(langid, None).trim().is_empty(), "langid={langid:04X}");
        }
    }

    /// 第二行按槽宽截断：截断后必须留省略号，且估算宽度不超可用宽度。
    #[test]
    fn fitted_label_never_overflows_the_slot() {
        let px = 8.5;
        let max = IME_SLOT_W - 6.0;
        let width = |s: &str| s.chars().map(|c| if c.is_ascii() { px * 0.55 } else { px }).sum::<f32>();
        assert_eq!(fit_label("拼音", max, px), "拼音", "短名字不截断");
        let long = fit_label("中文(简体, 中国)", max, px);
        assert!(long.ends_with('…'), "超宽必须带省略号：{long}");
        assert!(width(&long) <= max, "{long} 仍有 {} px", width(&long));
        assert!(width(&fit_label("微软拼音输入法 5.0", max, px)) <= max);
        assert_eq!(fit_label("", max, px), "");
    }

    /// 下拉的每一项都来自 `GetKeyboardLayoutList` 的真实表项，名字不为空。
    #[cfg(windows)]
    #[test]
    fn menu_rows_come_from_the_real_layout_list() {
        let list = super::super::imebar::read_layouts();
        assert!(!list.is_empty(), "系统至少要有一个键盘布局");
        let mut seen = std::collections::HashSet::new();
        for l in &list {
            assert!(l.hkl != 0, "布局句柄不能为空");
            assert!(seen.insert(l.hkl), "HKL {:?} 重复", l.hkl);
            assert!(!l.label().trim().is_empty(), "langid={:04X} 标签为空", l.langid);
        }
        // 菜单高度随真实行数增长，且封顶不越屏。
        assert!(ime_menu_height(list.len()) >= ime_menu_height(1));
        assert_eq!(ime_menu_height(99), ime_menu_height(IME_MENU_MAX_ROWS));
    }

    /// 音量百分比无论来自滑条还是滚轮都夹在 0..=100。
    #[test]
    fn volume_percent_is_clamped() {
        let track = Rect::from_min_size(pos2(10.0, 40.0), egui::vec2(180.0, 6.0));
        assert_eq!(volume_at(track, 10.0), 0);
        assert_eq!(volume_at(track, 100.0), 50);
        assert_eq!(volume_at(track, 190.0), 100);
        assert_eq!(volume_at(track, -80.0), 0, "轨道左侧不能出现负值");
        assert_eq!(volume_at(track, 9_999.0), 100);
        assert_eq!(volume_at(Rect::NOTHING, 50.0), 0, "零宽轨道不能除零");
        assert_eq!(clamp_percent(-5), 0);
        assert_eq!(clamp_percent(140), 100);
        assert_eq!(clamp_percent(37), 37);
        // 滚轮同样走 clamp：静音时往上滚一格必须落在合法区间。
        assert_eq!(clamp_percent(0 + 2), 2);
        assert_eq!(clamp_percent(100 - 4), 96);
    }

    /// 输入法状态文字按语言 ID 的主语言判定。
    #[test]
    fn ime_label_reads_the_layout_language() {
        for zh in [0x0804u16, 0x0404, 0x0c04, 0x1004] {
            assert_eq!(ime_label(zh), "中", "langid={zh:#06x}");
            assert!(ime_is_chinese(zh));
        }
        for en in [0x0409u16, 0x0809, 0x0411] {
            assert_eq!(ime_label(en), "英", "langid={en:#06x}");
            assert!(!ime_is_chinese(en));
        }
    }

    /// 网络状态枚举：只认 Wi-Fi / 以太网，其余介质与虚拟网卡一律不算已连接。
    #[test]
    fn net_kind_covers_wifi_ethernet_and_down() {
        assert_eq!(kind_from_iftype(71), Some(NetKind::Wifi));
        assert_eq!(kind_from_iftype(6), Some(NetKind::Ethernet));
        assert_eq!(kind_from_iftype(24), None, "回环不算连接");
        assert_eq!(kind_from_iftype(131), None, "隧道不算连接");

        let down = Net::default();
        assert_eq!(down.kind(), NetKind::Disconnected);
        assert_eq!(down.label(), "断开");
        assert_eq!(down.detail(), "未连接");

        let wifi = Net::new(Some(NetKind::Wifi), "WLAN".into(), "192.168.1.20".into());
        assert_eq!(wifi.label(), "Wi-Fi");
        assert_eq!(wifi.detail(), "WLAN · 192.168.1.20");
        let eth = Net::new(Some(NetKind::Ethernet), "以太网".into(), String::new());
        assert_eq!(eth.label(), "以太网");
        assert_eq!(eth.detail(), "以太网", "没有 IP 时只显示连接名");
        assert!(looks_virtual("vEthernet (Default Switch)"));
        assert!(!looks_virtual("WLAN"));
    }

    /// 浮层落在按钮正上方，且被工作区夹住，窄屏也不越界。
    #[test]
    fn flyout_origin_stays_on_screen() {
        let work = Some((0.0, 0.0, 1024.0, 768.0));
        for (bx, bw) in [(1000.0f32, 24.0f32), (4.0, 24.0), (512.0, 24.0)] {
            let (x, y) = flyout_origin(bx, bw, 732.0, (208.0, 76.0), work);
            assert!(x >= 0.0 && x + 208.0 <= 1024.0, "bx={bx} x={x}");
            assert!(y >= 0.0 && y + 76.0 <= 768.0, "bx={bx} y={y}");
            assert!(y + 76.0 <= 732.0, "浮层必须在任务栏上沿之上：y={y}");
        }
        for item in [Item::Net, Item::Volume] {
            let (w, h) = flyout_size(item);
            assert!(w > 0.0 && h > 0.0, "{item:?} 必须有浮层尺寸");
        }
        assert_eq!(flyout_size(Item::Ime), (0.0, 0.0), "输入法改走点击下拉，不再有悬停浮层");
        assert_eq!(flyout_size(Item::Notify), (0.0, 0.0), "通知入口走面板，不给浮层");
    }

    /// 采到的真实状态要能落进浮层文字，不留空字符串。
    #[test]
    fn state_feeds_the_flyout_text() {
        let t = Tray::with_state(0x0804, Net::default(), 0);
        assert_eq!(ime_label(t.ime), "中");
        assert_eq!(t.net.detail(), "未连接");
        assert_eq!(t.vol, 0);
    }

    /// 停够 DWELL_MS 再推进一帧，让浮层真的打开。
    fn dwell(t: &mut Tray) -> Option<Item> {
        t.hot = Some(Item::Volume);
        t.hot_at = Instant::now() - Duration::from_millis(DWELL_MS as u64 + 1);
        t.step(Instant::now(), false)
    }

    /// 面板打开（含淡出）时浮层不许出现，已在屏上的同帧清掉。
    #[test]
    fn panel_open_suppresses_the_flyout() {
        let mut t = Tray::default();
        assert_eq!(dwell(&mut t), Some(Item::Volume), "面板关着必须照常弹");
        assert_eq!(t.step(Instant::now(), true), None, "面板在屏，浮层必须让位");
        assert!(!t.open(), "浮层状态同帧清掉，不等 GRACE_MS");
        assert_eq!(t.step(Instant::now(), false), Some(Item::Volume), "面板收起后可再弹");
    }

    /// 浮层与预览互斥：任一方在屏，另一方都不显示。
    #[test]
    fn flyout_and_preview_never_share_the_screen() {
        let mut t = Tray::default();
        assert_eq!(dwell(&mut t), Some(Item::Volume));
        assert!(t.open(), "浮层在屏时任务栏据此停掉预览");
        assert_eq!(t.step(Instant::now(), true), None, "预览在屏时浮层不弹");
        assert!(!t.open());
    }

    /// 点带面板的托盘按钮：同帧清浮层，并留下标记让根视口清预览。
    #[test]
    fn panel_click_clears_the_flyout() {
        let mut t = Tray::default();
        assert!(dwell(&mut t).is_some());
        let mut panel = PanelState::default();
        t.click(Item::Notify, &mut panel, false);
        assert_eq!(panel.open, Some(PanelKind::Notify), "面板照常打开");
        assert!(!t.open(), "点击同帧清掉浮层");
        assert!(t.take_panel_click(), "根视口要拿到标记去清预览");
        assert!(!t.take_panel_click(), "标记只生效一次");
    }

    /// 指针停在同一个按钮上不重置停留计时，浮层才会真的弹出来。
    #[test]
    fn staying_on_the_same_button_keeps_the_dwell_timer() {
        let mut t = Tray::default();
        t.hot = Some(Item::Volume);
        assert!(!t.hover_changed(Item::Volume), "同一按钮不解扣计时");
        assert!(t.hover_changed(Item::Notify), "换按钮才重新计时");
        let fresh = Tray::default();
        assert!(fresh.hover_changed(Item::Volume), "从无到有也算换");
    }

    /// 网络状态走后台快照：UI 线程读它必须立刻返回，不能同步枚举网卡。
    #[test]
    fn net_state_never_blocks_the_caller() {
        start_net_worker();
        let t0 = Instant::now();
        let _ = net_online();
        let dt = t0.elapsed();
        assert!(dt < Duration::from_millis(500), "net_online 阻塞了 {dt:?}");
    }

    /// 本进程的窗口（任务栏 / 面板 / 预览 / 浮层）永远收不到输入语言请求：
    /// 消息回流到任务栏线程会自锁，任务栏永久卡死。
    #[test]
    fn ime_plan_never_posts_to_own_process() {
        let me = std::process::id();
        assert_eq!(ime_plan(Some((0x1234, me)), me), ImePlan::Local);
        assert_eq!(ime_plan(Some((0x1234, me)), me + 1), ImePlan::Post(0x1234));
        assert_eq!(ime_plan(None, me), ImePlan::None);
        // 只有其它进程的窗口才有投递目标。
        for pid in [0u32, 4, me.wrapping_add(7)] {
            if pid == me { continue; }
            assert!(matches!(ime_plan(Some((0x55, pid)), me), ImePlan::Post(0x55)));
        }
    }

    /// 切换在后台线程跑：调用方立刻返回，不等系统把布局切完。
    #[test]
    fn ime_switch_never_blocks_the_caller() {
        let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = done.clone();
        let t0 = Instant::now();
        ime_spawn(move || {
            std::thread::sleep(Duration::from_millis(150));
            flag.store(true, Ordering::SeqCst);
        });
        let dt = t0.elapsed();
        assert!(dt < Duration::from_millis(100), "ime_spawn 阻塞了调用线程 {dt:?}");
        assert!(!done.load(Ordering::SeqCst), "切换不能在调用线程上做完");
        for _ in 0..200 {
            if done.load(Ordering::SeqCst) { break; }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(done.load(Ordering::SeqCst), "后台线程没有跑完");
    }

    /// 菜单里选中哪一项就切到哪一项：显示立刻跟上，脉冲走起，菜单收起。
    #[test]
    fn picking_a_menu_row_updates_the_slot_and_pulses() {
        let mut t = Tray::with_state(0x0804, Net::default(), 40);
        t.layouts = vec![
            Layout { hkl: 0x0409_0409, langid: 0x0409, locale: "英语(美国)".into(),
                     ime: "US".into() },
            Layout { hkl: 0x0804_0804, langid: 0x0804, locale: "中文(简体)".into(),
                     ime: "微软拼音".into() },
        ];
        t.menu_open = true;
        t.apply_ime(0x0409_0409);
        assert_eq!(t.ime, 0x0409);
        assert_eq!(ime_label(t.ime), "英", "切到英文布局");
        assert_eq!(t.ime_mode, "US", "第二行必须跟着布局走");
        assert_eq!(t.flashes, 1, "120ms 高亮要跟着走");
        assert_eq!(t.ime_hold, 2, "重采样要跳过两轮，标签不能闪回");
        assert!(!t.ime_menu_open(), "选中后菜单收起");
        assert_eq!(t.vol, 40, "音量等其它状态不受影响");
    }

    /// 面板 / 托盘浮层 / 预览在屏时下拉不弹，已在屏的立即收起。
    #[test]
    fn blocked_menu_never_opens_and_hides_at_once() {
        let mut t = Tray::default();
        let mut panel = PanelState::default();
        t.click(Item::Ime, &mut panel, true);
        assert!(!t.ime_menu_open(), "面板在屏时点击不弹下拉");
        t.click(Item::Ime, &mut panel, false);
        assert!(t.ime_menu_open(), "没有面板时点击照常弹");
        assert!(t.ime_menu_blocking(), "打开状态就算占屏");
        t.menu_open = false;
        t.menu_t = 1.0;
        assert!(t.ime_menu_blocking(), "淡出动画没走完也算占屏");
        t.menu_t = 0.0;
        t.close_ime_menu();
        assert!(!t.ime_menu_open() && !t.ime_menu_blocking(), "收起后不许再挡住浮层与预览");
    }

    /// 遮挡收场同步清零动画 store，解除遮挡后不留幽灵视口。
    #[test]
    fn blocked_menu_resets_anim_store_without_ghosting() {
        let mut tray = Tray::default();
        let ctx = egui::Context::default();
        let open_at = IME_MENU_IN as f64 * 0.5;
        tray.menu_open = true;
        menu_frame(&mut tray, &ctx, 0.0, false);
        menu_frame(&mut tray, &ctx, open_at, false);
        assert!(tray.menu_t > 0.4, "展开必须先有进度：{}", tray.menu_t);

        menu_frame(&mut tray, &ctx, open_at + 0.01, true);
        assert!(tray.menu_t <= 0.004, "遮挡帧字段必须归零");
        assert!(!tray.ime_menu_open());
        menu_frame(&mut tray, &ctx, open_at + 0.02, false);
        assert!(tray.menu_t <= 0.004, "遮挡解除后不许从旧进度淡出：{}", tray.menu_t);
        assert!(!tray.ime_menu_blocking(), "幽灵下拉不许再挡住浮层与预览");
        let gate1 = crate::popup::frame(&ctx, IME_MENU_KEY, true);
        let gate2 = crate::popup::frame(&ctx, IME_MENU_KEY, true);
        assert!(!gate1.visible && !gate2.visible, "解除遮挡后不许再创建视口");
    }

    /// 下拉动画必须看得见：展开 160ms、收起 120ms、上浮 5px。
    #[test]
    fn menu_animations_are_visible() {
        assert!(IME_MENU_IN >= 0.16, "展开只有 {IME_MENU_IN}s");
        assert!(IME_MENU_OUT >= 0.12, "收起只有 {IME_MENU_OUT}s");
        assert!(IME_MENU_RISE >= 5.0, "上浮只有 {IME_MENU_RISE}px");
        assert!(IME_PULSE_SECS >= 0.12, "切换高亮只有 {IME_PULSE_SECS}s");
    }

    /// 下拉的命中判定：行区间来自菜单几何，留白与菜单外都不选中。
    #[test]
    fn row_hit_test_matches_the_painted_rows() {
        let menu = Rect::from_min_size(pos2(100.0, 900.0), egui::vec2(IME_MENU_W, ime_menu_height(3)));
        assert_eq!(ime_row_at(pos2(120.0, 906.0), menu, 3), Some(0), "第一行");
        assert_eq!(ime_row_at(pos2(120.0, 931.0), menu, 3), Some(1), "第二行");
        assert_eq!(ime_row_at(pos2(120.0, 957.0), menu, 3), Some(2), "第三行");
        assert_eq!(ime_row_at(pos2(120.0, 901.0), menu, 3), None, "上留白不算行");
        assert_eq!(ime_row_at(pos2(120.0, 990.0), menu, 3), None, "行数之外不选中");
        assert_eq!(ime_row_at(pos2(50.0, 906.0), menu, 3), None, "菜单外不选中");
        assert_eq!(ime_row_at(pos2(120.0, 906.0), menu, 0), None, "空菜单没有行");
    }

    /// 按下位置：命中行就选中，落在菜单/任务栏留白里不动，点别处收起。
    #[test]
    fn press_outside_the_menu_closes_it() {
        let menu = Rect::from_min_size(pos2(100.0, 900.0), egui::vec2(IME_MENU_W, ime_menu_height(2)));
        let bar = Rect::from_min_size(pos2(0.0, 1044.0), egui::vec2(1920.0, 36.0));
        assert_eq!(ime_menu_press(pos2(120.0, 906.0), menu, bar, 2), ImePress::Row(0));
        assert_eq!(ime_menu_press(pos2(120.0, 932.0), menu, bar, 2), ImePress::Row(1));
        assert_eq!(ime_menu_press(pos2(120.0, 902.0), menu, bar, 2), ImePress::Ignore,
                   "菜单上留白不选中也不收起");
        assert_eq!(ime_menu_press(pos2(700.0, 1060.0), menu, bar, 2), ImePress::Ignore,
                   "任务栏内的按下交给托盘自己处理");
        assert_eq!(ime_menu_press(pos2(700.0, 400.0), menu, bar, 2), ImePress::Close,
                   "点桌面或别的应用要收起");
    }
}
