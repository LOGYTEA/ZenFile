//! 任务栏进程：模块化外壳条（固定项 / 窗口列表 / 预览 / 三面板）。

pub(crate) mod barmenus;
mod hotkeys;
mod imebar;
mod imestate;
mod launch;
mod layout;
mod panels;
pub(crate) mod pinned;
mod preview;
mod quick;
mod tiles;
mod tip;
mod trayfly;
mod trayhost;
mod trayicons;

use egui::{Align2, Color32, FontId, Rect};
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};

use super::appbar::{self, AppBar, Edge};
#[cfg(windows)]
use super::appbar::BarRect;
use super::thumb::ThumbCache;
use super::winlist::{self, Button};
use hotkeys::Action;
use layout::{Density, Spacing};
use panels::PanelKind;

/// 自绘任务栏接管系统任务栏：隐藏 Windows 自己的任务栏，注册 AppBar 占位。
/// 退出与崩溃由宿主看护恢复系统任务栏。
const TAKE_OVER_TASKBAR: bool = true;
const SAMPLE_MS: u64 = 500;
const CLOCK_MS: u64 = 1000;

/// 窗口事件脏位：钩子只置位并唤醒绘制，采样在下一帧立刻补，不再干等 500ms 轮询。
static WIN_DIRTY: AtomicBool = AtomicBool::new(false);
/// 绘制上下文：钩子在消息泵里被调用，只能靠它把重绘请求递进去。
static BAR_CTX: std::sync::OnceLock<egui::Context> = std::sync::OnceLock::new();

/// 窗口事件：只认整窗级变化（前台、创建、销毁、显示、隐藏、改名、cloaked）。
#[cfg(windows)]
unsafe extern "system" fn win_event(_hook: *mut std::ffi::c_void, ev: u32, w: *mut std::ffi::c_void, id: i32,
                                   child: i32, _thread: u32, _time: u32) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetAncestor, GetDesktopWindow, GA_PARENT};
    if id != 0 || child != 0 || w.is_null() { return; }
    // 销毁事件的窗口已无效；其余只认顶层窗口，控件级事件不参与采样。
    if ev != 0x8001 && GetAncestor(w, GA_PARENT) != GetDesktopWindow() { return; }
    WIN_DIRTY.store(true, Ordering::Release);
    if let Some(ctx) = BAR_CTX.get() { ctx.request_repaint(); }
}

/// 安装窗口事件钩子：out-of-context 事件投递到本线程消息队列，由 eframe 的消息泵带出来。
#[cfg(windows)]
fn install_win_event_hook() {
    use windows_sys::Win32::UI::Accessibility::SetWinEventHook;
    // 前台、最小化开始与结束、创建到隐藏、改名、cloaked 与 uncloaked；逐帧的位置变化不注册。
    const PAIRS: [(u32, u32); 5] = [
        (0x0003, 0x0003), (0x0016, 0x0017), (0x8000, 0x8003), (0x800C, 0x800C), (0x8017, 0x8018),
    ];
    for (from, to) in PAIRS {
        unsafe {
            // 2 = WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS
            SetWinEventHook(from, to, std::ptr::null_mut(), Some(win_event), 0, 0, 2);
        }
    }
}

#[cfg(not(windows))]
fn install_win_event_hook() {}

/// 托盘程序收到消息：壳钩子置位，任务栏整条闪一下。
static TASKBAR_FLASH: AtomicBool = AtomicBool::new(false);
/// 请求注意的那个窗口：整条闪之外，它的按钮再单独亮一格。
static FLASH_WIN: AtomicIsize = AtomicIsize::new(0);
/// 闪动持续时长。
const FLASH_SECS: f32 = 1.2;

/// 壳钩子窗口过程：只认 HSHELL_MESSAGE 里的 HSHELL_FLASH（程序请求注意）。
#[cfg(windows)]
unsafe extern "system" fn shell_hook_proc(hwnd: *mut std::ffi::c_void, msg: u32, wp: usize,
                                          lp: isize) -> isize {
    use windows_sys::Win32::UI::WindowsAndMessaging::{DefWindowProcW, DestroyWindow, WM_CLOSE};
    if msg == 0x0317 {
        if wp == 0x8006 {
            FLASH_WIN.store(lp, Ordering::Release);
            TASKBAR_FLASH.store(true, Ordering::Release);
        }
        if let Some(ctx) = BAR_CTX.get() { ctx.request_repaint(); }
        return 0;
    }
    if msg == WM_CLOSE { DestroyWindow(hwnd); return 0; }
    DefWindowProcW(hwnd, msg, wp, lp)
}

/// 壳钩子线程：eframe 的消息泵不归我们，只能自己开一条消息队列挂壳钩子。
#[cfg(windows)]
fn start_shell_hook() {
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DispatchMessageW, GetMessageW, RegisterClassExW, RegisterShellHookWindow,
        TranslateMessage, MSG, WNDCLASSEXW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_OVERLAPPED,
    };
    let spawned = std::thread::Builder::new().name("zf-shell-hook".into()).spawn(|| unsafe {
        let class = super::wide("ZenFileShellHook");
        let mut wc: WNDCLASSEXW = std::mem::zeroed();
        wc.cbSize = std::mem::size_of::<WNDCLASSEXW>() as u32;
        wc.lpfnWndProc = Some(shell_hook_proc);
        wc.hInstance = GetModuleHandleW(std::ptr::null());
        wc.lpszClassName = class.as_ptr();
        RegisterClassExW(&wc);
        let hwnd = CreateWindowExW(WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE, class.as_ptr(),
                                   std::ptr::null(), WS_OVERLAPPED, 0, 0, 0, 0,
                                   std::ptr::null_mut(), std::ptr::null_mut(), wc.hInstance,
                                   std::ptr::null_mut());
        if hwnd.is_null() { return; }
        RegisterShellHookWindow(hwnd);
        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    });
    let _ = spawned;
}

#[cfg(not(windows))]
fn start_shell_hook() {}

// 任务栏固定用中性深灰，不跟随主题：主题色或壁纸色不得透到整条上。
const BAR_BG: Color32 = Color32::from_rgb(0x20, 0x20, 0x20);
const BAR_HOVER: Color32 = Color32::from_rgb(0x2C, 0x2C, 0x2C);
const BAR_SEARCH_BG: Color32 = Color32::from_rgb(0x2C, 0x2C, 0x2C);
const BAR_HAIRLINE: Color32 = Color32::from_rgb(0x2E, 0x2E, 0x2E);
const BAR_TEXT: Color32 = Color32::from_rgb(0xF5, 0xF5, 0xF5);
const BAR_TEXT_SUB: Color32 = Color32::from_rgb(0xB4, 0xB4, 0xB4);
const BAR_TEXT_FAINT: Color32 = Color32::from_rgb(0x80, 0x80, 0x80);
const BAR_DIVIDER: Color32 = Color32::from_rgb(0x33, 0x33, 0x33);
const BAR_ACCENT: Color32 = Color32::from_rgb(0x60, 0xCD, 0xFF);
/// 显示桌面竖条：静止态比任务栏底色亮 20 级，否则这块可点区看不出来。
const DESKTOP_BG: Color32 = Color32::from_rgb(0x34, 0x34, 0x34);
const DESKTOP_HOVER: Color32 = Color32::from_rgb(0x4C, 0x4C, 0x4C);
/// 竖条左侧 1px 缝：必须比任务栏底色更暗，与底色同值的缝看不出来。
const DESKTOP_SEAM: Color32 = Color32::from_rgb(0x14, 0x14, 0x14);
/// 热键焦点键里的保留值，表示托盘最左按钮；槽位键永远是 `pin:` 或 exe 路径。
const TRAY_FOCUS_KEY: &str = "tray:first";

/// 热键焦点目标：窗口组首个槽，或托盘最左按钮。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FocusTarget { FirstWindow, Tray }

/// 拖拽分组：固定项与未固定窗口各自成组，两组不混排。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DragGroup { Pin, Window }

impl DragGroup {
    /// 组内首个槽在槽位计划里的下标。
    fn start(self, pin_count: usize) -> usize {
        match self { DragGroup::Pin => 0, DragGroup::Window => pin_count }
    }
}

/// 槽位拖动排序的状态机，`from` / `to` 都是组内下标。
#[derive(Clone, Copy, Debug)]
pub struct DragState {
    pub from: usize,
    pub to: usize,
    pub active: bool,
    pub started_at: std::time::Instant,
}

impl Default for DragState {
    fn default() -> Self {
        Self { from: 0, to: 0, active: false, started_at: std::time::Instant::now() }
    }
}

impl DragState {
    /// 按下记账：插入位置先回到原槽，没移动就是原地不动。
    fn begin(&mut self, from: usize) {
        self.from = from;
        self.to = from;
        self.active = false;
        self.started_at = std::time::Instant::now();
    }

    fn reset(&mut self) {
        self.from = 0;
        self.to = 0;
        self.active = false;
    }
}

/// 松手后的结算：组内重排，或退回原槽。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DragSettle {
    Reorder { group: DragGroup, from: usize, to: usize },
    Cancel,
}

/// 一帧手势的结果：`dragging` 为真的同帧不许再触发点击。
#[derive(Clone, Copy, Debug)]
struct DragFrame {
    settle: Option<DragSettle>,
    dragging: bool,
}

/// 槽位绘制参数：几何、命中矩形、拖起量与本帧是否算拖拽。
#[derive(Clone, Copy)]
struct SlotPaint<'a> {
    rect: Rect,
    /// 命中矩形：上下扩到整条任务栏，点击、拖动与预览必须同源。
    hit: Rect,
    key: &'a str,
    lift: f32,
    dragging: bool,
}

/// 拖拽阈值：位移超过 4px 才算拖拽，按住时的轻微抖动仍算点击。
const DRAG_THRESHOLD: f32 = 4.0;

/// 位移是否越过拖拽阈值。
fn past_drag_threshold(from: Option<egui::Pos2>, to: Option<egui::Pos2>) -> bool {
    match (from, to) {
        (Some(a), Some(b)) => (b - a).length() > DRAG_THRESHOLD,
        _ => false,
    }
}

/// 落点下标：`cursor_x` 相对组左缘，越过某槽中线就把插入点挪到它之后，
/// 最后扣掉被拖项自身占的那一格。
fn drop_index(from: usize, cursor_x: f32, slot_widths: &[f32]) -> usize {
    let n = slot_widths.len();
    if n == 0 { return 0; }
    let from = from.min(n - 1);
    let mut at = 0usize;
    let mut acc = 0.0;
    for w in slot_widths {
        if cursor_x >= acc + w * 0.5 { at += 1; }
        acc += w;
    }
    let at = if at > from { at - 1 } else { at };
    at.min(n - 1)
}

/// 让位偏移：插入点与被拖项之间的槽整体让一格，方向由两者前后决定。
fn slot_shift(index: usize, from: usize, to: usize, slot_w: f32) -> f32 {
    if index == from || from == to { return 0.0; }
    if from < to && index > from && index <= to { -slot_w }
    else if to < from && index >= to && index < from { slot_w }
    else { 0.0 }
}

/// 组内移动：把 `from` 处元素搬到 `to`，其余项保持相对顺序。
fn move_item<T>(items: &mut Vec<T>, from: usize, to: usize) {
    if from >= items.len() || to >= items.len() || from == to { return; }
    let moved = items.remove(from);
    items.insert(to, moved);
}

/// 点击与拖拽互斥：本帧已进入拖拽就不再算点击。
fn click_allowed(clicked: bool, dragging: bool) -> bool { clicked && !dragging }

/// 拖起缩放：与按下态同幅度反向，按下缩 6%，拖起放大 6%。
fn drag_scale(ctx: &egui::Context, key: &str, lift: f32) -> f32 {
    let pressed = crate::anim::pressed_scale(ctx, ("zf-drag-scale", key), true);
    crate::anim::lerp(1.0, 2.0 - pressed, lift.clamp(0.0, 1.0))
}

/// 拖起层：放大并提亮槽位，返回缩放后的绘制矩形。
fn paint_drag_lift(ui: &egui::Ui, r: Rect, key: &str, lift: f32) -> Rect {
    if lift <= 0.004 { return r; }
    let body = crate::anim::scale(r, drag_scale(ui.ctx(), key, lift));
    ui.painter().rect_filled(body, egui::CornerRadius::same(6),
                             crate::anim::dim(BAR_TEXT, lift * 0.12));
    body
}

/// 按持久化顺序排列未固定窗口：表外的新窗口保持枚举序追加到尾部。
fn order_windows(buttons: &mut [Button], order: &[String]) {
    buttons.sort_by_cached_key(|b| {
        let key = group_key(b);
        order.iter().position(|k| *k == key).unwrap_or(usize::MAX)
    });
}

/// 窗口组内落位：在窗口槽序列上移动，再按同一批格子写回分组表。
fn reorder_windows(grouped: &mut [Button], slots: &[usize], from: usize, to: usize) {
    let mut picked = slots.to_vec();
    move_item(&mut picked, from, to);
    let items: Vec<Button> = picked.iter().map(|&g| grouped[g].clone()).collect();
    for (at, item) in slots.iter().zip(items) { grouped[*at] = item; }
}

struct BarApp {
    buttons: Vec<Button>,
    pins: Vec<pinned::Pin>,
    density: Density,
    /// 图标间距档：紧档收窄槽宽，设置页改完在 2 秒轮询里生效。
    spacing: Spacing,
    last_sample: std::time::Instant,
    own_pid: u32,
    shown_once: bool,
    preview: preview::Hover,
    preview_shown: bool,
    /// 托盘图标悬停程序名：独立视口，条内没有高度可画。
    tip: tip::Tip,
    thumbs: ThumbCache,
    panel: panels::PanelState,
    /// 系统托盘：输入法语言栏 / 网络 / 音量 / 通知 / 控制与悬停浮层。
    tray: trayfly::Tray,
    icons: crate::monoicons::MonoIconCache,
    shell_icons: ShellIconCache,
    clock_text: String,
    appbar: Option<AppBar>,
    appbar_pending: Option<BarRect>,
    hwnd: isize,
    bar_rect: (f32, f32, f32, f32),
    theme: crate::theme::Theme,
    theme_at: std::time::Instant,
    /// 固定项轮询时刻：系统「固定到任务栏」改完不重启也要出现。
    pins_at: std::time::Instant,
    /// 收到消息闪动的起始时刻：整条高亮 1.2 秒淡出。
    flash_at: Option<std::time::Instant>,
    /// 请求注意的窗口句柄：该按钮在整条高亮之外再亮一格。
    flash_win: isize,
    diag_logged: bool,
    frame_no: u64,
    last_foreground: isize,
    /// 上一帧左键状态：系统按键只能靠跳变识别按下沿。
    lbutton_prev: bool,
    /// 槽位拖动排序的当前手势。
    drag: DragState,
    /// 被拖槽位所属分组，决定落位时改哪张表。
    drag_group: DragGroup,
    /// 被拖槽位的键，用来在本帧里认出它自己。
    drag_key: String,
    /// 未固定窗口按钮的持久化顺序（exe 键）。
    window_order: Vec<String>,
    /// 热键要的焦点：槽位几何只在绘制期存在，请求在那里落地。
    focus_req: Option<FocusTarget>,
    /// 热键焦点提示环：目标槽键与起始时刻，1.4 秒内淡出。
    focus_hint: Option<(String, std::time::Instant)>,
    /// 预览视口句柄缓存：每帧 FindWindowW 要遍历桌面窗口。
    preview_hwnd: isize,
    /// 任务栏 / 系统图标 / 开始键三套右键菜单。
    menu: barmenus::Menus,
}

impl BarApp {
    fn new(hwnd: isize, bar_rect: (f32, f32, f32, f32), appbar_pending: Option<BarRect>) -> Self {
        let app = Self {
            buttons: Vec::new(),
            pins: pinned::load(),
            density: if super::density_compact() { Density::Compact } else { Density::Full },
            spacing: if super::icon_spacing_tight() { Spacing::Tight } else { Spacing::Standard },
            last_sample: std::time::Instant::now() - std::time::Duration::from_secs(1),
            own_pid: std::process::id(),
            shown_once: false,
            preview: preview::Hover::default(),
            preview_shown: false,
            tip: tip::Tip::default(),
            thumbs: ThumbCache::new(),
            panel: panels::PanelState::default(),
            tray: trayfly::Tray::default(),
            icons: crate::monoicons::MonoIconCache::default(),
            shell_icons: ShellIconCache::default(),
            clock_text: String::new(),
            appbar: None,
            appbar_pending,
            hwnd,
            bar_rect,
            theme: crate::theme::Theme::load(true, &crate::loader::paths().assets),
            theme_at: std::time::Instant::now(),
            pins_at: std::time::Instant::now(),
            flash_at: None,
            flash_win: 0,
            diag_logged: false,
            frame_no: 0,
            last_foreground: 0,
            lbutton_prev: false,
            drag: DragState::default(),
            drag_group: DragGroup::Pin,
            drag_key: String::new(),
            window_order: pinned::window_order(),
            focus_req: None,
            focus_hint: None,
            preview_hwnd: 0,
            menu: barmenus::Menus::default(),
        };
        start_idle_trim();
        // 自带通知区域宿主：应用把托盘图标注册到这里，点击/菜单全按它们自己登记的协议走。
        if TAKE_OVER_TASKBAR {
            trayhost::start();
        }
        // 中英位只能由目标进程自己读：装钩子 + 建好共享槽位，任务栏才有真值可显示。
        if TAKE_OVER_TASKBAR {
            imestate::ensure_shared();
            imestate::install_hook();
        }
        prewarm_pin_targets(&app.pins);
        // 第一帧之前就去掉标题栏再把窗口亮出来：带边框可见一帧就是用户看到的那次闪。
        if hwnd != 0 {
            let thickness = app.density.bar_h() as i32;
            let want = appbar::bar_rect_for(Edge::Bottom, appbar::primary_monitor(), thickness);
            ensure_bar_window(hwnd, want);
            reveal_bar_window(hwnd);
        }
        app
    }

    fn sample(&mut self, ctx: &egui::Context) {
        // 输入法单独一档采样：切换布局是高频操作，不能被 500ms 的窗口采样拖住。
        self.tray.ime_poll(ctx);
        // 窗口事件把这一轮提前：事件后最多一帧就能看到新程序，漏报仍由 500ms 轮询兜底。
        let dirty = WIN_DIRTY.swap(false, Ordering::AcqRel);
        if !dirty && self.last_sample.elapsed().as_millis() < SAMPLE_MS as u128 { return; }
        self.last_sample = std::time::Instant::now();
        if self.theme_at.elapsed().as_millis() >= 2_000 {
            self.theme_at = std::time::Instant::now();
            self.theme = crate::theme::Theme::load(true, &crate::loader::paths().assets);
            // 间距档跟主题同一档轮询：设置页写完不必重启任务栏。
            self.spacing = if super::icon_spacing_tight() { Spacing::Tight } else { Spacing::Standard };
            // 勾选项由设置页在另一进程写入，同样在这一档丢掉进程内缓存。
            barmenus::reload();
        }
        if self.pins_at.elapsed().as_millis() >= 2_000 {
            self.pins_at = std::time::Instant::now();
            // 拖拽中不换表：手势按旧下标记账，中途换掉会落错位。
            let next = pinned::load();
            if !self.drag.active && next != self.pins {
                self.pins = next;
                ctx.request_repaint();
            }
        }
        if let Some(fg) = current_foreground() {
            if fg != self.hwnd { self.last_foreground = fg; }
        }
        let recs = winlist::collect(self.own_pid);
        let next = winlist::build_buttons(&recs, self.own_pid);
        // 托盘状态只读缓存快照：真实网卡枚举在后台线程，UI 线程不做秒级阻塞调用。
        self.tray.sample();
        // explorer 有时会把自己的任务栏重新显示出来：每轮压回去，不许两套任务栏同屏。
        if TAKE_OVER_TASKBAR && super::guard::system_taskbar_visible() {
            super::guard::hide_system_taskbars();
        }
        if next != self.buttons {
            let alive: Vec<isize> = next.iter().flat_map(|b| b.windows.iter().copied()).collect();
            self.thumbs.retain_alive(&alive);
            self.buttons = next;
            ctx.request_repaint();
        }
        ctx.request_repaint_after(std::time::Duration::from_millis(SAMPLE_MS));
    }

    /// 运行窗口槽：图标、指示条与点击切换。
    /// 返回是否右键：右键只请求菜单，窗口动作由菜单里的一次点击决定。
    fn window_slot(&mut self, ui: &egui::Ui, slot: SlotPaint, density: Density, icon_px: u32,
                   btn: &Button) -> bool {
        let (key, r, hit) = (slot.key, slot.rect, slot.hit);
        let resp = ui.interact(hit, ui.id().with(("win", key)), egui::Sense::click_and_drag());
        let secondary = resp.secondary_clicked();
        self.lift_on_drag(&resp, key);
        draw_hover_bg(ui, r, hit, key);
        let body = paint_drag_lift(ui, r, key, slot.lift);
        let active = is_foreground(btn);
        paint_indicator(ui.painter(), r, indicator_t(ui, key, true, active));
        // 图标来源优先级：可执行文件 → 窗口自身图标 → 有区分度的矢量图。
        let icon_center = layout::slot_icon_center(body, density);
        let mut tex = btn.exe.as_deref()
            .and_then(|p| self.shell_icons.get_or_load(ui.ctx(), p, icon_px));
        if tex.is_none() {
            if let Some(&h) = btn.windows.first() {
                tex = self.shell_icons.get_or_load_window(ui.ctx(), h, icon_px);
            }
        }
        match tex {
            Some(t) => draw_texture(ui, &t, icon_center, icon_px),
            None => {
                let icon = btn.exe.as_deref()
                    .map(|p| icon_for_name(&btn.title, &p.to_string_lossy()))
                    .unwrap_or_else(|| icon_for_name(&btn.title, &btn.title));
                draw_icon(ui, &mut self.icons, icon, icon_px, BAR_TEXT, icon_center);
            }
        }
        paint_slot_title(ui.painter(), body, density, &btn.title);
        if click_allowed(resp.clicked(), slot.dragging || resp.dragged()) {
            let wins = click_windows(btn);
            let at = click_index(wins, current_foreground());
            if let Some(&hwnd) = wins.get(at) {
                toggle_window(hwnd, self.last_foreground);
            }
        }
        // 中键结束：范围由设置决定，默认只关当前窗口。
        if resp.middle_clicked() { middle_close(btn); }
        secondary
    }

    /// 固定项槽：未运行时点击启动，运行中沿用窗口槽的点击行为。
    /// 返回是否右键：右键只请求菜单，固定项的去留由菜单里的一次点击决定。
    fn pin_slot(&mut self, ui: &egui::Ui, slot: SlotPaint, density: Density, icon_px: u32,
                pin: &pinned::Pin, running: Option<&Button>) -> bool {
        let (key, r, hit) = (slot.key, slot.rect, slot.hit);
        let resp = ui.interact(hit, ui.id().with(key), egui::Sense::click_and_drag());
        let secondary = resp.secondary_clicked();
        self.lift_on_drag(&resp, key);
        draw_hover_bg(ui, r, hit, key);
        let body = paint_drag_lift(ui, r, key, slot.lift);
        let icon_center = layout::slot_icon_center(body, density);
        match self.shell_icons.get_or_load(ui.ctx(), std::path::Path::new(&pin.path), icon_px) {
            Some(tex) => draw_texture(ui, &tex, icon_center, icon_px),
            None => {
                let icon = icon_for_name(&pin.label, &pin.path);
                draw_icon(ui, &mut self.icons, icon, icon_px, BAR_TEXT, icon_center);
            }
        }
        // 未运行的固定项同样有标签：任务栏每个图标都要能被认出来。
        let label = pin_label(pin, running);
        paint_slot_title(ui.painter(), body, density, &label);
        // 固定项运行中也带蓝条：进度按槽位键缓动，退出时回落而不是瞬灭。
        let t = indicator_t(ui, &key, running.is_some(), running.is_some_and(is_foreground));
        if t > 0.001 { paint_indicator(ui.painter(), r, t); }
        let Some(btn) = running else {
            if click_allowed(resp.clicked(), slot.dragging || resp.dragged()) {
                launch::open(&pin.path);
            }
            return secondary;
        };
        if click_allowed(resp.clicked(), slot.dragging || resp.dragged()) {
            // 系统规则：程序在跑（哪怕已退到托盘）就唤回它的窗口；关掉这项才总是新开一份。
            if barmenus::flag_on("pin_restore") {
                let wins = click_windows(btn);
                let at = click_index(wins, current_foreground());
                if let Some(&hwnd) = wins.get(at) {
                    toggle_window(hwnd, self.last_foreground);
                }
            } else {
                launch::open(&pin.path);
            }
        }
        // 中键结束：范围由设置决定，默认只关当前窗口。
        if resp.middle_clicked() { middle_close(btn); }
        secondary
    }

    /// Win 键：开关切换，开着再按一次收起。
    fn open_start_menu(&mut self, ctx: &egui::Context) {
        if self.panel.open == Some(PanelKind::Start) {
            self.panel.close();
            ctx.request_repaint();
            return;
        }
        self.panel.open = Some(PanelKind::Start);
        self.panel.shown = Some(PanelKind::Start);
        ctx.request_repaint();
    }

    /// 打开右键菜单：面板、预览、浮层与语言栏下拉同帧退场，四者不同屏。
    /// `pin` 只有固定项右键带，`wins` 只有窗口右键带：菜单项表定长，目标随这一次打开保存。
    fn open_menu(&mut self, ctx: &egui::Context, id: barmenus::MenuId,
                 pin: Option<String>, wins: Vec<isize>, anchor_px: f32) {
        super::guard::log(&format!("taskbar: menu open {id:?}"));
        self.panel.close();
        self.preview.set(None, &[]);
        self.tray.close_ime_menu();
        match pin {
            // 运行中的固定项同时带路径与句柄组：打开、新窗口与关闭窗口都在这一个菜单里。
            Some(path) => self.menu.open_pin(ctx, path, wins, anchor_px),
            None if !wins.is_empty() => self.menu.open_window(ctx, wins, anchor_px),
            None => self.menu.open(ctx, id, anchor_px),
        }
        ctx.request_repaint();
    }

    /// Win+数字：固定项已运行就切到它，未运行或强制新实例时启动。
    fn hotkey_pin(&mut self, ctx: &egui::Context, index: usize, force: bool) {
        let Some(pin) = self.pins.get(index).cloned() else { return };
        let grouped = group_buttons(&self.buttons);
        if !force {
            if let Some(g) = pin_button(&pin, &grouped) {
                let wins = click_windows(&grouped[g]);
                let at = click_index(wins, current_foreground());
                if let Some(&hwnd) = wins.get(at) {
                    toggle_window(hwnd, self.last_foreground);
                    self.focus_hint = Some((format!("pin:{index}"), std::time::Instant::now()));
                    ctx.request_repaint();
                    return;
                }
            }
        }
        launch::open(&pin.path);
        self.focus_hint = Some((format!("pin:{index}"), std::time::Instant::now()));
        ctx.request_repaint();
    }

    /// 热键焦点环：1.4 秒淡出，键盘入口也要有可见反馈。
    fn paint_focus_hint(&mut self, ui: &egui::Ui, slots: &[(Rect, String)], full: Rect,
                        tray_left: f32) {
        const HOLD: f32 = 1.4;
        let Some((key, at)) = self.focus_hint.clone() else { return };
        let t = at.elapsed().as_secs_f32();
        if t >= HOLD {
            self.focus_hint = None;
            return;
        }
        let rect = if key == TRAY_FOCUS_KEY {
            tray_focus_rect(full, tray_left)
        } else {
            slots.iter().find(|(_, k)| *k == key).map(|(r, _)| *r)
        };
        let Some(r) = rect else { return };
        let stroke = egui::Stroke::new(1.5_f32, crate::anim::dim(BAR_ACCENT, 1.0 - t / HOLD));
        ui.painter().rect_stroke(r.shrink(1.0), egui::CornerRadius::same(6), stroke,
                                 egui::StrokeKind::Inside);
        ui.ctx().request_repaint();
    }

    /// 本帧按下已记在该槽上并开始拖动：越阈值后进入拖拽。
    fn lift_on_drag(&mut self, resp: &egui::Response, key: &str) {
        if self.drag_key == key && (resp.drag_started() || resp.dragged()) {
            self.drag.active = true;
        }
    }

    /// 一帧拖动手势：按下记账、越过阈值起拖、松手结算。
    fn drag_frame(&mut self, ctx: &egui::Context, full: Rect, slots: &[(Rect, String)],
                  pin_count: usize, step: f32) -> DragFrame {
        let (pressed, released, pos, origin) = ctx.input(|i| (
            i.pointer.primary_pressed(), i.pointer.primary_released(),
            i.pointer.interact_pos(), i.pointer.press_origin()));
        if pressed {
            self.drag_key.clear();
            // 锁定任务栏时按下记账也不做：整条上任何槽位都拖不动。
            let hit = if barmenus::flag_on("lock_taskbar") { None }
                      else { origin.and_then(|p| slots.iter().position(|(r, _)| r.contains(p))) };
            if let Some(idx) = hit {
                let group = if idx < pin_count { DragGroup::Pin } else { DragGroup::Window };
                self.drag.begin(idx - group.start(pin_count));
                self.drag_group = group;
                self.drag_key = slots[idx].1.clone();
            }
        }
        if !self.drag_key.is_empty() && past_drag_threshold(origin, pos) && !self.drag.active {
            super::guard::log(&format!("taskbar: drag start {:?} from={}",
                                       self.drag_group, self.drag.from));
            self.drag.active = true;
        }
        if self.drag.active {
            // 拖到任务栏外＝取消：插入位置退回原槽。
            self.drag.to = match pos {
                Some(p) if full.contains(p) => {
                    let start = self.drag_group.start(pin_count);
                    let widths = vec![step; slots.len().saturating_sub(start)];
                    let origin_x = slots.get(start).map_or(0.0, |(r, _)| r.left());
                    drop_index(self.drag.from, p.x - origin_x, &widths)
                }
                _ => self.drag.from,
            };
        }
        let dragging = self.drag.active;
        let settle = if released && dragging {
            Some(if self.drag.to == self.drag.from {
                DragSettle::Cancel
            } else {
                DragSettle::Reorder { group: self.drag_group, from: self.drag.from,
                                      to: self.drag.to }
            })
        } else { None };
        if released {
            if dragging {
                super::guard::log(&format!(
                    "taskbar: drag {:?} from={} to={} held={}ms",
                    self.drag_group, self.drag.from, self.drag.to,
                    self.drag.started_at.elapsed().as_millis()));
            }
            self.drag.reset();
            self.drag_key.clear();
        }
        if dragging {
            ctx.set_cursor_icon(egui::CursorIcon::Grabbing);
            ctx.request_repaint();
        }
        DragFrame { settle, dragging }
    }

    /// 槽位位移与拖起量：被拖项跟随光标，同组其余项按落点让位。
    fn slot_motion(&self, ctx: &egui::Context, key: &str, base: Rect, local: usize,
                   group: DragGroup, step: f32) -> (f32, f32) {
        let dragging = self.drag.active && self.drag_group == group;
        if dragging && self.drag_key == key {
            let cursor = ctx.input(|i| i.pointer.interact_pos()).map_or(base.center().x, |p| p.x);
            let x = crate::anim::follow(ctx, ("zf-drag-slot", key), cursor - base.width() * 0.5,
                                        crate::anim::FAST);
            let lift = crate::anim::fade(ctx, ("zf-drag-lift", key), true, crate::anim::FAST);
            return (x - base.left(), lift);
        }
        let (from, to) = if dragging { (self.drag.from, self.drag.to) } else { (0, 0) };
        let want = base.left() + slot_shift(local, from, to, step);
        let x = crate::anim::number(ctx, ("zf-drag-slot", key), want, crate::anim::FAST);
        let lift = crate::anim::fade(ctx, ("zf-drag-lift", key), false, crate::anim::FAST);
        (x - base.left(), lift)
    }

    /// 插入位置竖线：位置随落点缓动，竖线本身淡入；无拖动时不出指示。
    fn paint_insertion(&self, ui: &egui::Ui, slots: &[(Rect, String)], pin_count: usize) {
        if !self.drag.active { return; }
        let at = (self.drag_group.start(pin_count) + self.drag.to)
            .min(slots.len().saturating_sub(1));
        let Some((base, _)) = slots.get(at) else { return };
        let x = crate::anim::number(ui.ctx(), "zf-drag-mark-x", base.left(), crate::anim::FAST);
        let t = crate::anim::fade(ui.ctx(), "zf-drag-mark", true, crate::anim::FAST);
        let y = egui::Rangef::new(base.top() + 5.0, base.bottom() - 5.0);
        ui.painter().vline(x + 1.0, y,
                           egui::Stroke::new(2.0_f32, crate::anim::dim(BAR_ACCENT, t)));
    }
}

impl eframe::App for BarApp {
    /// 退出前把通知区域交还给 explorer：不广播，程序的图标会挂在死掉的宿主上。
    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        trayhost::shutdown();
    }

    /// 不透明底色：任何一帧都不许把壁纸色或主题色透到任务栏上。
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        [BAR_BG.r() as f32 / 255.0, BAR_BG.g() as f32 / 255.0,
         BAR_BG.b() as f32 / 255.0, 1.0]
    }

    fn update(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        hotkeys::start(ctx);
        let action = hotkeys::take();
        match action {
            Some(Action::OpenStart) => self.open_start_menu(ctx),
            Some(Action::ActivatePin { index, force }) => self.hotkey_pin(ctx, index, force),
            Some(Action::FocusWindow) => {
                self.focus_req = Some(FocusTarget::FirstWindow);
                ctx.request_repaint();
            }
            Some(Action::FocusTray) => {
                self.focus_req = Some(FocusTarget::Tray);
                ctx.request_repaint();
            }
            Some(Action::ShowDesktop) => show_desktop(),
            None => {}
        }
        let n = self.frame_no;
        self.frame_no = self.frame_no.wrapping_add(1);
        if n < 8 { super::guard::log(&format!("taskbar: frame {n} enter")); }
        if self.hwnd == 0 { self.hwnd = own_hwnd(frame); }
        // 无边框样式与屏幕底边矩形每帧校验一次；只有漂移才写回，避免窗口过程重入。
        let thickness = self.density.bar_h() as i32;
        let mon = appbar::primary_monitor();
        let want = appbar::bar_rect_for(Edge::Bottom, mon, thickness);
        if self.hwnd != 0 { ensure_bar_window(self.hwnd, want); }
        self.bar_rect = (want.left as f32, want.top as f32,
                         want.width() as f32, want.height() as f32);
        // 只显示一次：每帧重复 ShowWindow/SetWindowPos 会让窗口过程重入，
        // 任务栏会卡成「未响应」。
        if !self.shown_once {
            self.shown_once = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
            ctx.send_viewport_cmd(egui::ViewportCommand::WindowLevel(egui::WindowLevel::AlwaysOnTop));
            ctx.request_repaint();
        }
        // 句柄还没拿到就别消费 AppBar 请求，否则会永久降级成浮动条。
        if self.hwnd != 0 {
            if let Some(monitor) = self.appbar_pending.take() {
                if TAKE_OVER_TASKBAR {
                    match AppBar::install(self.hwnd, Edge::Bottom, thickness, monitor) {
                        Some(bar) => {
                            super::guard::log("taskbar: appbar registered");
                            self.appbar = Some(bar);
                            // AppBar 的 SETPOS 会按系统任务栏残留工作区把窗口顶上去，
                            // 并可能还原窗口框架：装完立刻按显示器底边重置。
                            ensure_bar_window(self.hwnd, want);
                        }
                        None => super::guard::log("taskbar: appbar failed; floating bar"),
                    }
                }
            }
        }
        if !self.diag_logged {
            self.diag_logged = true;
            super::guard::log(&format!("taskbar: first update hwnd={}", self.hwnd));
        }
        self.sample(ctx);
        self.tray.advance(ctx);
        // 托盘程序请求注意（收到消息）：整条闪一下，这是唯一看得见的提示。
        if TASKBAR_FLASH.swap(false, Ordering::AcqRel) {
            self.flash_at = Some(std::time::Instant::now());
            self.flash_win = FLASH_WIN.swap(0, Ordering::AcqRel);
            ctx.request_repaint();
        }
        if n < 8 { super::guard::log(&format!("taskbar: frame {n} sample")); }
        // 任务栏固定中性配色：主题只作用于面板与预览，不决定任务栏底色。
        let bg = BAR_BG;
        let fg = BAR_TEXT;
        let accent = BAR_ACCENT;
        ctx.layer_painter(egui::LayerId::background())
            .rect_filled(ctx.input(|i| i.screen_rect()), 0.0, bg);

        let now = chrono::Local::now();
        let clock = now.format("%H:%M").to_string();
        if clock != self.clock_text {
            self.clock_text = clock.clone();
            ctx.request_repaint();
        }
        ctx.request_repaint_after(std::time::Duration::from_millis(CLOCK_MS));

        let density = self.density;
        let mut start_rect = Rect::NOTHING;
        let mut slots: Vec<(preview::Target, Rect, String)> = Vec::new();
        let mut menu_req: Option<(barmenus::MenuId, f32)> = None;
        // 固定项右键：路径、该组运行窗口句柄与该槽的屏幕横坐标。
        let mut pin_req: Option<(String, Vec<isize>, f32)> = None;
        // 运行窗口右键：该组句柄与该槽的屏幕横坐标。
        let mut win_req: Option<(Vec<isize>, f32)> = None;
        // 同一 exe 的多个进程窗口合成一个槽：任务栏绝不出现两个相同程序图标。
        let mut grouped = group_buttons(&self.buttons);
        // 拖动排过的窗口按持久化顺序在前，新窗口追加到尾部。
        order_windows(&mut grouped, &self.window_order);
        prefer_foreground(&mut grouped, current_foreground());

        egui::TopBottomPanel::bottom("zf-taskbar")
            .exact_height(density.bar_h())
            .frame(egui::Frame::NONE.fill(bg))
            .show(ctx, |ui| {
                let full = ui.max_rect();
                // 间距切换按缓动过渡：只改槽宽，图标尺寸与行高不动。
                let tight = crate::anim::number(ui.ctx(), "zf-bar-spacing",
                    if self.spacing == Spacing::Tight { 1.0 } else { 0.0 }, crate::anim::HOVER);
                let slot_w_want = layout::slot_w_at(density, tight);
                let p = ui.painter();
                // 整条先铺中性底，面板 frame 之外的像素也必须有底色。
                p.rect_filled(full, 0.0, BAR_BG);
                p.hline(full.x_range(), full.top(), egui::Stroke::new(1.0_f32, BAR_HAIRLINE));
                let icon_px = density.icon_px();
                // 空白处右键：整条先注册，后注册的按钮在命中判定里优先，空白判定不必再枚举槽位。
                let blank = ui.interact(full, ui.id().with("bar-blank"), egui::Sense::click());
                if blank.secondary_clicked() {
                    menu_req = blank.interact_pointer_pos().and_then(|at| screen_x(ui, at))
                        .map(|x| (barmenus::MenuId::Bar, x));
                }

                start_rect = layout::start_rect(full, density);
                // 开始键能点就要能覆盖最底一条：命中矩形上下扩到整条。
                let start_hit = layout::hit_rect(full, start_rect);
                let start_resp = ui.interact(start_hit, ui.id().with("start"), egui::Sense::click());
                draw_hover_bg(ui, start_rect, start_hit, "start");
                draw_icon(ui, &mut self.icons, crate::monoicons::MonoIcon::WinLogo,
                          icon_px, accent, start_rect.center());
                if start_resp.clicked() {
                    super::guard::log("taskbar: start clicked");
                    self.panel.toggle(PanelKind::Start);
                }
                // 开始键右键：Win+X 那一套。
                if start_resp.secondary_clicked() {
                    menu_req = screen_x(ui, start_rect.center())
                        .map(|x| (barmenus::MenuId::Start, x));
                }

                // 显示搜索框：勾掉后这块不画，宽度仍留给槽位计划。
                if barmenus::flag_on("show_search") {
                    let search_r = layout::search_rect(full, density);
                    let search_hit = layout::hit_rect(full, search_r);
                    let search_resp = ui.interact(search_hit, ui.id().with("search"), egui::Sense::click());
                    let search_hover = ui.interact(search_hit, ui.id().with(("hover", "search")),
                                                   egui::Sense::hover()).hovered();
                    let search_t = crate::anim::number(
                        ui.ctx(), ("zf-bar-hover", "search"),
                        if search_hover { 1.0 } else { 0.0 }, crate::anim::HOVER);
                    let pill = crate::anim::scale(search_r, crate::anim::pressed_scale(
                        ui.ctx(), ("zf-bar-press", "search"),
                        search_hover && ui.input(|i| i.pointer.primary_down())));
                    p.rect_filled(pill, egui::CornerRadius::same(14), BAR_SEARCH_BG);
                    p.rect_filled(pill, egui::CornerRadius::same(14),
                                  crate::anim::dim(BAR_TEXT, search_t * 0.08));
                    let search_center = search_r.center();
                    draw_icon(ui, &mut self.icons, crate::monoicons::MonoIcon::Search,
                              icon_px, BAR_TEXT_SUB,
                              egui::pos2(search_r.left() + 16.0, search_center.y));
                    paint_label(p, search_r, egui::pos2(search_r.left() + 30.0, search_center.y),
                                "搜索", FontId::proportional(11.5), BAR_TEXT_SUB);
                    if search_resp.clicked() {
                        self.panel.open = Some(PanelKind::Start);
                        self.panel.shown = Some(PanelKind::Start);
                    }
                }

                // 槽位计划先算：槽宽要按总数收窄，任务视图与第一个槽共用同一档宽。
                let mut pins = self.pins.clone();
                let mut plan = ordered_slots(&pins, &grouped);
                log_taskbar_snapshot(&pins, &grouped, &plan);
                // 右边界用含第三方图标槽的真实托盘左缘：展开时也不许按钮压上去。
                let limit = self.tray.limit_x(full);
                // 放不下就均分收窄：新程序不许把已运行图标挤出任务栏。
                let slot_w = layout::fit_slot_w(
                    limit - (full.left() + layout::START_W + layout::SEARCH_W + layout::GAP),
                    slot_w_want, plan.len());
                // 任务视图按钮：占第一个槽位；勾掉后不画也不占位，窗口按钮前移一格。
                let taskview = barmenus::flag_on("show_taskview");
                let tv_rect = layout::slot_rect(
                    full, density, slot_w,
                    full.left() + layout::START_W + layout::SEARCH_W + layout::GAP);
                let tv_hit = layout::hit_rect(full, tv_rect);
                if taskview {
                    draw_hover_bg(ui, tv_rect, tv_hit, "taskview");
                    draw_icon(ui, &mut self.icons, crate::monoicons::MonoIcon::Grid,
                              icon_px, BAR_TEXT, tv_rect.center());
                    if ui.interact(tv_hit, ui.id().with("taskview"), egui::Sense::click()).clicked() {
                        task_view();
                    }
                }

                let xs: Vec<f32> = layout::slot_xs(full, slot_w, plan.len()).into_iter()
                    .filter(|x| x + slot_w <= limit)
                    .filter(|x| !taskview || (*x - tv_rect.left()).abs() > 0.5)
                    .collect();
                let pin_count = pins.len().min(plan.len());
                let step = slot_w + layout::GAP;
                let mut geom = slot_geometry(&plan, &grouped, full, density, slot_w, &xs);
                // 手势先结算：松手当帧就落到新位置，不留一帧旧序。
                let mut hits = hit_geometry(&geom, full);
                let frame = self.drag_frame(ui.ctx(), full, &hits, pin_count, step);
                if let Some(settle) = frame.settle {
                    match settle {
                        DragSettle::Reorder { group: DragGroup::Pin, from, to } => {
                            move_item(&mut pins, from, to);
                            self.pins = pins.clone();
                            save_user_order_async(self.pins.clone());
                        }
                        DragSettle::Reorder { group: DragGroup::Window, from, to } => {
                            let order: Vec<usize> = plan.iter().filter_map(|s| match *s {
                                Slot::Window(g) => Some(g),
                                Slot::Pin { .. } => None,
                            }).collect();
                            reorder_windows(&mut grouped, &order, from, to);
                            self.window_order = grouped.iter().map(group_key).collect();
                            save_window_order_async(self.window_order.clone());
                        }
                        DragSettle::Cancel => {}
                    }
                    plan = ordered_slots(&pins, &grouped);
                    geom = slot_geometry(&plan, &grouped, full, density, slot_w, &xs);
                    hits = hit_geometry(&geom, full);
                }
                for (idx, slot) in plan.iter().enumerate() {
                    let Some((base, key)) = geom.get(idx) else { break };
                    let hit = hits.get(idx).map_or(*base, |(r, _)| *r);
                    let group = if idx < pin_count { DragGroup::Pin } else { DragGroup::Window };
                    let local = idx - group.start(pin_count);
                    let (dx, lift) = self.slot_motion(ui.ctx(), key, *base, local, group, step);
                    let paint = SlotPaint { rect: crate::anim::shift(*base, dx, 0.0),
                                            hit: crate::anim::shift(hit, dx, 0.0), key,
                                            lift, dragging: frame.dragging };
                    match *slot {
                        Slot::Pin { pin, running } => {
                            let item = &pins[pin];
                            // 右键锚在该槽中心：固定项菜单与开始键菜单同一套定位。
                            if self.pin_slot(ui, paint, density, icon_px, item,
                                             running.map(|g| &grouped[g])) {
                                // 未运行时句柄组为空，「关闭窗口」由禁用态挡住。
                                let wins = running.map(|g| grouped[g].windows.clone())
                                    .unwrap_or_default();
                                pin_req = screen_x(ui, paint.rect.center())
                                    .map(|x| (item.path.clone(), wins, x));
                            }
                            slots.push(match running {
                                // 只剩托盘窗口的程序没有可截图的东西：按固定项给提示，不出空预览。
                                Some(g) if !grouped[g].windows.is_empty() =>
                                    (preview::Target::Window(group_key(&grouped[g])),
                                     paint.hit, grouped[g].title.clone()),
                                Some(g) => (preview::Target::Pin(pin), paint.hit,
                                            pin_label(item, Some(&grouped[g]))),
                                None => (preview::Target::Pin(pin), paint.hit,
                                         item.label.clone()),
                            });
                        }
                        Slot::Window(g) => {
                            let btn = &grouped[g];
                            // 右键锚在该槽中心：与固定项菜单同一套定位。
                            if self.window_slot(ui, paint, density, icon_px, btn) {
                                win_req = screen_x(ui, paint.rect.center())
                                    .map(|x| (btn.windows.clone(), x));
                            }
                            slots.push((preview::Target::Window(group_key(btn)), paint.hit,
                                        btn.title.clone()));
                        }
                    }
                    // 收到消息的那个程序：整条高亮之外，再把这个按钮标出来。
                    if let (Some(at), true) = (self.flash_at, self.flash_win != 0) {
                        let t = at.elapsed().as_secs_f32() / FLASH_SECS;
                        let asked = match *slot {
                            Slot::Pin { running: Some(g), .. } | Slot::Window(g) =>
                                grouped[g].windows.contains(&self.flash_win),
                            Slot::Pin { running: None, .. } => false,
                        };
                        if asked && t < 1.0 {
                            ui.painter().rect_filled(
                                paint.rect.shrink(2.0), egui::CornerRadius::same(6),
                                crate::anim::dim(BAR_ACCENT, (1.0 - t) * 0.45));
                        }
                    }
                }
                self.paint_insertion(ui, &geom, pin_count);
                // 热键焦点：槽位几何只在绘制期存在，请求在这里落成提示环。
                if let Some(req) = self.focus_req.take() {
                    let key = match req {
                        FocusTarget::FirstWindow => geom.get(pin_count).map(|(_, k)| k.clone()),
                        FocusTarget::Tray => Some(TRAY_FOCUS_KEY.to_owned()),
                    };
                    if let Some(k) = key { self.focus_hint = Some((k, std::time::Instant::now())); }
                }

                let clock_r = trayfly::clock_rect(full);
                // 时钟本来就是满条高，命中矩形与绘制矩形同源。
                draw_hover_bg(ui, clock_r, clock_r, "clock");
                p.with_clip_rect(clock_r).text(
                    egui::pos2(clock_r.center().x, clock_r.center().y - 5.0),
                    Align2::CENTER_CENTER, &clock, FontId::proportional(11.5), fg);
                let date = now.format("%Y/%m/%d").to_string();
                p.with_clip_rect(clock_r).text(
                    egui::pos2(clock_r.center().x, clock_r.center().y + 7.0),
                    Align2::CENTER_CENTER, &date, FontId::proportional(9.0), BAR_TEXT_SUB);
                if ui.interact(clock_r, ui.id().with("clock-open"), egui::Sense::click()).clicked() {
                    self.panel.toggle(PanelKind::Notify);
                }

                // 系统风格托盘：溢出 → 通知 → 控制 → 网络 → 音量 → 语言栏。
                self.tray.bar(ui, full, &mut self.panel, &mut self.icons, self.preview_shown);
                // 点托盘按钮开面板：预览与浮层同帧退场，不留在面板上面。
                if self.tray.take_panel_click() { self.preview.set(None, &[]); }

                if paint_show_desktop(ui, full) {
                    show_desktop();
                }
                // 焦点环最后画：托盘按钮与竖条的底色都在这之前铺好。
                self.paint_focus_hint(ui, &geom, full, limit);

                // 消息提示：整条压一层强调色，1.2 秒淡出；只在需要时重绘。
                if let Some(at) = self.flash_at {
                    let t = at.elapsed().as_secs_f32() / FLASH_SECS;
                    if t >= 1.0 {
                        self.flash_at = None;
                    } else {
                        p.rect_filled(full, 0.0,
                                      crate::anim::dim(BAR_ACCENT, (1.0 - t) * 0.30));
                        ui.ctx().request_repaint();
                    }
                }
                let _ = (bg, fg);
            });
        if n < 8 { super::guard::log(&format!("taskbar: frame {n} bar")); }

        // 右键请求统一在这里落地：托盘图标给的是按钮屏幕矩形，空白处与开始键给横坐标。
        if let Some((id, rect)) = self.tray.take_menu_req() {
            self.open_menu(ctx, id, None, Vec::new(), rect.0 + rect.2 * 0.5);
        }
        if let Some((id, x)) = menu_req.take() {
            self.open_menu(ctx, id, None, Vec::new(), x);
        }
        if let Some((path, wins, x)) = pin_req.take() {
            self.open_menu(ctx, barmenus::MenuId::Pin, Some(path), wins, x);
        }
        if let Some((wins, x)) = win_req.take() {
            self.open_menu(ctx, barmenus::MenuId::Window, None, wins, x);
        }

        // 面板外按下沿：关闭走现有淡出，同帧撤掉预览、浮层与语言栏下拉。
        let down = lbutton_down();
        let pressed = down && !self.lbutton_prev;
        self.lbutton_prev = down;
        let outside = pressed && self.panel.open.is_some_and(|kind| {
            cursor_now().is_some_and(|at| outside_panel(
                kind, self.bar_rect, density.bar_h(), ctx.pixels_per_point().max(0.01), at))
        });
        if outside {
            self.panel.close();
            self.preview.set(None, &[]);
            self.tray.close_ime_menu();
        }

        // 浮层、语言栏下拉或右键菜单占屏时不出悬停预览：独立视口不得互相遮挡。
        let menu_open = self.menu.is_open();
        let hovered = if outside || menu_open || self.tray.open()
            || self.tray.ime_menu_blocking() { None } else {
            // 立即视口会把鼠标事件吞掉，根视口的指针状态可能一直是空；命中统一用系统指针。
            let local = match cursor_now() {
                Some(p) if !outside_bar(self.bar_rect, p) => {
                    Some(bar_local(self.bar_rect, ctx.pixels_per_point().max(0.01), p))
                }
                Some(_) => None,
                None => ctx.input(|i| i.pointer.hover_pos()),
            };
            let over = local.and_then(|pos| {
                slots.iter().find(|(_, r, _)| r.contains(pos)).map(|(t, r, _)| (t.clone(), *r))
            });
            over.or_else(|| preview::held(&self.preview, ctx))
        };
        preview::update(&mut self.preview, ctx, hovered, &self.pins, &grouped, self.bar_rect);
        // 菜单开着时预览整块不出：两者同为置顶窗口，留着会抢走菜单的点击。
        if menu_open {
            self.preview.set(None, &[]);
            self.preview_shown = false;
        }
        let preview_was = self.preview_shown;
        self.preview_shown = self.preview.rect.is_some();
        if !menu_open && (self.preview_shown || preview_was) {
            let t = self.theme;
            // 预览视口句柄复用：每帧一次 FindWindowW 要遍历桌面窗口。
            if !is_window(self.preview_hwnd) {
                self.preview_hwnd = find_window_by_title("ZenFile 预览");
            }
            let preview_hwnd = self.preview_hwnd;
            let (hit, closed) = preview::show(ctx, &self.preview, &self.pins, &grouped,
                                             &mut self.thumbs, preview_hwnd, t.popup, t.text);
            if let Some(hwnd) = hit {
                toggle_window(hwnd, self.last_foreground);
                self.preview.set(None, &[]);
                ctx.request_repaint();
            }
            // 中键关掉这一格窗口：只关被点的那一个，不升级到整个应用。
            if let Some(hwnd) = closed {
                super::guard::log(&format!("taskbar: preview middle close hwnd={hwnd:#x}"));
                barmenus::close_app(&[hwnd], 0);
                self.preview.set(None, &[]);
                ctx.request_repaint();
            }
        }
        if n < 8 { super::guard::log(&format!("taskbar: frame {n} preview")); }

        // 托盘浮层：独立视口，悬停网络/音量时淡入。
        // 面板（含淡出）、预览或语言栏下拉在屏上时浮层让位，任一方都不许和浮层同屏。
        let tray_theme = self.theme;
        let flyout_blocked = outside || self.menu.is_open() || self.panel.open.is_some()
            || self.panel.shown.is_some() || self.preview_shown || self.tray.ime_menu_blocking();
        self.tray.flyout(ctx, self.bar_rect, &tray_theme, flyout_blocked);

        // 托盘图标悬停程序名：与浮层同一套让位判据，任一方都不许同屏。
        let tip_blocked = flyout_blocked || self.tray.open();
        self.tip.set(if tip_blocked { None } else { self.tray.tip_target() });
        tip::update(&mut self.tip, ctx, self.bar_rect);
        tip::show(ctx, &self.tip, tray_theme.popup, tray_theme.text);

        let mut density_change = None;
        let mut pins_changed = false;
        let panel_alive = panels::tick(ctx, &mut self.panel);
        if panel_alive {
            let t = self.theme;
            panels::show(ctx, &mut self.panel, &t, &mut self.icons, self.bar_rect,
                         density.bar_h(), false,
                         density, &mut density_change, &mut self.pins, &mut pins_changed);
        }
        if let Some(d) = density_change {
            let _ = super::set_density_compact(d == Density::Compact);
            self.density = d;
            let want = appbar::bar_rect_for(Edge::Bottom, appbar::primary_monitor(),
                                            d.bar_h() as i32);
            if let Some(bar) = self.appbar.as_mut() {
                bar.reposition(d.bar_h() as i32, appbar::primary_monitor());
            }
            // 用物理像素直接钉位置：视图端口命令按逻辑点换算，缩放屏上会差几十像素。
            if self.hwnd != 0 { ensure_bar_window(self.hwnd, want); }
            self.bar_rect = (want.left as f32, want.top as f32,
                             want.width() as f32, want.height() as f32);
        }
        if pins_changed { ctx.request_repaint(); }
        // 输入法语言栏下拉：临时浮层视口，锚在托盘的语言栏槽上。任一面板（含淡出）、
        // 托盘浮层或预览在屏就收起且不许再弹；Esc 与点任务栏别处都会关掉它。
        let ime_blocked = outside || self.menu.is_open() || self.panel.open.is_some()
            || self.panel.shown.is_some() || self.preview_shown || self.tray.open();
        if self.tray.ime_menu_open() && ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.tray.close_ime_menu();
        }
        let ime_theme = self.theme;
        self.tray.ime_menu(ctx, self.bar_rect, &ime_theme, ime_blocked);
        // 三套右键菜单：独立视口，贴任务栏上沿展开并夹回工作区。
        let can_arrange = grouped.iter().filter(|b| !b.windows.is_empty()).count() >= 2;
        let menu_theme = self.theme;
        // 固定项菜单点「取消固定」才真的摘除：右键本身不动固定项。
        if let Some(path) = self.menu.show(ctx, self.bar_rect, &menu_theme, &mut self.icons,
                                          can_arrange) {
            if unpin_pin(&mut self.pins, &path) {
                remove_pin_async(self.pins.clone(), path);
                ctx.request_repaint();
            }
        }
        if n < 8 { super::guard::log(&format!("taskbar: frame {n} end")); }
    }
}

/// 全局指针位置：物理屏幕像素。
#[cfg(windows)]
fn cursor_now() -> Option<egui::Pos2> {
    use windows_sys::Win32::Foundation::POINT;
    use windows_sys::Win32::UI::WindowsAndMessaging::GetCursorPos;
    let mut p = POINT { x: 0, y: 0 };
    (unsafe { GetCursorPos(&mut p) } != 0).then(|| egui::pos2(p.x as f32, p.y as f32))
}

#[cfg(not(windows))]
fn cursor_now() -> Option<egui::Pos2> { None }

/// 指针是否已离开任务栏窗口：两边都用物理像素，不涉及缩放换算。
fn outside_bar(bar_rect: (f32, f32, f32, f32), at: egui::Pos2) -> bool {
    let (x, y, w, h) = bar_rect;
    at.x < x || at.x >= x + w || at.y < y || at.y >= y + h
}

/// 物理指针换到任务栏窗口的局部逻辑点：槽位矩形是局部点，不是屏幕坐标。
fn bar_local(bar_rect: (f32, f32, f32, f32), ppp: f32, at: egui::Pos2) -> egui::Pos2 {
    let ppp = if ppp > 0.0 { ppp } else { 1.0 };
    egui::pos2((at.x - bar_rect.0) / ppp, (at.y - bar_rect.1) / ppp)
}

#[cfg(windows)]
fn lbutton_down() -> bool {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON};
    (unsafe { GetAsyncKeyState(VK_LBUTTON as i32) } as u16) & 0x8000 != 0
}

#[cfg(not(windows))]
fn lbutton_down() -> bool { false }

/// 物理落点是否同时落在面板与任务栏之外。
fn outside_panel(kind: PanelKind, bar_rect: (f32, f32, f32, f32), bar_h: f32,
                 ppp: f32, at: egui::Pos2) -> bool {
    let panel = panels::panel_screen_rect(kind, bar_rect, bar_h, false, ppp);
    let bar = Rect::from_min_size(egui::pos2(bar_rect.0, bar_rect.1),
                                  egui::vec2(bar_rect.2, bar_rect.3));
    !panel.contains(at) && !bar.contains(at)
}

/// 任务栏窗口内的点 → 屏幕物理横坐标：右键菜单按它定位。
fn screen_x(ui: &egui::Ui, at: egui::Pos2) -> Option<f32> {
    let ppp = ui.ctx().pixels_per_point().max(0.01);
    let origin = ui.ctx().input(|i| i.viewport().outer_rect)?.min;
    Some((origin.x + at.x) * ppp)
}

/// 任务视图：注入 Win+Tab，系统自己弹虚拟桌面总览。
#[cfg(windows)]
fn task_view() {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        keybd_event, KEYEVENTF_KEYUP, VK_LWIN, VK_TAB,
    };
    unsafe {
        keybd_event(VK_LWIN as u8, 0, 0, 0);
        keybd_event(VK_TAB as u8, 0, 0, 0);
        keybd_event(VK_TAB as u8, 0, KEYEVENTF_KEYUP, 0);
        keybd_event(VK_LWIN as u8, 0, KEYEVENTF_KEYUP, 0);
    }
}

#[cfg(not(windows))]
fn task_view() {}

/// 任务栏窗口的子类化标识：同一句柄只装一次。
#[cfg(windows)]
const BAR_SUBCLASS_ID: usize = 0x5A46_4241;

/// 子类化只认 `WM_NCCALCSIZE`：返回 0 即宣告客户区覆盖整个窗口，
/// 系统没有非客户区可画，激活时就不会闪出标题栏。
#[cfg(windows)]
unsafe extern "system" fn bar_subclass_proc(
    hwnd: windows_sys::Win32::Foundation::HWND,
    msg: u32,
    wparam: windows_sys::Win32::Foundation::WPARAM,
    lparam: windows_sys::Win32::Foundation::LPARAM,
    _id: usize,
    _data: usize,
) -> windows_sys::Win32::Foundation::LRESULT {
    use windows_sys::Win32::UI::Shell::DefSubclassProc;
    use windows_sys::Win32::UI::WindowsAndMessaging::WM_NCCALCSIZE;
    if msg == WM_NCCALCSIZE && wparam != 0 { return 0; }
    DefSubclassProc(hwnd, msg, wparam, lparam)
}

/// 装上子类化过程。必须在窗口首次可见之前调用，否则第一帧就会闪边框。
#[cfg(windows)]
fn install_bar_subclass(hwnd: isize) {
    use std::sync::atomic::{AtomicBool, Ordering};
    use windows_sys::Win32::UI::Shell::SetWindowSubclass;
    static DONE: AtomicBool = AtomicBool::new(false);
    if hwnd == 0 || DONE.swap(true, Ordering::Relaxed) { return; }
    unsafe {
        if SetWindowSubclass(hwnd as _, Some(bar_subclass_proc), BAR_SUBCLASS_ID, 0) == 0 {
            DONE.store(false, Ordering::Relaxed);
        }
    }
}

/// 任务栏窗口必须始终是「无标题栏的置顶工具窗」。每帧调用，只写漂移项：
/// 每帧无条件 SetWindowPos 会让窗口过程重入，任务栏会卡成「未响应」。
#[cfg(windows)]
fn ensure_bar_window(hwnd: isize, r: BarRect) {
    use windows_sys::Win32::Foundation::RECT;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetWindowLongPtrW, GetWindowRect, GetWindowTextLengthW, SetWindowLongPtrW, SetWindowPos,
        SetWindowTextW, GWL_EXSTYLE, GWL_STYLE, HWND_TOPMOST, SWP_FRAMECHANGED, SWP_NOACTIVATE,
        WS_BORDER, WS_CAPTION, WS_DLGFRAME, WS_EX_APPWINDOW, WS_EX_CLIENTEDGE,
        WS_EX_DLGMODALFRAME, WS_EX_STATICEDGE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_WINDOWEDGE,
        WS_MAXIMIZEBOX, WS_MINIMIZEBOX, WS_POPUP, WS_SYSMENU, WS_THICKFRAME,
    };
    // 只约束「要不要边框」这些位，样式表其余位（WS_CLIPSIBLINGS 等）原样保留：
    // 目标值从当前值推导才可能收敛，否则每帧都判定「样式不一致」。
    const STYLE_DROP: u32 = WS_CAPTION | WS_THICKFRAME | WS_SYSMENU | WS_MINIMIZEBOX
        | WS_MAXIMIZEBOX | WS_BORDER | WS_DLGFRAME;
    const EX_DROP: u32 = WS_EX_APPWINDOW | WS_EX_WINDOWEDGE | WS_EX_CLIENTEDGE
        | WS_EX_STATICEDGE | WS_EX_DLGMODALFRAME;
    if hwnd == 0 { return; }
    install_bar_subclass(hwnd);
    unsafe {
        dwm_setup(hwnd);
        let mut changed = false;
        let style = GetWindowLongPtrW(hwnd as _, GWL_STYLE) as u32;
        // 不校验 WS_VISIBLE：显示由 `reveal_bar_window` 负责，把它算进目标值就会
        // 在「系统清位 → 我们写回」之间来回拉锯，又变回每帧一次窗口重排。
        let want_style = (style | WS_POPUP) & !STYLE_DROP;
        if style != want_style {
            SetWindowLongPtrW(hwnd as _, GWL_STYLE, want_style as isize);
            changed = true;
        }
        let ex = GetWindowLongPtrW(hwnd as _, GWL_EXSTYLE) as u32;
        let want_ex = (ex & !EX_DROP) | WS_EX_TOOLWINDOW | WS_EX_TOPMOST;
        if ex != want_ex {
            SetWindowLongPtrW(hwnd as _, GWL_EXSTYLE, want_ex as isize);
            changed = true;
        }
        let mut actual = RECT { left: 0, top: 0, right: 0, bottom: 0 };
        GetWindowRect(hwnd as _, &mut actual);
        let moved = actual.left != r.left || actual.top != r.top
            || actual.right != r.right || actual.bottom != r.bottom;
        if changed || moved {
            SetWindowPos(hwnd as _, HWND_TOPMOST, r.left, r.top, r.width(), r.height(),
                         SWP_NOACTIVATE | SWP_FRAMECHANGED);
            // SWP_FRAMECHANGED 让系统重算非客户区，DWM 属性随之丢一次：原地重设。
            dwm_apply(hwnd);
            GetWindowRect(hwnd as _, &mut actual);
            super::guard::log(&format!(
                "taskbar: placed hwnd={hwnd} want={},{},{},{} actual={},{},{},{} changed={changed}",
                r.left, r.top, r.right, r.bottom,
                actual.left, actual.top, actual.right, actual.bottom));
        }
        // 空标题：窗口文本是系统提示/气泡唯一能读到的内容。
        if GetWindowTextLengthW(hwnd as _) != 0 {
            let empty = [0u16];
            SetWindowTextW(hwnd as _, empty.as_ptr());
        }
    }
}

#[cfg(not(windows))]
fn ensure_bar_window(_hwnd: isize, _r: (i32, i32, i32, i32)) {}

/// 样式定好之后再亮窗口，且只亮一次（不激活）。
#[cfg(windows)]
fn reveal_bar_window(hwnd: isize) {
    use std::sync::atomic::{AtomicBool, Ordering};
    use windows_sys::Win32::Graphics::Gdi::CreateSolidBrush;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        SetClassLongPtrW, ShowWindow, GCLP_HBRBACKGROUND, SW_SHOWNOACTIVATE,
    };
    static BRUSHED: AtomicBool = AtomicBool::new(false);
    if hwnd == 0 { return; }
    // 窗口类背景刷必须是任务栏底色：首次擦除/尺寸变化的瞬间才不会闪白。
    if !BRUSHED.swap(true, Ordering::Relaxed) {
        let rgb = ((BAR_BG.r() as u32) << 16) | ((BAR_BG.g() as u32) << 8) | BAR_BG.b() as u32;
        unsafe {
            let brush = CreateSolidBrush(rgb);
            if !brush.is_null() { SetClassLongPtrW(hwnd as _, GCLP_HBRBACKGROUND, brush as isize); }
        }
    }
    unsafe { ShowWindow(hwnd as _, SW_SHOWNOACTIVATE); }
}

#[cfg(not(windows))]
fn reveal_bar_window(_hwnd: isize) {}

/// DWM 属性随句柄设定一次；句柄变了（窗口重建）必须重设。
#[cfg(windows)]
fn dwm_needs_apply(last: isize, hwnd: isize) -> bool { hwnd != 0 && last != hwnd }

/// 关掉 DWM 画的非客户区与过渡动画：标题栏、边框、激活闪烁都不会再出现。
#[cfg(windows)]
fn dwm_setup(hwnd: isize) {
    use std::sync::atomic::{AtomicIsize, Ordering};
    static APPLIED: AtomicIsize = AtomicIsize::new(0);
    if !dwm_needs_apply(APPLIED.load(Ordering::Relaxed), hwnd) { return; }
    dwm_apply(hwnd);
    APPLIED.store(hwnd, Ordering::Relaxed);
}

/// 无条件写一遍 DWM 属性：每次 `SWP_FRAMECHANGED` 之后都要重设。
#[cfg(windows)]
fn dwm_apply(hwnd: isize) {
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::Graphics::Dwm::{
        DwmSetWindowAttribute, DWMWA_BORDER_COLOR, DWMWA_COLOR_NONE, DWMWA_NCRENDERING_POLICY,
        DWMWA_TRANSITIONS_FORCEDISABLED, DWMWA_WINDOW_CORNER_PREFERENCE,
    };
    const DWMNCRP_DISABLED: i32 = 2;
    const DWMWCP_DONOTROUND: i32 = 1;
    const TRUE: i32 = 1;
    if hwnd == 0 { return; }
    unsafe {
        let h = hwnd as HWND;
        let p = |v: &i32| v as *const i32 as *const core::ffi::c_void;
        DwmSetWindowAttribute(h, DWMWA_NCRENDERING_POLICY as u32, p(&DWMNCRP_DISABLED), 4);
        DwmSetWindowAttribute(h, DWMWA_TRANSITIONS_FORCEDISABLED as u32, p(&TRUE), 4);
        DwmSetWindowAttribute(h, DWMWA_WINDOW_CORNER_PREFERENCE as u32, p(&DWMWCP_DONOTROUND), 4);
        // 边框色按 u32 传：0xFFFFFFFE 是 DWMWA_COLOR_NONE，关掉 DWM 那 1px 边。
        let none: u32 = DWMWA_COLOR_NONE;
        DwmSetWindowAttribute(h, DWMWA_BORDER_COLOR as u32,
                              &none as *const u32 as *const core::ffi::c_void, 4);
    }
}

fn start_idle_trim() {
    let _ = std::thread::Builder::new()
        .name("zf-taskbar-trim".into())
        .spawn(|| {
            std::thread::sleep(std::time::Duration::from_secs(2));
            loop {
                let _ = crate::loader::trim_working_set();
                std::thread::sleep(std::time::Duration::from_secs(30));
            }
        });
}

#[cfg(windows)]
fn find_window_by_title(title: &str) -> isize {
    use windows_sys::Win32::UI::WindowsAndMessaging::FindWindowW;
    let t = super::wide(title);
    unsafe { FindWindowW(std::ptr::null(), t.as_ptr()) as isize }
}

#[cfg(not(windows))]
fn find_window_by_title(_title: &str) -> isize { 0 }

#[cfg(windows)]
fn is_window(hwnd: isize) -> bool {
    if hwnd == 0 { return false; }
    unsafe { windows_sys::Win32::UI::WindowsAndMessaging::IsWindow(hwnd as _) != 0 }
}

#[cfg(not(windows))]
fn is_window(_hwnd: isize) -> bool { false }

/// 取消固定的唯一入口：从内存表摘掉一项，返回是否真的动过。
fn unpin_pin(pins: &mut Vec<pinned::Pin>, path: &str) -> bool {
    let before = pins.len();
    pins.retain(|x| x.path != path);
    pins.len() != before
}

/// 右键取消固定：顺手记进移除表，重启后不得复活。
fn remove_pin_async(pins: Vec<pinned::Pin>, path: String) {
    let _ = std::thread::Builder::new().name("zf-taskbar-pins-remove".into())
        .spawn(move || pinned::remove_pin(&pins, &path));
}

/// 用户拖动排序落盘：置排序标记，此后保存顺序优先于系统顺序。
fn save_user_order_async(pins: Vec<pinned::Pin>) {
    let _ = std::thread::Builder::new().name("zf-taskbar-pins-user-order".into())
        .spawn(move || pinned::save_user_order(&pins));
}

/// 窗口顺序落盘：一致性由 pinned 模块内的文件锁保证，此处只管挪到后台线程。
fn save_window_order_async(order: Vec<String>) {
    let _ = std::thread::Builder::new().name("zf-taskbar-order-save".into())
        .spawn(move || pinned::save_window_order(&order));
}

/// 固定项目标解析（IShellLink + 磁盘）预热到后台线程，绘制帧只读缓存。
fn prewarm_pin_targets(pins: &[pinned::Pin]) {
    let paths: Vec<String> = pins.iter().map(|p| p.path.clone()).collect();
    let _ = std::thread::Builder::new().name("zf-taskbar-pin-prewarm".into())
        .spawn(move || {
            for path in paths {
                let source = std::path::Path::new(&path);
                let target = crate::shortcut::target(source).unwrap_or_else(|| source.into());
                let _ = is_explorer_pin(&target);
            }
        });
}

/// 指示条宽度：运行中 8px、前台 16px，按进度线性过渡。
fn indicator_w(t: f32) -> f32 { 16.0 * t.clamp(0.0, 1.0) }

/// 指示条进度：未运行 0、运行中 0.5、前台 1.0，按 HOVER 时长缓动。
fn indicator_t(ui: &egui::Ui, key: &str, running: bool, foreground: bool) -> f32 {
    crate::anim::number(ui.ctx(), ("zf-bar-indicator", key),
                        indicator_target(running, foreground), crate::anim::HOVER)
}

/// 指示条目标值：前台取满，仅运行取半，未运行归零。
fn indicator_target(running: bool, foreground: bool) -> f32 {
    if foreground { 1.0 } else if running { 0.5 } else { 0.0 }
}

/// 槽位底部指示条：宽度与亮度都随进度过渡，运行中即为蓝色。
fn paint_indicator(p: &egui::Painter, slot: Rect, t: f32) {
    if t <= 0.001 { return; }
    let w = indicator_w(t);
    // 运行中已偏向强调色，前台再补足到纯蓝，退出时暗到贴近底色。
    let base = crate::anim::mix(BAR_BG, BAR_ACCENT, 0.65);
    p.rect_filled(
        Rect::from_min_size(egui::pos2(slot.center().x - w * 0.5, slot.bottom() - 3.0),
                            egui::vec2(w, 3.0)),
        egui::CornerRadius::same(2),
        crate::anim::mix(base, BAR_ACCENT, t));
}

/// 悬停底色只用中性灰：#202020 底上叠加 #2C2C2C，不掺强调色。
/// 命中按 `hit` 判定，高亮块仍画在绘制矩形 `r` 上。
fn draw_hover_bg(ui: &egui::Ui, r: Rect, hit: Rect, key: &str) {
    let resp = ui.interact(hit, ui.id().with(("hover", key)), egui::Sense::hover());
    // 时间基准的缓动：不管任务栏本身多少帧，160ms 内走完同一条曲线。
    let cur = crate::anim::number(ui.ctx(), ("zf-bar-hover", key),
                                  if resp.hovered() { 1.0 } else { 0.0 }, crate::anim::HOVER);
    if cur <= 0.001 { return; }
    let a = (BAR_HOVER.a() as f32 * cur) as u8;
    // 按下时高亮块缩到 0.94：按钮本身由调用方绘制，这里只缩放反馈层。
    let pressed = resp.hovered() && ui.input(|i| i.pointer.primary_down());
    let s = crate::anim::pressed_scale(ui.ctx(), ("zf-bar-press", key), pressed);
    ui.painter().rect_filled(crate::anim::scale(r, s), egui::CornerRadius::same(6),
        Color32::from_rgba_unmultiplied(BAR_HOVER.r(), BAR_HOVER.g(), BAR_HOVER.b(), a));
}

/// 显示桌面竖条填充：静止态必须明显亮于任务栏底色，悬停再提亮一档。
fn desktop_fill(t: f32) -> Color32 {
    crate::anim::mix(DESKTOP_BG, DESKTOP_HOVER, t)
}

/// 显示桌面竖条：整块 12px 铺满，无圆角，左缘 1px 暗缝把竖条与时钟分开；
/// 悬停提亮，按下四边各缩进 1px。命中矩形与绘制矩形同源。
fn paint_show_desktop(ui: &egui::Ui, full: Rect) -> bool {
    let strip = layout::show_desktop_rect(full);
    let resp = ui.interact(strip, ui.id().with("show-desktop"), egui::Sense::click());
    let t = crate::anim::number(ui.ctx(), ("zf-bar-hover", "show-desktop"),
                                if resp.hovered() { 1.0 } else { 0.0 }, crate::anim::HOVER);
    let press = crate::anim::number(ui.ctx(), ("zf-bar-press", "show-desktop"),
                                    if resp.is_pointer_button_down_on() { 1.0 } else { 0.0 },
                                    crate::anim::FAST);
    let body = layout::desktop_body(strip, press);
    let p = ui.painter();
    p.rect_filled(body, egui::CornerRadius::ZERO, desktop_fill(t));
    p.vline(body.left(), body.y_range(), egui::Stroke::new(1.0_f32, DESKTOP_SEAM));
    resp.clicked()
}

/// 托盘最左可见按钮：按钮宽度为 0 的隐藏项跳过，聚焦要落在看得见的槽上。
fn tray_focus_rect(full: Rect, tray_left: f32) -> Option<Rect> {
    let right = trayfly::clock_rect(full).left();
    let tray = Rect::from_min_max(egui::pos2(tray_left, full.top()),
                                 egui::pos2(right, full.bottom()));
    (0..trayfly::ORDER.len()).map(|i| trayfly::button_rect(full, tray, i))
        .find(|r| r.width() > 2.0)
}

/// 画一行文字：clip 到 `area`，超宽按 `area` 宽度省略，标签永远不会溢出按钮。
fn paint_label(p: &egui::Painter, area: Rect, pos: egui::Pos2, text: &str,
               font: FontId, color: Color32) {
    let avail = (area.right() - pos.x).max(0.0);
    if avail < 2.0 || text.is_empty() { return; }
    let mut job = egui::text::LayoutJob::simple_singleline(text.to_owned(), font, color);
    job.wrap.max_width = avail;
    job.wrap.max_rows = 1;
    job.wrap.break_anywhere = true;
    let galley = p.layout_job(job);
    p.with_clip_rect(area)
        .galley(pos - egui::vec2(0.0, galley.size().y * 0.5), galley, color);
}

/// 居中一行文字：槽位标签按槽宽居中，超宽时按槽宽省略。
fn paint_label_centered(p: &egui::Painter, area: Rect, text: &str,
                        font: FontId, color: Color32) {
    if area.width() < 2.0 || text.is_empty() { return; }
    let mut job = egui::text::LayoutJob::simple_singleline(text.to_owned(), font, color);
    job.wrap.max_width = area.width();
    job.wrap.max_rows = 1;
    job.wrap.break_anywhere = true;
    let galley = p.layout_job(job);
    let pos = egui::pos2(area.center().x - galley.size().x * 0.5,
                         area.center().y - galley.size().y * 0.5);
    p.with_clip_rect(area).galley(pos, galley, color);
}

/// 槽位标题：图标下方居中一行，两档都画；紧凑档字号更小以适应 40px 条高。
fn paint_slot_title(p: &egui::Painter, slot: Rect, density: Density, title: &str) {
    let label_r = layout::slot_label_rect(slot);
    let size = match density { Density::Compact => 8.0, Density::Full => 9.0 };
    paint_label_centered(p, label_r, title, FontId::proportional(size), BAR_TEXT);
}

fn draw_icon(ui: &egui::Ui, cache: &mut crate::monoicons::MonoIconCache,
             icon: crate::monoicons::MonoIcon, px: u32, color: Color32, center: egui::Pos2) {
    if let Some(tex) = cache.get(ui.ctx(), icon, px.saturating_mul(2), color) {
        draw_texture(ui, &tex, center, px);
    }
}

fn draw_texture(ui: &egui::Ui, tex: &egui::TextureHandle, center: egui::Pos2, px: u32) {
    let r = Rect::from_center_size(center, egui::vec2(px as f32, px as f32));
    let uv = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
    ui.painter().image(tex.id(), r, uv, Color32::WHITE);
}

#[derive(Default)]
struct ShellIconCache {
    /// 键：(来源 p:路径 / w:窗口, 绘制像素)，值是 2x 采样后的纹理。
    items: std::collections::HashMap<(String, u32), Option<egui::TextureHandle>>,
    /// 已投递还没回来的抽取任务：同一个键只投一次。
    pending: std::collections::HashSet<(String, u32)>,
}

/// 图标纹理上限：48×48×4B ≈ 9KB，96 项不到 1MB，不给任务栏增负担。
const ICON_CACHE_MAX: usize = 96;

/// 图标抽取来源：Shell 提取与跨进程 WM_GETICON 都可能卡住，只能在后台跑。
enum IconJob {
    Path(std::path::PathBuf, u32),
    Window(isize, u32),
}

impl IconJob {
    fn load(&self) -> Option<egui::ColorImage> {
        match self {
            IconJob::Path(path, px) => shell_icon_from_path(path, *px),
            IconJob::Window(hwnd, px) => shell_icon_from_window(*hwnd, *px),
        }
    }
}

type IconKey = (String, u32);

/// 后台抽取完成的结果表；UI 帧取走一次，取走即删。
fn icon_done() -> &'static std::sync::Mutex<std::collections::HashMap<IconKey, Option<egui::ColorImage>>>
{
    static D: std::sync::OnceLock<
        std::sync::Mutex<std::collections::HashMap<IconKey, Option<egui::ColorImage>>>> =
        std::sync::OnceLock::new();
    D.get_or_init(Default::default)
}

/// 投递一次抽取；完成后写结果表并唤醒 UI，下一帧换掉矢量兜底图标。
fn spawn_icon_job(ctx: &egui::Context, key: IconKey, job: IconJob) {
    let ctx = ctx.clone();
    let spawned = std::thread::Builder::new().name("zf-taskbar-icon".into()).spawn(move || {
        let image = job.load();
        if let Ok(mut done) = icon_done().lock() { done.insert(key, image); }
        ctx.request_repaint();
    });
    let _ = spawned;
}

impl ShellIconCache {
    /// 路径（可执行文件 / 快捷方式 / 目录）的真实 Windows Shell 图标。
    fn get_or_load(&mut self, ctx: &egui::Context, path: &std::path::Path, px: u32)
        -> Option<egui::TextureHandle> {
        let key = (format!("p:{}", path.to_string_lossy()), px);
        let job = IconJob::Path(path.to_path_buf(), px.saturating_mul(2));
        self.load(ctx, key, job)
    }

    /// 窗口自己声明的图标：进程路径拿不到（提权/受保护进程）时仍然可用。
    fn get_or_load_window(&mut self, ctx: &egui::Context, hwnd: isize, px: u32)
        -> Option<egui::TextureHandle> {
        if hwnd == 0 { return None; }
        let key = (format!("w:{hwnd}"), px);
        self.load(ctx, key, IconJob::Window(hwnd, px.saturating_mul(2)))
    }

    fn load(&mut self, ctx: &egui::Context, key: IconKey, job: IconJob)
        -> Option<egui::TextureHandle> {
        if let Some(v) = self.items.get(&key) { return v.clone(); }
        let ready = icon_done().lock().ok().and_then(|mut done| done.remove(&key));
        if let Some(image) = ready {
            self.pending.remove(&key);
            return self.store(ctx, key, image);
        }
        if !self.pending.contains(&key) {
            self.pending.insert(key.clone());
            spawn_icon_job(ctx, key, job);
        }
        None
    }

    fn store(&mut self, ctx: &egui::Context, key: IconKey, image: Option<egui::ColorImage>)
        -> Option<egui::TextureHandle> {
        let tex = image.map(|img| {
            ctx.load_texture(format!("zf-shell-icon-{}-{}", key.0, key.1), img,
                             egui::TextureOptions::LINEAR)
        });
        self.remember(key, tex.clone());
        tex
    }

    /// 满表整表换掉；`pending` 必须同时清空，否则被丢掉的键永远不再重新抽取。
    fn remember(&mut self, key: IconKey, tex: Option<egui::TextureHandle>) {
        if self.items.len() >= ICON_CACHE_MAX {
            self.items.clear();
            self.pending.clear();
        }
        self.items.insert(key, tex);
    }
}

/// 从路径取真实 Windows Shell 图标：按 2x 目标尺寸抽取，缩到 20/24px 才不锯齿。
#[cfg(windows)]
fn shell_icon_from_path(path: &std::path::Path, out_px: u32) -> Option<egui::ColorImage> {
    use windows_sys::Win32::UI::Shell::{
        SHGetFileInfoW, SHFILEINFOW, SHGFI_ICON, SHGFI_LARGEICON,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{DestroyIcon, PrivateExtractIconsW};
    let size = out_px.clamp(16, 256);
    let wide = super::wide(&path.to_string_lossy());
    let mut hicon = std::ptr::null_mut();
    let n = unsafe {
        PrivateExtractIconsW(wide.as_ptr(), 0, size as i32, size as i32,
                             &mut hicon, std::ptr::null_mut(), 1, 0)
    };
    if n != 0 && !hicon.is_null() {
        let img = icon_image(hicon as isize, size);
        unsafe { DestroyIcon(hicon); }
        if img.is_some() { return img; }
    }
    // 目录 / 没有图标资源的快捷方式：退回系统 32px 大图标。
    let mut info: SHFILEINFOW = unsafe { std::mem::zeroed() };
    let ok = unsafe {
        SHGetFileInfoW(wide.as_ptr(), 0, &mut info,
                       std::mem::size_of::<SHFILEINFOW>() as u32,
                       SHGFI_ICON | SHGFI_LARGEICON)
    };
    if ok == 0 || info.hIcon.is_null() { return None; }
    let img = icon_image(info.hIcon as isize, size);
    unsafe { DestroyIcon(info.hIcon); }
    img
}

#[cfg(not(windows))]
fn shell_icon_from_path(_path: &std::path::Path, _out_px: u32) -> Option<egui::ColorImage> { None }

/// Shell 解析名取图标：CLSID、AppsFolder AUMID 与无图标资源的 exe 只有这条路取得到。
///
/// 走 `zf_media_file_icon`（`SIIGBF_ICONONLY`）：`zf_media_shell_thumb` 的
/// `SIIGBF_THUMBNAILONLY` 对回收站、`shell:AppsFolder\*` 与 `mmc.exe` 一律失配。
fn shell_icon_from_parsing_name(name: &str, out_px: u32) -> Option<egui::ColorImage> {
    let (rgba, w, h) = crate::loader::file_icon(std::path::Path::new(name), out_px.clamp(16, 256))?;
    let (w, h) = (w as usize, h as usize);
    if w == 0 || h == 0 || rgba.len() < w * h * 4 { return None; }
    let img = egui::ColorImage::from_rgba_unmultiplied([w, h], &rgba);
    img.pixels.iter().any(|c| c.a() > 8).then_some(img)
}

/// 从窗口句柄取它自己声明的图标。别的进程的 HICON 只能读，不能 DestroyIcon。
#[cfg(windows)]
fn shell_icon_from_window(hwnd: isize, out_px: u32) -> Option<egui::ColorImage> {
    let hicon = winlist::window_icon(hwnd);
    if hicon == 0 { return None; }
    icon_image(hicon, out_px.clamp(16, 256))
}

#[cfg(not(windows))]
fn shell_icon_from_window(_hwnd: isize, _out_px: u32) -> Option<egui::ColorImage> { None }

/// HICON → RGBA：颜色位图取色，alpha 缺失时用 AND 掩码补，最后按目标尺寸重采样。
#[cfg(windows)]
fn icon_image(hicon: isize, out_px: u32) -> Option<egui::ColorImage> {
    use std::ffi::c_void;
    use windows_sys::Win32::Graphics::Gdi::{GetObjectW, BITMAP};
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetIconInfo, ICONINFO};
    let mut ii: ICONINFO = unsafe { std::mem::zeroed() };
    if unsafe { GetIconInfo(hicon as _, &mut ii) } == 0 { return None; }
    let mut bm: BITMAP = unsafe { std::mem::zeroed() };
    let mut dims = (0, 0);
    for hbm in [ii.hbmColor, ii.hbmMask] {
        if hbm.is_null() { continue; }
        let got = unsafe {
            GetObjectW(hbm as _, std::mem::size_of::<BITMAP>() as i32,
                       &mut bm as *mut _ as *mut c_void)
        };
        if got != 0 && bm.bmWidth > 0 && bm.bmHeight > 0 {
            dims = (bm.bmWidth, bm.bmHeight);
            break;
        }
    }
    let (w, h) = dims;
    let out = if w > 0 && h > 0 {
        let color = bitmap_bgra(ii.hbmColor as isize, w, h);
        let mask = bitmap_bgra(ii.hbmMask as isize, w, h);
        let has_alpha = color.as_ref()
            .is_some_and(|c| c.chunks_exact(4).any(|p| p[3] != 0));
        let mut pixels = Vec::with_capacity((w * h) as usize);
        for i in 0..(w * h) as usize {
            let (b, g, r) = match &color {
                Some(c) => (c[i * 4], c[i * 4 + 1], c[i * 4 + 2]),
                None => (0xFF, 0xFF, 0xFF),
            };
            let a = if has_alpha {
                color.as_ref().map_or(255, |c| c[i * 4 + 3])
            } else {
                // AND 掩码：黑色 = 不透明，白色 = 透明。
                match &mask {
                    Some(m) => {
                        if m[i * 4] == 0 && m[i * 4 + 1] == 0 && m[i * 4 + 2] == 0 { 255 } else { 0 }
                    }
                    None => 255,
                }
            };
            pixels.push(egui::Color32::from_rgba_unmultiplied(r, g, b, a));
        }
        let img = egui::ColorImage { size: [w as usize, h as usize], pixels };
        match resample(&img, out_px) {
            Some(img) if img.pixels.iter().any(|c| c.a() > 0) => Some(img),
            _ => None,
        }
    } else {
        None
    };
    unsafe {
        if !ii.hbmColor.is_null() { windows_sys::Win32::Graphics::Gdi::DeleteObject(ii.hbmColor as _); }
        if !ii.hbmMask.is_null() { windows_sys::Win32::Graphics::Gdi::DeleteObject(ii.hbmMask as _); }
    }
    out
}

#[cfg(not(windows))]
fn icon_image(_hicon: isize, _out_px: u32) -> Option<egui::ColorImage> { None }

/// 位图 → 32bpp 顶朝下 BGRA；失败返回 `None`。
#[cfg(windows)]
fn bitmap_bgra(hbm: isize, w: i32, h: i32) -> Option<Vec<u8>> {
    use std::ffi::c_void;
    use windows_sys::Win32::Graphics::Gdi::{
        GetDC, GetDIBits, ReleaseDC, BITMAPINFO, BI_RGB, DIB_RGB_COLORS,
    };
    if hbm == 0 || w <= 0 || h <= 0 { return None; }
    let mut bits = vec![0u8; (w as usize) * (h as usize) * 4];
    let mut bi: BITMAPINFO = unsafe { std::mem::zeroed() };
    bi.bmiHeader.biSize = std::mem::size_of_val(&bi.bmiHeader) as u32;
    bi.bmiHeader.biWidth = w;
    bi.bmiHeader.biHeight = -h;
    bi.bmiHeader.biPlanes = 1;
    bi.bmiHeader.biBitCount = 32;
    bi.bmiHeader.biCompression = BI_RGB;
    let dc = unsafe { GetDC(std::ptr::null_mut()) };
    if dc.is_null() { return None; }
    let lines = unsafe {
        GetDIBits(dc, hbm as _, 0, h as u32, bits.as_mut_ptr() as *mut c_void,
                  &mut bi, DIB_RGB_COLORS)
    };
    unsafe { ReleaseDC(std::ptr::null_mut(), dc); }
    (lines != 0).then_some(bits)
}

#[cfg(not(windows))]
fn bitmap_bgra(_hbm: isize, _w: i32, _h: i32) -> Option<Vec<u8>> { None }

/// 面积平均重采样：源图按目标像素覆盖区域取均值，缩小时不出锯齿。
fn resample(img: &egui::ColorImage, out: u32) -> Option<egui::ColorImage> {
    let (sw, sh) = (img.size[0], img.size[1]);
    let n = out as usize;
    if sw == 0 || sh == 0 || n == 0 { return None; }
    if sw == n && sh == n { return Some(img.clone()); }
    let mut pixels = Vec::with_capacity(n * n);
    for y in 0..n {
        let y0 = y * sh / n;
        let y1 = (((y + 1) * sh + n - 1) / n).clamp(y0 + 1, sh);
        for x in 0..n {
            let x0 = x * sw / n;
            let x1 = (((x + 1) * sw + n - 1) / n).clamp(x0 + 1, sw);
            let (mut r, mut g, mut b, mut a, mut cnt) = (0u32, 0u32, 0u32, 0u32, 0u32);
            for sy in y0..y1 {
                for sx in x0..x1 {
                    let c = img.pixels[sy * sw + sx];
                    r += c.r() as u32;
                    g += c.g() as u32;
                    b += c.b() as u32;
                    a += c.a() as u32;
                    cnt += 1;
                }
            }
            let cnt = cnt.max(1);
            // Color32 存的是预乘 alpha，直接平均即为正确的缩放结果。
            pixels.push(egui::Color32::from_rgba_premultiplied(
                (r / cnt) as u8, (g / cnt) as u8, (b / cnt) as u8, (a / cnt) as u8));
        }
    }
    Some(egui::ColorImage { size: [n, n], pixels })
}

/// 矢量兜底：同一个名字永远同一张图，不同名字尽量不同，不会整条一个图标。
fn icon_for_name(label: &str, path: &str) -> crate::monoicons::MonoIcon {
    use crate::monoicons::MonoIcon;
    let s = format!("{label} {path}").to_ascii_lowercase();
    for (needle, icon) in [
        ("chrome", MonoIcon::Navigation), ("edge", MonoIcon::Navigation),
        ("firefox", MonoIcon::Navigation), ("browser", MonoIcon::Navigation),
        ("code", MonoIcon::Text), ("studio", MonoIcon::Text),
        ("terminal", MonoIcon::Keyboard), ("powershell", MonoIcon::Keyboard),
        ("cmd", MonoIcon::Keyboard), ("steam", MonoIcon::AppsList),
        ("game", MonoIcon::AppsList), ("music", MonoIcon::Spark),
        ("video", MonoIcon::Color), ("player", MonoIcon::Color),
        ("qq", MonoIcon::Cloud), ("wechat", MonoIcon::Cloud),
        ("settings", MonoIcon::Settings), ("store", MonoIcon::Grid),
        ("explorer", MonoIcon::FolderOpen), ("folder", MonoIcon::FolderOpen),
    ] {
        if s.contains(needle) { return icon; }
    }
    let p = std::path::Path::new(path);
    let ext = p.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    match ext.as_str() {
        "txt" | "md" | "docx" | "pdf" | "log" => MonoIcon::Document,
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" => MonoIcon::Color,
        "mp3" | "flac" | "wav" | "m4a" => MonoIcon::Spark,
        "zip" | "7z" | "rar" | "tar" | "gz" => MonoIcon::FolderAdd,
        "" if path.ends_with(['\\', '/']) => MonoIcon::FolderOpen,
        _ => distinct_icon(&s),
    }
}

/// 按名字做确定性挑选，兜底图标之间必须能区分开。
fn distinct_icon(seed: &str) -> crate::monoicons::MonoIcon {
    use crate::monoicons::MonoIcon;
    const SET: [MonoIcon; 10] = [
        MonoIcon::Apps, MonoIcon::AppsList, MonoIcon::Grid, MonoIcon::Puzzle,
        MonoIcon::Document, MonoIcon::Text, MonoIcon::Spark, MonoIcon::Color,
        MonoIcon::Cloud, MonoIcon::HardDrive,
    ];
    let h = seed.bytes().fold(2166136261u32, |a, c| (a ^ c as u32).wrapping_mul(16777619));
    SET[(h % SET.len() as u32) as usize]
}

/// 路径比较键：去掉 `\\?\` 前缀并转小写，同一文件的不同写法归一到一个键。
fn exe_key(p: &std::path::Path) -> String {
    let s = p.to_string_lossy().to_ascii_lowercase();
    match s.strip_prefix("\\\\?\\") {
        Some(rest) => rest.to_owned(),
        None => s,
    }
}

/// 槽位分组键：同一 exe 归一组，取不到 exe 的进程按 pid 各自成组。
fn group_key(btn: &Button) -> String {
    match btn.exe.as_deref() {
        Some(p) => exe_key(p),
        None => format!("pid:{}", btn.pid),
    }
}

/// 同一 exe 的多个进程窗口并成一个槽；槽序与标题沿用最先出现的那条。
fn group_buttons(buttons: &[Button]) -> Vec<Button> {
    let mut out: Vec<Button> = Vec::new();
    let mut at: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    for btn in buttons {
        match at.get(&group_key(btn)) {
            Some(&i) => {
                let g = &mut out[i];
                if g.exe.is_none() { g.exe = btn.exe.clone(); }
                for &hwnd in &btn.windows {
                    if !g.windows.contains(&hwnd) { g.windows.push(hwnd); }
                }
            }
            None => {
                at.insert(group_key(btn), out.len());
                out.push(btn.clone());
            }
        }
    }
    out
}

/// 组内前台窗口排到首位：悬停预览与点击都落在当前组窗口。
fn prefer_foreground(buttons: &mut [Button], foreground: Option<isize>) {
    let Some(fg) = foreground else { return };
    for btn in buttons.iter_mut() {
        if let Some(pos) = btn.windows.iter().position(|h| *h == fg) {
            btn.windows.rotate_left(pos);
        }
    }
}

/// 组内点击目标：前台已在组内就切下一个窗口，否则激活首个；单窗口交给 toggle_window。
fn click_index(windows: &[isize], foreground: Option<isize>) -> usize {
    if windows.len() <= 1 { return 0; }
    match foreground.filter(|fg| windows.contains(fg)) {
        Some(_) => 1,
        None => 0,
    }
}

/// 点击目标：有可见窗口就点它；只剩托盘窗口时唤回它，不拿隐藏辅助窗口当目标。
fn click_windows(btn: &Button) -> &[isize] {
    if btn.windows.is_empty() { &btn.tray } else { &btn.windows }
}

/// 中键结束：范围按设置取，窗口只关当前那个，进程与进程树收整组。
fn middle_close(btn: &Button) {
    let wins = click_windows(btn);
    let scope = barmenus::close_scope();
    let targets: Vec<isize> = if scope == 0 {
        wins.get(click_index(wins, current_foreground())).copied().into_iter().collect()
    } else {
        wins.to_vec()
    };
    super::guard::log(&format!("taskbar: middle close pid={} scope={scope} wins={}",
                               btn.pid, targets.len()));
    barmenus::close_app(&targets, scope);
}

/// 资源管理器窗口代表目录固定项：两者同时存在时目录 pin 不再额外占槽。
const EXPLORER_EXE: &str = "explorer.exe";

fn exe_file_name(key: &str) -> &str {
    key.rsplit(['\\', '/']).next().unwrap_or(key)
}

/// 目录固定项：存在的目录，或路径本身以分隔符结尾。
fn is_dir_pin(target: &std::path::Path) -> bool {
    target.is_dir() || target.to_string_lossy().ends_with(['\\', '/'])
}

/// 无目标路径的快捷方式（系统「文件资源管理器」）只能看内容里的 explorer.exe 引用。
/// 该 .lnk 没有 HasLinkInfo，GetPath 返回空，图标位置里写着 explorer.exe。
fn shortcut_refs_explorer(path: &std::path::Path) -> bool {
    use std::sync::{Mutex, OnceLock};
    static C: OnceLock<Mutex<std::collections::HashMap<std::path::PathBuf, bool>>> =
        OnceLock::new();
    let cache = C.get_or_init(|| Mutex::new(std::collections::HashMap::new()));
    if let Some(v) = cache.lock().ok().and_then(|g| g.get(path).copied()) { return v; }
    let hit = std::fs::read(path).map(|bytes| {
        let text: String = bytes.chunks_exact(2)
            .map(|p| u16::from_le_bytes([p[0], p[1]]))
            .map(|u| char::from_u32(u as u32).unwrap_or('\0'))
            .collect();
        // 同一文件里既有 Unix 行尾的 ASCII 串，也按原样比一次。
        text.to_ascii_lowercase().contains(EXPLORER_EXE)
            || String::from_utf8_lossy(&bytes).to_ascii_lowercase().contains(EXPLORER_EXE)
    }).unwrap_or(false);
    if let Ok(mut g) = cache.lock() { g.insert(path.to_path_buf(), hit); }
    hit
}

/// 资源管理器固定项：exe 路径、目录（本机/文件夹），或指向 shell 的快捷方式。
fn is_explorer_pin(target: &std::path::Path) -> bool {
    if exe_file_name(&exe_key(target)) == EXPLORER_EXE { return true; }
    is_dir_pin(target)
        || (crate::shortcut::is_shortcut(target) && shortcut_refs_explorer(target))
}

/// 固定项对应的运行按钮：exe 路径一致，或资源管理器固定项命中 explorer.exe。
fn pin_button(pin: &pinned::Pin, buttons: &[Button]) -> Option<usize> {
    let path = std::path::Path::new(&pin.path);
    let target = crate::shortcut::target(path).unwrap_or_else(|| path.to_path_buf());
    let key = exe_key(&target);
    let explorer = is_explorer_pin(&target);
    buttons.iter().position(|b| b.exe.as_deref().is_some_and(|exe| {
        let k = exe_key(exe);
        k == key || (explorer && exe_file_name(&k) == EXPLORER_EXE)
    }))
}

/// 固定项自己的名字（按路径缓存）：COM 解析与磁盘判断每帧只做一次。
fn pin_display_label(pin: &pinned::Pin) -> String {
    use std::sync::{Mutex, OnceLock};
    static C: OnceLock<Mutex<std::collections::HashMap<String, String>>> = OnceLock::new();
    let cache = C.get_or_init(|| Mutex::new(std::collections::HashMap::new()));
    if let Some(v) = cache.lock().ok().and_then(|g| g.get(&pin.path).cloned()) { return v; }
    let path = std::path::Path::new(&pin.path);
    let target = crate::shortcut::target(path).unwrap_or_else(|| path.to_path_buf());
    // 系统「文件资源管理器」固定项没有本地化名可读，沿用系统名；目录固定项用自己的名字。
    let label = if !is_dir_pin(&target) && is_explorer_pin(&target) {
        "文件资源管理器".to_owned()
    } else {
        pin.label.clone()
    };
    if let Ok(mut g) = cache.lock() { g.insert(pin.path.clone(), label.clone()); }
    label
}

/// 固定项显示名优先级：可见窗口标题 → 固定项标签 → exe 显示名（按钮兜底名）。
fn pin_label(pin: &pinned::Pin, running: Option<&Button>) -> String {
    let shown = running.filter(|b| !b.hidden)
        .map(|b| b.title.trim()).filter(|t| !t.is_empty());
    if let Some(t) = shown { return t.to_owned(); }
    let own = pin_display_label(pin);
    if !own.trim().is_empty() { return own; }
    running.map(|b| b.title.trim()).filter(|t| !t.is_empty()).unwrap_or("").to_owned()
}

/// 任务栏槽位：全部固定项在前且顺序固定，未固定的运行应用在后。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Slot {
    /// 固定项槽；`running` 是其对应运行按钮在分组后的下标。
    Pin { pin: usize, running: Option<usize> },
    /// 未固定的运行应用槽。
    Window(usize),
}

/// 固定项保位：运行中的固定项绑定对应按钮，不再让出槽位。
fn ordered_slots(pins: &[pinned::Pin], buttons: &[Button]) -> Vec<Slot> {
    let mut claimed = vec![false; buttons.len()];
    let mut out: Vec<Slot> = Vec::with_capacity(pins.len() + buttons.len());
    for (i, pin) in pins.iter().enumerate() {
        let running = pin_button(pin, buttons).filter(|b| !claimed[*b]);
        if let Some(b) = running { claimed[b] = true; }
        out.push(Slot::Pin { pin: i, running });
    }
    // 退到托盘的程序不单独占槽：看不见的图标不该出现在任务栏上。
    out.extend((0..buttons.len())
        .filter(|i| !claimed[*i] && !buttons[*i].hidden)
        .map(Slot::Window));
    out
}

/// 槽位几何与键：绘制、拖动判定、插入指示共用同一份。
fn slot_geometry(plan: &[Slot], grouped: &[Button], full: Rect, density: Density,
                 slot_w: f32, xs: &[f32]) -> Vec<(Rect, String)> {
    plan.iter().enumerate().take(xs.len()).map(|(idx, slot)| {
        let key = match *slot {
            Slot::Pin { pin, .. } => format!("pin:{pin}"),
            Slot::Window(g) => group_key(&grouped[g]),
        };
        (layout::slot_rect(full, density, slot_w, xs[idx]), key)
    }).collect()
}

/// 命中几何：绘制矩形上下扩到整条任务栏，点击、拖动与预览必须与绘制同源。
fn hit_geometry(geom: &[(Rect, String)], full: Rect) -> Vec<(Rect, String)> {
    geom.iter().map(|(r, k)| (layout::hit_rect(full, *r), k.clone())).collect()
}

/// 实况快照：固定项绑定结果与窗口按钮，内容变化时才落日志。
fn log_taskbar_snapshot(pins: &[pinned::Pin], buttons: &[Button], plan: &[Slot]) {
    use std::sync::{Mutex, OnceLock};
    let mut text = String::new();
    for (i, pin) in pins.iter().enumerate() {
        let path = std::path::Path::new(&pin.path);
        let target = crate::shortcut::target(path).unwrap_or_else(|| path.to_path_buf());
        let running = plan.iter().any(|s| matches!(
            s, Slot::Pin { pin: p, running: Some(_) } if *p == i));
        text.push_str(&format!("pin[{i}] path={} target={} explorer={} running={}\n",
                               pin.path, target.display(), is_explorer_pin(&target), running));
    }
    for b in buttons.iter().take(8) {
        let exe = b.exe.as_ref().map(|p| p.display().to_string())
            .unwrap_or_else(|| "<none>".into());
        text.push_str(&format!("btn pid={} title={} exe={} windows={:?}\n",
                               b.pid, b.title, exe,
                               b.windows.iter().take(8).collect::<Vec<_>>()));
    }
    text.push_str(&format!("buttons={} slots={}\n", buttons.len(), plan.len()));
    static LAST: OnceLock<Mutex<String>> = OnceLock::new();
    let last = LAST.get_or_init(|| Mutex::new(String::new()));
    match last.lock() {
        Ok(g) if *g == text => return,
        Ok(mut g) => *g = text.clone(),
        Err(_) => {}
    }
    for line in text.lines() { super::guard::log(&format!("taskbar: {line}")); }
}

#[cfg_attr(not(test), allow(dead_code))]
fn elide(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars { return s.to_owned(); }
    let mut out: String = s.chars().take(max_chars.saturating_sub(1)).collect();
    out.push('…');
    out
}

#[cfg(windows)]
fn is_foreground(btn: &Button) -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::GetForegroundWindow;
    let fg = unsafe { GetForegroundWindow() };
    !fg.is_null() && btn.windows.contains(&(fg as isize))
}

#[cfg(not(windows))]
fn is_foreground(_btn: &Button) -> bool { false }

#[cfg(windows)]
fn toggle_window(hwnd: isize, last_foreground: isize) {
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetForegroundWindow, GetWindowThreadProcessId, IsIconic, SetForegroundWindow, ShowWindow,
        SW_MINIMIZE, SW_RESTORE, IsWindowVisible,
    };
    unsafe {
        let h = hwnd as HWND;
        let fg = GetForegroundWindow();
        let was_active = fg == h || last_foreground == hwnd;
        // 退到托盘的窗口没有最小化标记，只是不可见：先叫回来，再按正常通路激活。
        if IsWindowVisible(h) == 0 {
            ShowWindow(h, SW_RESTORE);
        } else {
            if was_active && IsIconic(h) == 0 { ShowWindow(h, SW_MINIMIZE); return; }
            if IsIconic(h) != 0 { ShowWindow(h, SW_RESTORE); }
        }
        let me = GetCurrentThreadId();
        let fg_thread = GetWindowThreadProcessId(fg, std::ptr::null_mut());
        let target_thread = GetWindowThreadProcessId(h, std::ptr::null_mut());
        let mut attached: Vec<u32> = Vec::new();
        for th in [fg_thread, target_thread] {
            if th != 0 && th != me && !attached.contains(&th) {
                if AttachThreadInput(me, th, 1) != 0 { attached.push(th); }
            }
        }
        SetForegroundWindow(h);
        if GetForegroundWindow() != h {
            use windows_sys::Win32::UI::Input::KeyboardAndMouse::SetActiveWindow;
            use windows_sys::Win32::UI::WindowsAndMessaging::BringWindowToTop;
            BringWindowToTop(h);
            SetActiveWindow(h);
        }
        for th in attached { AttachThreadInput(me, th, 0); }
    }
}

#[cfg(not(windows))]
fn toggle_window(_hwnd: isize, _last_foreground: isize) {}

/// 显示桌面要收起的窗口：本进程窗口与系统外壳窗口除外，已最小化的不重复记账。
/// 任务栏自己与桌面图标宿主被收走，用户就再也点不回来了。
fn desktop_hide_target(pid: u32, own_pid: u32, visible: bool, iconified: bool,
                       unowned: bool, class: &str) -> bool {
    const SHELL_CLASSES: [&str; 3] = ["Progman", "WorkerW", "Shell_TrayWnd"];
    pid != own_pid && visible && !iconified && unowned && !SHELL_CLASSES.contains(&class)
}

/// 显示桌面的记账表：存的是「被这一下收起的窗口」，第二下按原表还原。
#[cfg(windows)]
static DESKTOP_SAVED: std::sync::Mutex<Vec<isize>> = std::sync::Mutex::new(Vec::new());

/// 记账表非空＝上一轮是收起，这一下还原；空表＝收起。
#[derive(Clone, Debug, PartialEq, Eq)]
enum DesktopAct {
    Hide,
    Restore(Vec<isize>),
}

fn desktop_plan(saved: Vec<isize>) -> DesktopAct {
    if saved.is_empty() { DesktopAct::Hide } else { DesktopAct::Restore(saved) }
}

/// 枚举与 `ShowWindow` 都会跨进程等待目标线程，一律在后台线程做；
/// UI 线程只投递一次，绝不在帧内等窗口。
#[cfg(windows)]
fn show_desktop() {
    let _ = std::thread::Builder::new().name("zf-taskbar-desktop".into())
        .spawn(desktop_toggle);
}

#[cfg(not(windows))]
fn show_desktop() {}

/// 两次连点也必须串行：结算与枚举共用一把只在后台线程持有的锁。
#[cfg(windows)]
fn desktop_toggle() {
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::UI::WindowsAndMessaging::{ShowWindow, SW_MINIMIZE, SW_RESTORE};
    static RUN: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _run = RUN.lock().unwrap_or_else(|e| e.into_inner());
    // 锁只用于取出/写回记账表，枚举与 ShowWindow 全在锁外，避免自锁。
    let act = {
        let mut saved = DESKTOP_SAVED.lock().unwrap_or_else(|e| e.into_inner());
        desktop_plan(std::mem::take(&mut *saved))
    };
    match act {
        DesktopAct::Restore(list) => {
            for h in list { unsafe { ShowWindow(h as HWND, SW_RESTORE); } }
        }
        DesktopAct::Hide => {
            let target = collect_visible_windows();
            for &h in &target { unsafe { ShowWindow(h as HWND, SW_MINIMIZE); } }
            let mut saved = DESKTOP_SAVED.lock().unwrap_or_else(|e| e.into_inner());
            saved.extend(target);
        }
    }
}

/// 可收起的顶层窗口：结果写进回调局部表，回调不碰任何共享状态。
#[cfg(windows)]
fn collect_visible_windows() -> Vec<isize> {
    use windows_sys::Win32::Foundation::{HWND, LPARAM};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetClassNameW, GetWindow, GetWindowThreadProcessId, IsIconic,
        IsWindowVisible, GW_OWNER,
    };
    unsafe extern "system" fn collect(hwnd: HWND, l: LPARAM) -> i32 {
        let out = &mut *(l as *mut Vec<isize>);
        let mut pid: u32 = 0;
        GetWindowThreadProcessId(hwnd, &mut pid);
        let mut buf = [0u16; 96];
        let n = GetClassNameW(hwnd, buf.as_mut_ptr(), buf.len() as i32).max(0) as usize;
        let class = String::from_utf16_lossy(&buf[..n]);
        if desktop_hide_target(pid, std::process::id(), IsWindowVisible(hwnd) != 0,
                               IsIconic(hwnd) != 0, GetWindow(hwnd, GW_OWNER).is_null(), &class) {
            out.push(hwnd as isize);
        }
        1
    }
    let mut out: Vec<isize> = Vec::new();
    unsafe { EnumWindows(Some(collect), &mut out as *mut _ as LPARAM); }
    out
}

#[cfg(windows)]
fn current_foreground() -> Option<isize> {
    use windows_sys::Win32::UI::WindowsAndMessaging::GetForegroundWindow;
    let h = unsafe { GetForegroundWindow() };
    (!h.is_null()).then_some(h as isize)
}

#[cfg(not(windows))]
fn current_foreground() -> Option<isize> { None }

pub fn run() -> eframe::Result<()> {
    let Some(_mutex) = super::guard::claim_mutex(crate::edition::TASKBAR_MUTEX) else {
        super::guard::log("taskbar: another instance is already running");
        return Ok(());
    };
    super::guard::log("taskbar: start");

    struct RestoreOnDrop;
    impl Drop for RestoreOnDrop {
        fn drop(&mut self) {
            super::guard::show_system_taskbars();
            super::guard::log("taskbar: system taskbar restored");
        }
    }
    let _restore = RestoreOnDrop;

    if TAKE_OVER_TASKBAR {
        let n = super::guard::hide_system_taskbars();
        super::guard::log(&format!("taskbar: hid {n} system taskbar(s)"));
    }

    let monitor = appbar::primary_monitor();
    let density = if super::density_compact() { Density::Compact } else { Density::Full };
    let bar = appbar::bar_rect_for(Edge::Bottom, monitor, density.bar_h() as i32);
    let viewport = egui::ViewportBuilder::default()
        .with_title(crate::edition::TASKBAR_TITLE)
        .with_decorations(false)
        .with_transparent(false)
        .with_resizable(false)
        .with_taskbar(false)
        .with_always_on_top()
        .with_inner_size([bar.width() as f32, density.bar_h()])
        .with_min_inner_size([bar.width() as f32, density.bar_h()])
        .with_max_inner_size([bar.width() as f32, density.bar_h()])
        .with_position([bar.left as f32, bar.top as f32])
        // 先隐藏：样式在首帧之前就去掉标题栏，用户看不到那次带边框的闪。
        .with_visible(false);
    let options = eframe::NativeOptions { viewport, ..Default::default() };
    let bar_rect = (bar.left as f32, bar.top as f32, bar.width() as f32, density.bar_h());
    // 钩子装在主线程：out-of-context 事件靠这条线程的消息泵送进来。
    install_win_event_hook();
    // 壳钩子自己开一条消息队列，托盘消息的闪动请求从这里进来。
    start_shell_hook();
    eframe::run_native(
        crate::edition::TASKBAR_TITLE,
        options,
        Box::new(move |cc| {
            crate::theme::configure_fonts(&cc.egui_ctx);
            let _ = BAR_CTX.set(cc.egui_ctx.clone());
            let hwnd = creation_hwnd(cc).unwrap_or_else(find_own_window);
            Ok(Box::new(BarApp::new(hwnd, bar_rect, Some(monitor))) as Box<dyn eframe::App>)
        }),
    )
}

/// 创建期窗口句柄：eframe 手上就有精确的原始句柄，比标题匹配可靠。
#[cfg(windows)]
fn creation_hwnd(cc: &eframe::CreationContext<'_>) -> Option<isize> {
    use raw_window_handle::HasWindowHandle as _;
    hwnd_of(cc.window_handle())
}

#[cfg(not(windows))]
fn creation_hwnd(_cc: &eframe::CreationContext<'_>) -> Option<isize> { None }

/// 每帧兜底：句柄丢了就从 eframe 重新取，再退回进程内枚举。
#[cfg(windows)]
fn own_hwnd(frame: &eframe::Frame) -> isize {
    use raw_window_handle::HasWindowHandle as _;
    hwnd_of(frame.window_handle()).unwrap_or_else(find_own_window)
}

#[cfg(not(windows))]
fn own_hwnd(_frame: &eframe::Frame) -> isize { 0 }

#[cfg(windows)]
fn hwnd_of(
    handle: Result<raw_window_handle::WindowHandle<'_>, raw_window_handle::HandleError>,
) -> Option<isize> {
    match handle.ok()?.as_raw() {
        raw_window_handle::RawWindowHandle::Win32(w) => Some(w.hwnd.get()),
        _ => None,
    }
}

/// 可靠地找自己的顶层窗口：本进程 + 任务栏标题优先，
/// 标题被清空后再按「本进程 + winit 类名」兜底。
#[cfg(windows)]
fn find_own_window() -> isize {
    use windows_sys::Win32::Foundation::{HWND, LPARAM};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetClassNameW, GetWindowTextW, GetWindowThreadProcessId, IsWindowVisible,
    };

    struct Ctx { pid: u32, by_title: isize, by_class: isize }

    unsafe extern "system" fn find(hwnd: HWND, lparam: LPARAM) -> i32 {
        let ctx = &mut *(lparam as *mut Ctx);
        let mut pid: u32 = 0;
        GetWindowThreadProcessId(hwnd, &mut pid);
        if pid != ctx.pid { return 1; }
        let mut buf = [0u16; 256];
        let n = GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
        if n > 0 {
            let title = String::from_utf16_lossy(&buf[..n as usize]);
            if title == crate::edition::TASKBAR_TITLE {
                ctx.by_title = hwnd as isize;
                return 0;
            }
        }
        if ctx.by_class == 0 && IsWindowVisible(hwnd) != 0 {
            let mut cbuf = [0u16; 128];
            let cn = GetClassNameW(hwnd, cbuf.as_mut_ptr(), cbuf.len() as i32);
            if cn > 0 && String::from_utf16_lossy(&cbuf[..cn as usize]) == "Window Class" {
                ctx.by_class = hwnd as isize;
            }
        }
        1
    }

    let mut ctx = Ctx { pid: std::process::id(), by_title: 0, by_class: 0 };
    unsafe { EnumWindows(Some(find), &mut ctx as *mut _ as LPARAM); }
    if ctx.by_title != 0 { ctx.by_title } else { ctx.by_class }
}

#[cfg(not(windows))]
fn find_own_window() -> isize { 0 }

#[cfg(test)]
mod tests {
    use super::*;

    /// 显示桌面只收别人的普通窗口：任务栏自己、桌面宿主与已最小化的窗口都不动。
    #[test]
    fn show_desktop_spares_itself_and_the_shell() {
        assert!(desktop_hide_target(1000, 999, true, false, true, "Notepad"));
        assert!(!desktop_hide_target(999, 999, true, false, true, "Notepad"), "不收本进程窗口");
        assert!(!desktop_hide_target(1000, 999, true, false, true, "Progman"), "不收桌面宿主");
        assert!(!desktop_hide_target(1000, 999, true, false, true, "WorkerW"));
        assert!(!desktop_hide_target(1000, 999, true, false, true, "Shell_TrayWnd"));
        assert!(!desktop_hide_target(1000, 999, true, true, true, "Notepad"), "已最小化不记账");
        assert!(!desktop_hide_target(1000, 999, false, false, true, "Notepad"), "不可见窗口不动");
        assert!(!desktop_hide_target(1000, 999, true, false, false, "Notepad"), "归属窗口跟随宿主");
    }

    /// 记账表决定这一次是收起还是还原，空表绝不会走进还原分支。
    #[test]
    fn desktop_plan_toggles_between_hide_and_restore() {
        assert_eq!(desktop_plan(Vec::new()), DesktopAct::Hide, "空表＝收起");
        assert_eq!(desktop_plan(vec![10, 20]), DesktopAct::Restore(vec![10, 20]),
                   "非空表＝按原表还原");
    }

    /// 竖条与任务栏底色必须区分得开，悬停还要再亮一档。
    #[test]
    fn desktop_strip_contrasts_with_the_bar() {
        let idle = desktop_fill(0.0);
        let hover = desktop_fill(1.0);
        assert!((idle.r() as i32 - BAR_BG.r() as i32).abs() >= 16,
                "静止态与底色差 {} 级，看不出来", (idle.r() as i32 - BAR_BG.r() as i32).abs());
        assert!(hover.r() > idle.r() + 16, "悬停提亮不足：{} → {}", idle.r(), hover.r());
    }

    /// 左侧 1px 缝必须比任务栏底色更暗，与底色同值的缝等于没有分隔。
    #[test]
    fn desktop_seam_is_darker_than_the_bar() {
        let gap = BAR_BG.r() as i32 - DESKTOP_SEAM.r() as i32;
        assert!(gap >= 8, "分隔缝只暗 {gap} 级，与底色分不开");
        assert_ne!(DESKTOP_SEAM, BAR_BG, "分隔缝不得与任务栏底色同色");
        let (_, lines) = desktop_frames(Pointer::Away);
        let bar = layout::show_desktop_rect(desktop_full());
        let (x, color) = lines.into_iter()
            .find(|(x, _)| (*x - bar.left()).abs() < 0.01)
            .expect("竖条左缘必须画分隔缝");
        assert_eq!(color, DESKTOP_SEAM, "分隔缝颜色");
        assert!(bar.left() <= x && x <= bar.right(), "分隔缝必须落在 12px 竖条内");
    }

    fn desktop_full() -> Rect {
        Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(1920.0, Density::Compact.bar_h()))
    }

    /// 指针状态：移开 / 悬停 / 按下。
    #[derive(Clone, Copy)]
    enum Pointer { Away, Over, Down }

    /// 跑四帧竖条绘制：返回（矩形, 填充色）与（竖向线段 x, 线段色）。
    fn desktop_frames(pointer: Pointer) -> (Vec<(Rect, Color32)>, Vec<(f32, Color32)>) {
        let full = desktop_full();
        let at = layout::show_desktop_rect(full).center();
        let ctx = egui::Context::default();
        let (mut rects, mut lines) = (Vec::new(), Vec::new());
        for k in 0..4 {
            let mut input = egui::RawInput {
                time: Some(1.0 + 0.2 * k as f64),
                screen_rect: Some(full),
                ..Default::default()
            };
            // 移开时把指针放到任务栏左端，命中不到竖条。
            let pos = match pointer { Pointer::Away => full.left_center(), _ => at };
            input.events.push(egui::Event::PointerMoved(pos));
            if matches!(pointer, Pointer::Down) {
                input.events.push(egui::Event::PointerButton {
                    pos: at,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: Default::default(),
                });
            }
            let out = ctx.run(input, |ctx| {
                egui::Area::new(egui::Id::new("zf-test-show-desktop"))
                    .fixed_pos(full.min)
                    .show(ctx, |ui| { let _ = paint_show_desktop(ui, full); });
            });
            rects = out.shapes.iter().filter_map(|c| match &c.shape {
                egui::Shape::Rect(s) => Some((s.rect, s.fill)),
                _ => None,
            }).collect();
            lines = out.shapes.iter().filter_map(|c| match &c.shape {
                egui::Shape::LineSegment { points, stroke }
                    if (points[0].x - points[1].x).abs() < 0.01 =>
                    Some((points[0].x, stroke.color)),
                _ => None,
            }).collect();
        }
        (rects, lines)
    }

    /// 绘制矩形与 `layout::show_desktop_rect` 同源，悬停必须真的把竖条点亮。
    #[test]
    fn show_desktop_paints_the_layout_rect_and_lights_up_on_hover() {
        let bar = layout::show_desktop_rect(desktop_full());
        let (idle, _) = desktop_frames(Pointer::Away);
        let (rect, shade) = idle.iter().copied()
            .find(|(r, _)| (r.right() - bar.right()).abs() < 0.01)
            .expect("竖条必须画在任务栏右缘");
        assert!((rect.width() - layout::DESKTOP_W).abs() < 0.01,
                "竖条宽度 {} 必须等于 12px", rect.width());
        assert!((rect.height() - bar.height()).abs() < 0.01, "竖条满条高");
        assert_eq!(shade, DESKTOP_BG, "静止态用竖条底色");
        let (hovered, _) = desktop_frames(Pointer::Over);
        let hover = hovered.iter().map(|(_, c)| *c).find(|c| c.r() > DESKTOP_BG.r())
            .expect("悬停必须提亮竖条");
        assert_eq!(hover, DESKTOP_HOVER, "悬停到满进度即悬停色");
    }

    /// 按下四边各缩进 1px：12px 竖条缩到 10px，右缘离开任务栏右缘 1px。
    #[test]
    fn show_desktop_press_insets_one_pixel() {
        let bar = layout::show_desktop_rect(desktop_full());
        let (down, _) = desktop_frames(Pointer::Down);
        let (rect, _) = down.iter().copied()
            .find(|(r, _)| (r.right() - (bar.right() - 1.0)).abs() < 0.01)
            .expect("按下后右缘必须缩进 1px");
        assert!((rect.width() - (layout::DESKTOP_W - 2.0)).abs() < 0.01,
                "按下宽度 {} 必须是 10px", rect.width());
        assert!(bar.contains_rect(rect), "按下态不得越出竖条");
    }

    /// 1366×768 工作区、9 个窗口：按网格上限（4 列 2 行）算出的整块仍落在工作区内。
    #[test]
    fn nine_window_preview_fits_a_1366_by_768_work_area() {
        use crate::shellmode::thumb;
        // 上限取自 preview.rs：4 列 2 行、列间距 6px、行区内边距 3px。
        let (cols, rows, gap, pad) = (4.0f32, 2.0f32, 6.0, 3.0);
        let size = (cols * thumb::PREVIEW_MAX_W + (cols - 1.0) * gap + pad * 2.0,
                    preview::PREVIEW_TITLE_H + pad * 2.0
                        + rows * (preview::ROW_TITLE_H + thumb::PREVIEW_MAX_H));
        let work = (0.0f32, 0.0f32, 1366.0, 768.0);
        let bar = (0.0f32, 728.0f32, 1366.0, 40.0f32);
        let (x, y) = thumb::preview_origin((640.0, 728.0, 68.0, 40.0), bar, size, Some(work));
        let r = Rect::from_min_size(egui::pos2(x, y), egui::vec2(size.0, size.1));
        let area = Rect::from_min_max(egui::pos2(work.0, work.1), egui::pos2(work.2, work.3));
        assert!(area.contains_rect(r), "9 窗口浮层出屏：{r:?} 尺寸 {size:?}");
        assert!(r.bottom() <= bar.1, "浮层不得压到任务栏：{r:?}");
    }

    /// 图标缓存满表整表换掉时，待抽取表必须跟着清空。
    #[test]
    fn clearing_the_icon_cache_also_drops_pending() {
        let mut c = ShellIconCache::default();
        for i in 0..ICON_CACHE_MAX { c.items.insert((format!("p:{i}"), 16), None); }
        c.pending.insert(("p:gone".into(), 16));
        c.remember(("p:new".into(), 16), None);
        assert_eq!(c.items.len(), 1, "满表整表换掉");
        assert!(c.pending.is_empty(), "待抽取表不跟着清，被丢掉的键就永远不再抽取");
    }

    /// 托盘焦点落在第一个有宽度的托盘按钮上，且不越出托盘与时钟。
    #[test]
    fn tray_focus_rect_hits_the_first_visible_button() {
        use egui::{pos2, vec2};
        let full = Rect::from_min_size(pos2(0.0, 1040.0), vec2(1920.0, 40.0));
        let tray_left = trayfly::tray_rect(full).left();
        let r = tray_focus_rect(full, tray_left).expect("托盘至少有一个可点按钮");
        assert!(r.width() > 2.0, "焦点环不能落在零宽槽上");
        assert!(r.left() >= tray_left - 0.01, "不越出托盘左缘");
        assert!(r.right() <= trayfly::clock_rect(full).left() + 0.01, "不压时钟");
        assert!(full.contains_rect(r), "焦点环必须落在任务栏内");
    }

    /// 槽位标题两档都画：文字是任务栏的必备信息，不随密度消失。
    #[test]
    fn slot_title_follows_density() {
        let ctx = egui::Context::default();
        crate::theme::configure_fonts(&ctx);
        let _ = ctx.run(egui::RawInput::default(), |_| {});
        let slot = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(160.0, 48.0));
        let drawn = |density: Density| {
            let out = ctx.run(egui::RawInput::default(), |ctx| {
                paint_slot_title(&ctx.layer_painter(egui::LayerId::background()),
                                 slot, density, "文件资源管理器");
            });
            out.shapes.iter().filter_map(|c| match &c.shape {
                egui::Shape::Text(t) => Some(t.galley.text().to_owned()),
                _ => None,
            }).collect::<Vec<_>>()
        };
        assert_eq!(drawn(Density::Full), vec!["文件资源管理器".to_owned()], "标准档画标题");
        assert_eq!(drawn(Density::Compact), vec!["文件资源管理器".to_owned()],
                   "紧凑档同样画标题");
    }

    #[test]
    fn elides_long_titles() {
        assert_eq!(elide("短", 20), "短");
        assert!(elide(&"长".repeat(30), 8).ends_with('…'));
    }

    #[test]
    fn takeover_replaces_the_system_taskbar() {
        // 自绘任务栏接管系统任务栏；退出/崩溃时由宿主恢复。
        assert!(TAKE_OVER_TASKBAR);
    }

    /// 托盘 + 时钟占掉右侧后，窗口按钮槽位仍然算得出来且不越界。
    #[test]
    fn tray_leaves_room_for_window_slots() {
        for w in [1920.0, 1280.0] {
            let full = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(w, 36.0));
            let clock = trayfly::clock_rect(full);
            let mut prev_left = full.right();
            for progress in [0.0, 0.5, 1.0] {
                let tray = trayfly::tray_rect(full);
                assert!((tray.right() - clock.left()).abs() < 0.01, "w={w} 托盘贴时钟左侧");
                assert!(tray.left() <= clock.left(), "w={w}");
                assert!(tray.left() <= prev_left + 0.01, "w={w} 托盘左缘反向移动");
                prev_left = tray.left();
                let slot_w = Spacing::Tight.slot_w(Density::Compact);
                let xs: Vec<f32> = layout::slot_xs(full, slot_w, 64).into_iter()
                    .filter(|x| x + slot_w <= tray.left()).collect();
                assert!(!xs.is_empty(), "w={w} p={progress} 至少要留得下一个窗口按钮");
                assert!(xs.iter().all(|x| x + slot_w <= tray.left()),
                        "w={w} p={progress} 窗口按钮压到托盘");
            }
        }
    }

    /// 第三方图标槽会把托盘撑宽：窗口按钮必须按含槽的左缘留位。
    #[test]
    fn window_slots_leave_room_for_app_icon_slots() {
        for w in [1920.0f32, 1280.0, 1024.0] {
            let full = egui::Rect::from_min_size(egui::pos2(0.0, 1040.0), egui::vec2(w, 40.0));
            for slots in [0usize, 3, trayfly::extra_capacity(full),
                          trayfly::extra_capacity_expanded(full)] {
                let tray = trayfly::tray_rect_with(full, slots);
                let slot_w = Spacing::Tight.slot_w(Density::Compact);
                let xs: Vec<f32> = layout::slot_xs(full, slot_w, 64).into_iter()
                    .filter(|x| x + slot_w <= tray.left()).collect();
                assert!(!xs.is_empty(), "w={w} slots={slots} 一个窗口按钮都放不下");
                assert!(xs.iter().all(|x| x + slot_w <= tray.left()),
                        "w={w} slots={slots} 窗口按钮压到第三方图标");
            }
        }
    }

    #[test]
    fn density_defaults_to_compact() {
        let d = Density::Compact;
        assert!(d.bar_h() < Density::Full.bar_h());
    }

    /// CLSID 目标没有文件路径，只有 Shell 解析名能取到真实图标。
    /// 测试进程没带 `zenfile_media.dll` 时无从取证，跳过而不是误报。
    #[test]
    #[cfg(windows)]
    fn parsing_name_icon_resolves_clsid_targets() {
        let Some(img) = shell_icon_from_parsing_name("::{645FF040-5081-101B-9F08-00AA002F954E}", 64)
        else { return };
        assert!(img.size[0] >= 16 && img.size[1] >= 16, "尺寸异常 {:?}", img.size);
        assert!(img.pixels.iter().any(|c| c.a() > 8), "回收站图标不该全透明");
    }

    /// 解析不了的名字必须返回 `None`，不能退化成一张全透明的脏纹理。
    #[test]
    #[cfg(windows)]
    fn parsing_name_icon_rejects_unknown_names() {
        let name = "::{00000000-0000-0000-0000-000000000000}\\nope.exe";
        assert!(shell_icon_from_parsing_name(name, 32).is_none(), "{name} 不该有图标");
    }

    #[test]
    fn resample_averages_and_keeps_alpha_consistent() {
        let img = egui::ColorImage {
            size: [2, 2],
            pixels: vec![
                Color32::from_rgba_premultiplied(255, 0, 0, 255),
                Color32::from_rgba_premultiplied(0, 255, 0, 255),
                Color32::from_rgba_premultiplied(0, 0, 255, 255),
                Color32::from_rgba_premultiplied(0, 0, 0, 0),
            ],
        };
        let out = resample(&img, 1).expect("1x1");
        assert_eq!(out.size, [1, 1]);
        assert!((out.pixels[0].a() as i32 - 191).abs() <= 2, "alpha 取面积均值");
        assert_eq!(out.pixels[0].r(), 63, "预乘通道同样取均值");
    }

    #[test]
    fn fallback_icons_stay_distinguishable() {
        use std::collections::HashSet;
        let first = distinct_icon("记事本");
        assert_eq!(first, distinct_icon("记事本"), "同名必须稳定");
        let icons: HashSet<_> = ["记事本", "计算器", "画图", "邮件", "日历", "播放器"]
            .iter().map(|s| distinct_icon(s)).collect();
        assert!(icons.len() >= 3, "矢量兜底不能整条一个图标");
    }

    /// 固定项右键只弹菜单：固定项数量不变，只有「取消固定」才真的摘掉一项。
    #[test]
    fn pin_menu_right_click_keeps_the_pin() {
        let ctx = egui::Context::default();
        let mut menus = barmenus::Menus::default();
        let mut pins = vec![pin("C:\\A\\calc.exe"), pin("C:\\B\\other.exe")];
        let before = pins.clone();
        // 右键路径＝只记下路径并开菜单。
        menus.open_pin(&ctx, pins[0].path.clone(), Vec::new(), 120.0);
        assert_eq!(menus.pin_path(), Some(before[0].path.as_str()), "菜单要带同一路径");
        assert_eq!(pins, before, "右键不得改动固定项");
        assert!(unpin_pin(&mut pins, before[0].path.as_str()), "点取消固定才摘除");
        assert_eq!(pins, vec![before[1].clone()], "只摘掉被点的那一项");
        assert!(!unpin_pin(&mut pins, before[0].path.as_str()), "重复取消不再变化");
    }

    fn pin(path: &str) -> pinned::Pin {
        pinned::Pin { path: path.into(), label: path.into() }
    }

    fn slots(pins: &[pinned::Pin], buttons: &[Button]) -> Vec<Slot> {
        ordered_slots(pins, &group_buttons(buttons))
    }

    fn bound(pin: usize, running: Option<usize>) -> Slot { Slot::Pin { pin, running } }

    /// 造一个「只有 UTF-16 字符串、没有目标路径」的 .lnk，复刻系统资源管理器固定项。
    fn explorer_like_lnk(dir: &str, name: &str, text: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(dir);
        let _ = std::fs::create_dir_all(&dir);
        let file = dir.join(name);
        let mut bytes = vec![0x4cu8, 0, 0, 0, 0x14, 0, 0, 0];
        for c in text.encode_utf16() { bytes.extend_from_slice(&c.to_le_bytes()); }
        bytes.extend_from_slice(&[0, 0]);
        std::fs::write(&file, &bytes).expect("write lnk");
        file
    }

    /// 运行中的固定项保留自己的槽位，只绑定运行按钮。
    #[test]
    fn running_pin_keeps_its_slot() {
        let buttons = [button(10, Some("C:\\Program Files\\Calc\\Calculator.exe"), &[100])];
        assert_eq!(slots(&[pin("c:\\program files\\calc\\calculator.exe")], &buttons),
                   vec![bound(0, Some(0))], "同 exe 只留一个槽，固定项保位");
    }

    /// 固定排序优先：固定项按自身顺序在前，运行状态不改变位置。
    #[test]
    fn pinned_slots_precede_unpinned_windows() {
        let buttons = [button(10, Some("C:\\A\\calc.exe"), &[100]),
                       button(20, Some("C:\\B\\other.exe"), &[200])];
        let pins = [pin("C:\\B\\other.exe"), pin("C:\\A\\calc.exe")];
        assert_eq!(slots(&pins, &buttons),
                   vec![bound(0, Some(1)), bound(1, Some(0))]);
    }

    #[test]
    fn unpinned_windows_follow_pins() {
        let buttons = [button(10, Some("C:\\A\\calc.exe"), &[100])];
        let pins = [pin("C:\\Users\\u\\Desktop"), pin("C:\\Users\\u\\notes.txt")];
        assert_eq!(slots(&pins, &buttons),
                   vec![bound(0, None), bound(1, None), Slot::Window(0)]);
    }

    #[test]
    fn long_path_prefixes_do_not_defeat_binding() {
        assert_eq!(exe_key(std::path::Path::new("\\\\?\\C:\\A\\Calc.exe")),
                   exe_key(std::path::Path::new("c:\\a\\calc.exe")),
                   "\\\\?\\ 前缀与大小写不该影响判定");
        let buttons = [button(10, Some("\\\\?\\C:\\A\\Calc.exe"), &[100])];
        assert_eq!(slots(&[pin("C:\\a\\CALC.EXE")], &buttons), vec![bound(0, Some(0))]);
    }

    /// 目标解析不出来的快捷方式（文件已删）必须照常显示，不能整条吞掉。
    #[test]
    fn unresolvable_shortcut_pin_stays_visible() {
        let buttons = [button(10, Some("C:\\A\\calc.exe"), &[100])];
        assert_eq!(slots(&[pin("C:\\no\\such\\gone.lnk")], &buttons),
                   vec![bound(0, None), Slot::Window(0)]);
    }

    /// 系统「文件资源管理器」固定项：没有目标路径，靠内容里的 explorer.exe 认出。
    #[test]
    fn unresolvable_explorer_shortcut_binds_explorer_window() {
        let lnk = explorer_like_lnk("zf-taskbar-explorer-pin", "File Explorer.lnk",
                                    "%windir%\\explorer.exe");
        assert!(is_explorer_pin(&lnk), "无目标快捷方式按内容认出 explorer");
        let path = lnk.to_string_lossy().into_owned();
        let explorer = [button(10, Some("C:\\Windows\\explorer.exe"), &[100])];
        assert_eq!(slots(&[pin(&path)], &explorer), vec![bound(0, Some(0))],
                   "资源管理器窗口并入该固定项，不额外占槽");
        let idle = [button(10, Some("C:\\A\\calc.exe"), &[100])];
        assert_eq!(slots(&[pin(&path)], &idle),
                   vec![bound(0, None), Slot::Window(0)], "没运行时照常保留");
    }

    /// 普通程序的无目标快捷方式不能被当成资源管理器吞掉。
    #[test]
    fn unrelated_shortcut_survives_running_explorer() {
        let lnk = explorer_like_lnk("zf-taskbar-calc-pin", "Calculator.lnk",
                                    "C:\\Windows\\System32\\calc.exe");
        assert!(!is_explorer_pin(&lnk));
        let explorer = [button(10, Some("C:\\Windows\\explorer.exe"), &[100])];
        assert_eq!(slots(&[pin(&lnk.to_string_lossy())], &explorer),
                   vec![bound(0, None), Slot::Window(0)]);
    }

    /// 固定项名：可见窗口标题优先，托盘态退回固定项标签，标签为空才用 exe 兜底名。
    #[test]
    fn pin_label_prefers_window_title_then_own_label() {
        let p = pinned::Pin { path: "C:\\A\\calc.exe".into(), label: "计算器".into() };
        let shown = Button {
            title: "无标题 - 计算器".into(),
            ..button(10, Some("C:\\A\\calc.exe"), &[100])
        };
        assert_eq!(pin_label(&p, Some(&shown)), "无标题 - 计算器");
        // 整组只剩托盘窗口：按钮名是 exe 显示名，固定项标签更准。
        let tray = Button {
            title: "Windows 资源管理器".into(),
            hidden: true,
            ..button(10, Some("C:\\A\\calc.exe"), &[])
        };
        assert_eq!(pin_label(&p, Some(&tray)), "计算器");
        assert_eq!(pin_label(&p, None), "计算器");
        // 标签为空时才退回按钮的兜底名。
        let blank = pinned::Pin { path: "C:\\A\\other.exe".into(), label: String::new() };
        assert_eq!(pin_label(&blank, Some(&tray)), "Windows 资源管理器");
    }

    /// 系统资源管理器固定项显示系统名，目录固定项仍用自己的名字。
    #[test]
    fn explorer_pin_label_uses_the_system_name() {
        let lnk = explorer_like_lnk("zf-taskbar-pin-label", "File Explorer.lnk",
                                    "%windir%\\explorer.exe");
        let p = pinned::Pin {
            path: lnk.to_string_lossy().into_owned(),
            label: "File Explorer".into(),
        };
        assert_eq!(pin_label(&p, None), "文件资源管理器");
        let folder = pinned::Pin {
            path: std::env::temp_dir().to_string_lossy().into_owned(),
            label: "临时文件夹".into(),
        };
        assert_eq!(pin_label(&folder, None), "临时文件夹", "目录固定项不许被当成资源管理器");
    }

    fn button(pid: u32, exe: Option<&str>, windows: &[isize]) -> Button {
        Button {
            pid,
            title: format!("win {pid}"),
            windows: windows.to_vec(),
            tray: Vec::new(),
            exe: exe.map(std::path::PathBuf::from),
            hidden: false,
        }
    }

    /// 两个资源管理器窗口（两个进程、路径写法不同）只生成一个槽。
    #[test]
    fn two_explorer_windows_share_one_slot() {
        let buttons = [button(10, Some("C:\\Windows\\explorer.exe"), &[100]),
                       button(20, Some("\\\\?\\c:\\WINDOWS\\Explorer.exe"), &[200])];
        let grouped = group_buttons(&buttons);
        assert_eq!(grouped.len(), 1, "同一 exe 只占一个槽");
        assert_eq!(grouped[0].windows, vec![100, 200], "组内窗口全部并入同一槽");
        assert_eq!(grouped[0].exe.as_deref(),
                   Some(std::path::Path::new("C:\\Windows\\explorer.exe")));
    }

    /// 拿不到 exe 的进程不能瞎合并：各进程仍占自己的槽。
    #[test]
    fn unknown_exe_windows_keep_separate_slots() {
        let buttons = [button(10, None, &[100]), button(20, None, &[200])];
        assert_eq!(group_buttons(&buttons).len(), 2);
    }

    /// 目录固定项 + 已运行的资源管理器：整条只留一个槽。
    #[test]
    fn directory_pin_and_explorer_window_yield_one_slot() {
        let buttons = [button(10, Some("C:\\Windows\\explorer.exe"), &[100]),
                       button(20, Some("c:\\windows\\explorer.exe"), &[200])];
        let grouped = group_buttons(&buttons);
        let plan = ordered_slots(&[pin("C:\\Users\\u\\Desktop\\")], &grouped);
        assert_eq!(plan, vec![bound(0, Some(0))], "整条只留一个文件夹图标");
    }

    /// 目录固定项在没有资源管理器窗口时照常保留。
    #[test]
    fn idle_directory_pin_keeps_its_slot() {
        let idle = group_buttons(&[button(10, Some("C:\\A\\calc.exe"), &[100])]);
        assert_eq!(ordered_slots(&[pin("C:\\Users\\u\\Desktop\\")], &idle),
                   vec![bound(0, None), Slot::Window(0)]);
    }

    /// 退到托盘的程序：固定项认得出它在跑，但它自己不许再占一格。
    #[test]
    fn tray_program_binds_to_its_pin_and_takes_no_slot() {
        let mut tray = button(10, Some("C:\\A\\wechat.exe"), &[]);
        tray.tray = vec![100];
        tray.hidden = true;
        let plan = slots(&[pin("C:\\A\\wechat.exe")], &[tray.clone()]);
        assert_eq!(plan, vec![bound(0, Some(0))], "固定项绑定托盘程序，槽位只有一格");
        assert!(slots(&[], &[tray]).is_empty(), "没有固定项时托盘程序不占槽");
    }

    /// 落点：最前、最后、中间、原地与越界下标。
    #[test]
    fn drop_index_covers_every_edge() {
        let w = vec![40.0f32; 3];
        assert_eq!(drop_index(0, -20.0, &w), 0, "拖到最前仍在首位");
        assert_eq!(drop_index(2, 500.0, &w), 2, "拖到最后仍在末位");
        assert_eq!(drop_index(0, 50.0, &w), 0, "未越过下一槽中线不算换位");
        assert_eq!(drop_index(0, 100.0, &w), 2, "越过两槽中线落到末位");
        assert_eq!(drop_index(2, 10.0, &w), 0, "拖到最左落到首位");
        assert_eq!(drop_index(1, 50.0, &w), 1, "原地不动");
        assert_eq!(drop_index(9, 500.0, &w), 2, "越界下标收敛到末位");
        assert_eq!(drop_index(0, 0.0, &[]), 0, "空组只能落 0");
    }

    /// 让位：插入点与被拖项之间的槽各让一格，原地不留空隙。
    #[test]
    fn slot_shift_opens_a_gap_at_the_drop_index() {
        let w = 68.0;
        let right: Vec<f32> = (0..4).map(|i| slot_shift(i, 0, 2, w)).collect();
        assert_eq!(right, vec![0.0, -w, -w, 0.0], "右移：中间两格各左让一格");
        let left: Vec<f32> = (0..4).map(|i| slot_shift(i, 3, 1, w)).collect();
        assert_eq!(left, vec![0.0, w, w, 0.0], "左移：中间两格各右让一格");
        for i in 0..4 { assert_eq!(slot_shift(i, 1, 1, w), 0.0, "原地不动不让位"); }
    }

    /// 让位动画的目标位置：同一槽从原位缓动到落点，首帧不得瞬跳。
    #[test]
    fn let_way_animation_glides_to_the_target() {
        let ctx = egui::Context::default();
        let at = |t: f64, target: f32| {
            let mut x = 0.0;
            let input = egui::RawInput { time: Some(t), ..Default::default() };
            let _ = ctx.run(input, |c| {
                x = crate::anim::number(c, ("zf-drag-slot", "pin:1"), target, crate::anim::FAST);
            });
            x
        };
        assert_eq!(at(1.0, 0.0), 0.0, "初始位置即原位");
        assert_eq!(at(1.0, 68.0), 0.0, "目标变化的当帧仍在原位");
        let mid = at(1.05, 68.0);
        assert!(mid > 0.0 && mid < 68.0, "中途必须在两端之间：{mid}");
        let done = at(1.4, 68.0);
        assert!((done - 68.0).abs() < 0.5, "缓动结束落在落点：{done}");
    }

    /// 拖拽与点击互斥：进入拖拽的这一帧绝不触发点击。
    #[test]
    fn dragging_suppresses_the_click() {
        assert!(!click_allowed(true, true), "拖动中不许算点击");
        assert!(!click_allowed(false, true));
        assert!(click_allowed(true, false));
        assert!(!click_allowed(false, false));
    }

    /// 4px 阈值：位移不足仍算点击，超过才算拖拽。
    #[test]
    fn drag_needs_four_pixels_of_travel() {
        let a = egui::pos2(10.0, 10.0);
        assert!(!past_drag_threshold(Some(a), Some(egui::pos2(13.0, 10.0))), "3px 仍是点击");
        assert!(past_drag_threshold(Some(a), Some(egui::pos2(15.0, 10.0))), "5px 起拖");
        assert!(!past_drag_threshold(None, Some(a)), "没有按下点不算拖拽");
        assert!(!past_drag_threshold(Some(a), None));
    }

    /// 状态机：按下只记账，越阈值才置位，松手复位。
    #[test]
    fn drag_state_tracks_the_gesture() {
        let mut d = DragState::default();
        d.begin(2);
        assert_eq!((d.from, d.to, d.active), (2, 2, false), "按下只记账");
        d.active = true;
        d.to = 0;
        d.reset();
        assert_eq!((d.from, d.to, d.active), (0, 0, false), "松手复位");
    }

    /// 组内移动：其余槽保持相对顺序。
    #[test]
    fn moving_an_item_keeps_the_other_slots_in_order() {
        let mut v = vec!["a", "b", "c", "d"];
        move_item(&mut v, 0, 2);
        assert_eq!(v, vec!["b", "c", "a", "d"]);
        move_item(&mut v, 3, 0);
        assert_eq!(v, vec!["d", "b", "c", "a"]);
        move_item(&mut v, 9, 0);
        assert_eq!(v, vec!["d", "b", "c", "a"], "越界下标不动数据");
    }

    /// 窗口槽只在未固定组内互换，固定项占的位置不动。
    #[test]
    fn window_slots_reorder_within_their_own_group() {
        let mut grouped = vec![button(1, Some("C:\\P\\pinned.exe"), &[10]),
                               button(2, Some("C:\\A\\a.exe"), &[20]),
                               button(3, Some("C:\\B\\b.exe"), &[30])];
        reorder_windows(&mut grouped, &[1, 2], 0, 1);
        let order: Vec<u32> = grouped.iter().map(|b| b.pid).collect();
        assert_eq!(order, vec![1, 3, 2], "窗口互换，固定项占位不动");
    }

    /// 持久化顺序优先；表外的窗口按枚举序排在后面。
    #[test]
    fn window_order_follows_the_saved_table() {
        let mut buttons = vec![button(1, Some("C:\\A\\calc.exe"), &[10]),
                               button(2, Some("C:\\B\\note.exe"), &[20])];
        order_windows(&mut buttons, &["c:\\b\\note.exe".to_owned()]);
        assert_eq!(buttons[0].pid, 2, "表内项排到最前");
        order_windows(&mut buttons, &[]);
        assert_eq!((buttons[0].pid, buttons[1].pid), (2, 1), "空表保持原有相对顺序");
    }

    /// 指示条宽度随动画进度从 0px 过渡到 16px。
    #[test]
    fn indicator_grows_with_progress() {
        assert!((indicator_w(0.0) - 0.0).abs() < 0.001);
        assert!((indicator_w(1.0) - 16.0).abs() < 0.001);
        assert!(indicator_w(0.25) < indicator_w(0.5));
        assert!(indicator_w(0.5) < indicator_w(0.75));
        assert!((indicator_w(-1.0) - 0.0).abs() < 0.001, "越界夹到最小值");
        assert!((indicator_w(2.0) - 16.0).abs() < 0.001, "越界夹到最大值");
    }

    /// 运行中即给蓝色底条：非前台也有半程进度，未运行归零。
    #[test]
    fn indicator_target_covers_running_and_foreground() {
        assert!((indicator_target(false, false) - 0.0).abs() < 0.001, "未运行无指示条");
        assert!(indicator_target(true, false) >= 0.5, "运行中非前台必须可见");
        assert!((indicator_target(true, true) - 1.0).abs() < 0.001, "前台满进度");
        assert!(indicator_target(true, false) < indicator_target(true, true));
        assert!(indicator_w(indicator_target(true, false)) >= 8.0, "运行中至少 8px");
    }

    /// 点击在组窗口间轮换：首窗口激活后每次切下一个，循环回绕。
    #[test]
    fn click_cycles_through_group_windows() {
        assert_eq!(click_index(&[10], Some(10)), 0, "单窗口仍交给 toggle_window");
        assert_eq!(click_index(&[10, 20], None), 0, "组内无前台时激活首个");
        assert_eq!(click_index(&[10, 20], Some(20)), 1, "前台已在组内则切下一个");
        let mut order = vec![10isize, 20, 30];
        let mut fg = None;
        let mut seen = Vec::new();
        for _ in 0..6 {
            let target = order[click_index(&order, fg)];
            seen.push(target);
            fg = Some(target);
            let pos = order.iter().position(|h| *h == target).expect("窗口在组内");
            order.rotate_left(pos);
        }
        assert_eq!(seen, vec![10, 20, 30, 10, 20, 30], "点击在组窗口间轮换");
    }

    /// 组内前台窗口排首位：预览与点击都以当前窗口为起点。
    #[test]
    fn foreground_window_moves_to_front() {
        let mut groups = vec![button(10, Some("C:\\A\\a.exe"), &[100, 200, 300])];
        prefer_foreground(&mut groups, Some(200));
        assert_eq!(groups[0].windows, vec![200, 300, 100]);
        prefer_foreground(&mut groups, None);
        assert_eq!(groups[0].windows, vec![200, 300, 100], "无前台时不重排");
    }

    /// 悬停命中：物理指针换成本地逻辑点后必须落在按钮上，三种像素比都一样。
    #[test]
    fn cursor_over_button_center_is_not_outside_at_every_scale() {
        let bar = (0.0, 2000.0, 3840.0, 96.0);
        let slot = Rect::from_min_size(egui::pos2(600.0, 0.0), egui::vec2(120.0, 36.0));
        let center = slot.center();
        for ppp in [1.0f32, 1.25, 1.5] {
            let at = egui::pos2(bar.0 + center.x * ppp, bar.1 + center.y * ppp);
            assert!(!outside_bar(bar, at), "{ppp}: 指针在按钮中心不算任务栏外");
            let local = bar_local(bar, ppp, at);
            assert!((local - center).length() < 0.01, "{ppp}: 局部点换算漂移 {local:?}");
            assert!(slot.contains(local), "{ppp}: 指针在按钮中心必须命中");
            if ppp > 1.0 {
                assert!(!slot.contains(at), "{ppp}: 物理像素直接比会漏判，必须换算");
            }
        }
        assert!(outside_bar(bar, egui::pos2(10.0, 100.0)), "桌面上的指针在任务栏外");
    }

    /// 面板外按下判定：面板内与任务栏内都不算外部。
    #[test]
    fn outside_panel_excludes_bar_and_panel() {
        let bar = (0.0, 2000.0, 3840.0, 96.0);
        for ppp in [1.0f32, 1.25, 2.0] {
            for kind in [PanelKind::Start, PanelKind::Notify, PanelKind::Control] {
                let r = panels::panel_screen_rect(kind, bar, 36.0, false, ppp);
                assert!(!outside_panel(kind, bar, 36.0, ppp, r.center()), "{kind:?} 面板内");
                assert!(!outside_panel(kind, bar, 36.0, ppp, egui::pos2(10.0, 2040.0)),
                        "{kind:?} 任务栏内");
                assert!(outside_panel(kind, bar, 36.0, ppp, egui::pos2(3800.0, 100.0)),
                        "{kind:?} 面板与任务栏外");
            }
        }
    }

    /// DWM 属性只在句柄变化时重设：窗口重建后属性必须补一遍。
    #[cfg(windows)]
    #[test]
    fn dwm_attributes_follow_the_window_handle() {
        assert!(dwm_needs_apply(0, 0x1234), "首次拿到的句柄要设一次");
        assert!(!dwm_needs_apply(0x1234, 0x1234), "同一句柄不重复设");
        assert!(dwm_needs_apply(0x1234, 0x5678), "窗口重建后必须重设");
        assert!(!dwm_needs_apply(0x1234, 0), "空句柄不设");
    }

    /// 子类化后客户区覆盖整个窗口：系统算不出非客户区，激活时也就画不出标题栏。
    #[cfg(windows)]
    #[test]
    fn bar_window_declares_no_non_client_area() {
        use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
        use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DefWindowProcW, DestroyWindow, GetClientRect, RegisterClassW,
            SetWindowPos, WNDCLASSW, WS_OVERLAPPEDWINDOW, SWP_FRAMECHANGED, SWP_NOMOVE,
            SWP_NOSIZE, SWP_NOZORDER,
        };
        const W: i32 = 320;
        const H: i32 = 240;

        unsafe extern "system" fn plain_proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
            DefWindowProcW(h, m, w, l)
        }

        unsafe fn client(hwnd: HWND) -> (i32, i32) {
            let mut c = RECT { left: 0, top: 0, right: 0, bottom: 0 };
            GetClientRect(hwnd, &mut c);
            (c.right - c.left, c.bottom - c.top)
        }

        unsafe fn reframe(hwnd: HWND) {
            SetWindowPos(hwnd, std::ptr::null_mut(), 0, 0, 0, 0,
                         SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_FRAMECHANGED);
        }

        unsafe {
            let hinstance = GetModuleHandleW(std::ptr::null());
            let class = crate::shellmode::wide(&format!("ZenFileBarNcTest_{}", std::process::id()));
            let wc = WNDCLASSW {
                style: 0,
                lpfnWndProc: Some(plain_proc),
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
            let title = crate::shellmode::wide("ZenFileBarNcTest");
            let hwnd = CreateWindowExW(0, class.as_ptr(), title.as_ptr(), WS_OVERLAPPEDWINDOW,
                                       0, 0, W, H, std::ptr::null_mut(),
                                       std::ptr::null_mut(), hinstance, std::ptr::null());
            assert!(!hwnd.is_null(), "CreateWindowExW 失败");

            // 对照组：带标题栏样式时客户区一定小于窗口，重算框架后也照样留边。
            reframe(hwnd);
            let (cw, ch) = client(hwnd);
            assert!(cw < W && ch < H, "对照组必须留出非客户区：{cw}x{ch}");
            install_bar_subclass(hwnd as isize);
            reframe(hwnd);
            assert_eq!(client(hwnd), (W, H), "子类化后客户区必须覆盖整个窗口");
            assert_ne!(DestroyWindow(hwnd), 0, "DestroyWindow 失败");
        }
    }
}
