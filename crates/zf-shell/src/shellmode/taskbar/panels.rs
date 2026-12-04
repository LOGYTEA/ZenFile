//! 自制开始菜单 / 通知中心 / 控制中心：独立视口，共用入场动效。
//!
//! 三个面板都是独立 OS 视口，没有应用窗口替它们垫底：任何没被绘制到的像素
//! 都会显示交换链的清屏色（实机是黑）。所以每帧先把整个视口铺满不透明的
//! `theme.popup`，淡入淡出与位移只作用于内容，不作用于这层底色。

use chrono::Datelike;
use egui::{Align2, Color32, FontId, Pos2, Rect, Sense, Vec2};
use std::collections::HashMap;
use std::time::Duration;

use super::launch::{self, AppEntry};
use super::layout::{self, Density};
use super::pinned::{self, Pin};
use super::tiles;
use crate::monoicons::{MonoIcon, MonoIconCache};
use crate::theme::Theme;

/// 开始菜单（Win10 风格：左窄轨 + 中应用列表 + 右系统磁贴）固定尺寸。
pub const START_W: f32 = 600.0;
pub const START_H: f32 = 560.0;
/// 控制中心（Win11 风格快捷开关）固定尺寸。
pub const CONTROL_W: f32 = 400.0;
pub const CONTROL_H: f32 = 656.0;
/// 通知中心是小弹窗，不是整页。
pub const NOTIFY_W: f32 = 360.0;
pub const NOTIFY_H: f32 = 320.0;

const PAD: f32 = 12.0;
const HEAD_H: f32 = 28.0;
const GAP: f32 = 6.0;
/// 淡入/淡出时长；窗口底色不参与，淡出过程中视口照样铺满。
const ENTER_SECS: f32 = 0.22;
const EXIT_SECS: f32 = 0.16;
/// 入场微位移：内容从任务栏方向顶起 8px。
const SLIDE_PX: f32 = 8.0;

/// 圆角阶梯，与资源管理器设置页共用同一套档位。
pub(super) const R_CARD: u8 = 9;
pub(super) const R_CELL: u8 = 8;
pub(super) const R_ROW: u8 = 7;
pub(super) const R_CTRL: u8 = 6;
pub(super) const R_PILL: u8 = 5;
pub(super) const R_BAR: u8 = 3;
/// 区块容器内边距：容器边框到内容的最小留白。
const CARD_PAD: f32 = 6.0;
/// 滑条行容器左右内边距；行高不变。
const SLIDER_PAD: f32 = 8.0;

const START_SEARCH_H: f32 = 34.0;
/// 左窄轨：顶部开始图标，底部头像 / 设置 / 电源竖排。
const START_RAIL_W: f32 = 48.0;
const START_LIST_W: f32 = 194.0;
const START_COL_GAP: f32 = 10.0;
const START_ROW_H: f32 = 26.0;
const START_HEAD_H: f32 = 16.0;
const START_TILE: f32 = 96.0;
const START_TILE_COLS: usize = 3;
const START_TILE_GAP: f32 = 8.0;
const START_PIN_H: f32 = 76.0;
/// 磁贴标签字号、左右留白与两行总高；标签按宽度折行，不用固定字符数。
const START_TILE_LABEL_FONT: f32 = 10.5;
const START_TILE_LABEL_PAD: f32 = 6.0;
const START_TILE_LABEL_H: f32 = 30.0;
/// 拖动中的磁贴抬高一档；落位后按 `TILE_DROP_LIFT` 收回，形成轻微弹回。
const TILE_DRAG_LIFT: f32 = 0.04;
const TILE_DROP_LIFT: f32 = 0.06;
const TILE_DROP_SECS: f32 = 0.22;
/// 空态骨架呼吸时长：之后停住，空态不常驻重绘。
const BREATH_SECS: f32 = 2.0;
const RAIL_BTN: f32 = 32.0;
const RAIL_GAP: f32 = 8.0;
// shortcut: 应用列表最多 300 行，超出部分只能靠搜索命中。
const START_LIST_MAX: usize = 300;
/// 字母视图：返回行高、格高、列数与列间距固定，格宽由列宽均分。
const ALPHA_BACK_H: f32 = 24.0;
const ALPHA_CELL_H: f32 = 30.0;
const ALPHA_GAP: f32 = 4.0;
const ALPHA_COLS: usize = 4;

const CTL_COLS: usize = 2;
const CTL_ROWS: usize = 5;
const CTL_SECTION_H: f32 = 18.0;
const CTL_SLIDER_ROW: f32 = 28.0;
const CTL_DENSITY_H: f32 = 44.0;
/// 电池卡片高度：只在真有电池时占位。
const CTL_BATTERY_H: f32 = 40.0;

const NOTIFY_ITEMS_MAX: usize = 3;
const NOTIFY_DATE_H: f32 = 20.0;
const NOTIFY_FOOT_H: f32 = 26.0;
/// 清空离场时长：先淡出这么久，再落空态。
const NOTIFY_CLEAR_SECS: f32 = 0.14;
/// 未授权横幅的高度；剩下空间才排通知。
const NOTIFY_AUTH_H: f32 = 46.0;
/// 新通知入场位移：从上方 6px 落定。
const NOTIFY_SLIDE_PX: f32 = 6.0;

const ALL: [PanelKind; 3] = [PanelKind::Start, PanelKind::Notify, PanelKind::Control];

pub const fn panel_w(kind: PanelKind) -> f32 {
    match kind { PanelKind::Start => START_W, PanelKind::Notify => NOTIFY_W, PanelKind::Control => CONTROL_W }
}

pub const fn panel_h(kind: PanelKind) -> f32 {
    match kind { PanelKind::Start => START_H, PanelKind::Notify => NOTIFY_H, PanelKind::Control => CONTROL_H }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PanelKind { Start, Notify, Control }

impl PanelKind {
    const fn title(self) -> &'static str {
        match self { PanelKind::Start => "开始", PanelKind::Notify => "通知", PanelKind::Control => "控制中心" }
    }
    fn viewport(self) -> egui::ViewportId {
        egui::ViewportId::from_hash_of(("zf-taskbar-panel", self as u8))
    }
    /// 每个面板一个独立的预热闸门键：切换面板时新窗口必须重新预热，否则
    /// 第一帧直接以 visible 创建，会闪一次未绘制的裸交换链。
    const fn gate(self) -> &'static str {
        match self {
            PanelKind::Start => "zf-taskbar-panel-start",
            PanelKind::Notify => "zf-taskbar-panel-notify",
            PanelKind::Control => "zf-taskbar-panel-control",
        }
    }
}

/// 立即隐藏所有面板视口，避免切换面板后旧窗口留在屏幕上。
pub fn hide_all(ctx: &egui::Context) {
    for kind in ALL {
        ctx.send_viewport_cmd_to(kind.viewport(), egui::ViewportCommand::Visible(false));
        crate::popup::reset(ctx, kind.gate());
    }
}

#[derive(Default)]
pub struct PanelState {
    pub open: Option<PanelKind>,
    pub shown: Option<PanelKind>,
    last_shown: Option<PanelKind>,
    prev_open: Option<PanelKind>,
    opened_at: f64,
    /// 淡出起点；`Some` 表示面板正在收起，视口必须继续存在。
    closing_at: Option<f64>,
    pub alpha: f32,
    pub search: String,
    pub new_pin: String,
    pub apps: Vec<AppEntry>,
    pub apps_loaded: bool,
    pub pick_job: Option<crate::filepicker::PickJob>,
    pub pick_file: bool,
    pub pick_folder: bool,
    /// 开始菜单底部电源菜单是否展开。
    pub power_menu: bool,
    /// 电源弹层待确认项（条目下标, 起始时间）；3 秒不动自动取消。
    power_pending: Option<(usize, f64)>,
    /// 电源弹层入场代数：重新展开就换一代，淡入重放。
    power_gen: u32,
    /// 通知清空的离场起点；淡出走完才真正清历史。
    notify_clear_at: Option<f64>,
    /// 开始菜单真实图标：跨帧复用，避免每帧重取 HICON。
    pub icons: PanelIconCache,
    /// 磁贴顺序与拖动状态：拖动结束后按启动目标落盘。
    pub tiles: TileState,
    /// 应用列视图：字母跳转表与文件夹展开状态。
    pub apps_view: AppsView,
}

impl PanelState {
    pub fn toggle(&mut self, kind: PanelKind) {
        self.open = if self.open == Some(kind) { None } else { Some(kind) };
        if let Some(k) = self.open { self.shown = Some(k); }
        crate::shellmode::guard::log(&format!("taskbar: panel toggle {:?} open={:?}", kind, self.open));
    }

    pub fn close(&mut self) {
        self.open = None;
        crate::shellmode::guard::log("taskbar: panel close");
    }

    fn closing(&self) -> bool { self.closing_at.is_some() }

    /// 收起面板时丢掉弹层展开态；没走完的清空请求照旧执行，不能随面板关掉丢失。
    fn reset_popup(&mut self) {
        self.power_menu = false;
        self.power_pending = None;
        if self.notify_clear_at.take().is_some() { crate::notify::clear_history(); }
        // 字母视图随面板收起复位；文件夹展开状态保留给下次打开。
        self.apps_view.alphabet = false;
        self.apps_view.jump = None;
    }

    fn ensure_apps(&mut self) {
        // 后台扫描未完成时每帧取一次最新缓存；`scan_apps()` 自己保证单飞。
        self.apps = launch::scan_apps();
        self.apps_loaded = !launch::apps_loading();
    }
}

/// 每帧推进开合状态；返回面板视口本帧是否应存在。
///
/// 关闭走一次短淡出：视口仍在、底色仍铺满，所以看不到黑，收完才隐藏。
pub fn tick(ctx: &egui::Context, st: &mut PanelState) -> bool {
    let now = ctx.input(|i| i.time);
    if st.prev_open != st.open {
        st.prev_open = st.open;
        st.opened_at = now;
        st.closing_at = if st.open.is_none() && st.shown.is_some() { Some(now) } else { None };
    }
    if let Some(kind) = st.open {
        st.shown = Some(kind);
        st.closing_at = None;
        let p = ((now - st.opened_at) as f32 / ENTER_SECS).clamp(0.0, 1.0);
        st.alpha = crate::anim::ease(p);
        if p < 1.0 { ctx.request_repaint_after(Duration::from_millis(16)); }
        // 悬停渐变/开关动画靠这里兜底续帧，否则要等任务栏的秒级时钟。
        ctx.request_repaint_after(Duration::from_millis(16));
        if kind == PanelKind::Start {
            st.ensure_apps();
            if launch::apps_loading() { ctx.request_repaint_after(Duration::from_millis(100)); }
        }
        return true;
    }
    let Some(t0) = st.closing_at else {
        let had = st.shown.take().is_some() | st.last_shown.take().is_some();
        if had { hide_all(ctx); }
        st.alpha = 0.0;
        st.reset_popup();
        return false;
    };
    if st.shown.is_none() {
        st.closing_at = None;
        st.alpha = 0.0;
        return false;
    }
    let p = ((now - t0) as f32 / EXIT_SECS).clamp(0.0, 1.0);
    st.alpha = crate::anim::ease(1.0 - p);
    if p < 1.0 {
        ctx.request_repaint_after(Duration::from_millis(16));
        return true;
    }
    if st.closing_at.take().is_some() { return true; } // 淡出后必须再渲染一帧 want=false，否则窗口以末帧留在屏上
    st.shown = None;
    st.last_shown = None;
    st.alpha = 0.0;
    // 收起后不保留电源菜单展开态，下次打开是干净的。
    st.reset_popup();
    hide_all(ctx);
    false
}

/// 面板贴任务栏内侧展开：任务栏在顶部时向下展开，在底部时向上展开；
/// 通知/控制右对齐到托盘，开始菜单贴左下，二者都不盖住任务栏本身。
///
/// `bar_rect` 来自 Win32，是**物理像素**；`with_position` 吃的是逻辑点，
/// 必须先除以 `ppp`，否则高 DPI 下面板会整块飞出去。
fn builder(kind: PanelKind, bar_rect: (f32, f32, f32, f32), bar_h: f32,
           at_top: bool, visible: bool, ppp: f32) -> egui::ViewportBuilder {
    let ppp = ppp.max(0.01);
    let r = panel_screen_rect(kind, bar_rect, bar_h, at_top, ppp);
    let (w, h) = (panel_w(kind), panel_h(kind));
    egui::ViewportBuilder::default()
        .with_title(kind.title())
        .with_decorations(false)
        .with_resizable(false)
        .with_inner_size([w, h])
        .with_min_inner_size([w, h])
        .with_max_inner_size([w, h])
        .with_position([r.left() / ppp, r.top() / ppp])
        .with_always_on_top()
        .with_taskbar(false)
        .with_visible(visible)
}

/// 面板屏幕矩形（物理像素）：builder 与外部命中判定共用同一套落点。
pub(super) fn panel_screen_rect(kind: PanelKind, bar_rect: (f32, f32, f32, f32), bar_h: f32,
                                at_top: bool, ppp: f32) -> Rect {
    let ppp = ppp.max(0.01);
    let (w, h) = (panel_w(kind) * ppp, panel_h(kind) * ppp);
    let x = match kind {
        PanelKind::Start => (bar_rect.0 + layout::EDGE * ppp)
            .min((bar_rect.0 + bar_rect.2 - w).max(bar_rect.0)),
        _ => (bar_rect.0 + bar_rect.2 - layout::DESKTOP_W * ppp - w).max(bar_rect.0),
    };
    // 任务栏厚度：`bar_rect.3` 是它真正的物理厚度，`bar_h` 只是逻辑点兜底。
    let bar_thickness = if bar_rect.3 > 0.0 { bar_rect.3 } else { bar_h * ppp };
    let y = if at_top { bar_rect.1 + bar_thickness } else { (bar_rect.1 - h).max(0.0) };
    Rect::from_min_size(Pos2::new(x, y), Vec2::new(w, h))
}

/// 面板正文的输入状态（借用集中在这里，避免十来个参数）。
struct StartArgs<'a> {
    search: &'a mut String,
    new_pin: &'a mut String,
    apps: &'a [AppEntry],
    /// 应用列的字母视图与文件夹展开状态。
    view: &'a mut AppsView,
    /// 后台扫描是否已经落地：未落地时列表空是「正在扫描」，不是「没有匹配」。
    loaded: bool,
    pick_file: &'a mut bool,
    pick_folder: &'a mut bool,
    power_menu: &'a mut bool,
    power_pending: &'a mut Option<(usize, f64)>,
    power_gen: &'a mut u32,
    tiles: &'a mut TileState,
}

/// 面板正文产生的动作，统一在视口闭包结束后执行。
#[derive(Default)]
struct Acts {
    close: bool,
    launch: Option<String>,
    add_pin: bool,
    quick: Option<&'static str>,
    volume: bool,
    brightness: bool,
    clear: bool,
    density: Option<Density>,
    /// 勿扰开关：切本程序的通知开关。
    quiet: bool,
    /// 夜间模式：切面板深浅配色。
    night: bool,
    /// 系统通知读取授权（首次会弹系统对话框）。
    grant: bool,
    /// 逐条移除的系统通知 id。
    dismiss: Option<u32>,
    /// 已二次确认的电源命令；闭包结束后才真正调 shutdown。
    power: Option<&'static str>,
}

/// 从任务栏根视口调用，绘制当前面板。
#[allow(clippy::too_many_arguments)]
pub fn show(
    ctx: &egui::Context,
    st: &mut PanelState,
    theme: &Theme,
    icons: &mut MonoIconCache,
    bar_rect: (f32, f32, f32, f32),
    bar_h: f32,
    at_top: bool,
    density: Density,
    on_density: &mut Option<Density>,
    pins: &mut Vec<Pin>,
    pins_changed: &mut bool,
) {
    let Some(kind) = st.shown else { return };
    // 旧视口一律隐藏：入口随时可能在三种面板之间切换。
    if st.last_shown.is_some() && st.last_shown != Some(kind) {
        for k in ALL {
            if k != kind {
                ctx.send_viewport_cmd_to(k.viewport(), egui::ViewportCommand::Visible(false));
                crate::popup::reset(ctx, k.gate());
            }
        }
    }
    st.last_shown = Some(kind);
    // 淡出期间视口必须继续存在，否则最后一帧会被直接抽掉。
    let want = st.open == Some(kind) || st.closing();
    let gate = crate::popup::frame(ctx, kind.gate(), want);
    if gate.just_shown { st.opened_at = ctx.input(|i| i.time); st.alpha = 0.0; } // 淡入从窗口真正上屏那帧起算
    let alpha = st.alpha;
    *on_density = None;
    let mut acts = Acts::default();
    let now = ctx.input(|i| i.time);
    let leaving = st.notify_clear_at.is_some();
    // 勿扰状态的唯一来源是控制中心开关，这里同步给浮层提示通道。
    crate::notify::set_quiet(super::quick::notify_quiet());

    // 夜间模式开关：面板配色按本机保存的深浅标志走，切换时缓动交叉过渡。
    let night = crate::anim::number(ctx, "zf-panel-night",
                                   if super::quick::dark_mode() { 1.0 } else { 0.0 },
                                   crate::anim::NORMAL);
    let themed = Theme::lerp(Theme::light(), *theme, night);
    let theme = &themed;

    if let Some(job) = st.pick_job.as_mut() {
        if let Some(result) = job.try_take() {
            st.pick_job = None;
            if let Some(paths) = result {
                for path in paths {
                    let label = path.file_name().map(|s| s.to_string_lossy().into_owned())
                        .unwrap_or_else(|| path.to_string_lossy().into_owned());
                    pins.insert(0, Pin { path: path.to_string_lossy().into_owned(), label });
                }
                *pins = pinned::normalize(std::mem::take(pins));
                pinned::save(pins);
                *pins_changed = true;
            }
        }
    }

    let mut start = StartArgs {
        search: &mut st.search,
        new_pin: &mut st.new_pin,
        apps: &st.apps,
        view: &mut st.apps_view,
        loaded: st.apps_loaded,
        pick_file: &mut st.pick_file,
        pick_folder: &mut st.pick_folder,
        power_menu: &mut st.power_menu,
        power_pending: &mut st.power_pending,
        power_gen: &mut st.power_gen,
        tiles: &mut st.tiles,
    };
    let pico = &mut st.icons;
    let acts_ref = &mut acts;
    let style = ctx.style();
    let ppp = ctx.pixels_per_point();

    ctx.show_viewport_immediate(
        kind.viewport(),
        builder(kind, bar_rect, bar_h, at_top, gate.visible, ppp),
        move |vctx, class| {
            if class == egui::ViewportClass::Embedded { return; }
            // Esc 关闭也走 Acts，由 tick 的 closing_at 淡出，不瞬间消失。
            if vctx.input(|i| i.key_pressed(egui::Key::Escape)) { acts_ref.close = true; }
            vctx.set_style((*style).clone());
            let t = alpha;
            egui::CentralPanel::default()
                .frame(egui::Frame::NONE.fill(theme.popup))
                .show(vctx, |ui| {
                    let full = ui.max_rect();
                    // 视口没有别的窗口垫底：整窗先铺满不透明底色，且必须是直角。
                    ui.painter().rect_filled(full, egui::CornerRadius::ZERO, theme.popup);
                    neutral_visuals(ui, theme);
                    let card = crate::anim::rise(full.shrink(PAD), t, SLIDE_PX);
                    // 开始菜单没有标题条，正文就是整张卡片。
                    let body = match kind {
                        PanelKind::Start => card,
                        _ => header(ui, card, kind, theme, t, acts_ref),
                    };
                    match kind {
                        PanelKind::Start => start_body(ui, body, &mut start, acts_ref, icons,
                                                       pico, theme, t),
                        PanelKind::Notify => notify_body(ui, body, acts_ref, icons, theme, t,
                                                         leaving),
                        PanelKind::Control => control_body(ui, body, density, acts_ref, icons,
                                                           theme, t),
                    }
                });
        },
    );

    if acts.close { st.close(); }
    if let Some(target) = acts.launch.take() { launch::open(&target); st.close(); }
    if acts.add_pin && !st.new_pin.trim().is_empty() {
        let raw = st.new_pin.trim().to_string();
        let path = std::path::Path::new(&raw);
        let label = path.file_name().map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| raw.clone());
        pins.insert(0, Pin { path: raw, label });
        *pins = pinned::normalize(std::mem::take(pins));
        pinned::save(pins);
        st.new_pin.clear();
        *pins_changed = true;
    }
    if let Some(uri) = acts.quick { launch::open(uri); st.close(); }
    if acts.volume { super::quick::toggle_mute(); }
    if acts.brightness { super::quick::toggle_brightness(); }
    if acts.quiet { super::quick::set_notify_quiet(!super::quick::notify_quiet()); }
    if acts.night { super::quick::set_dark_mode(!super::quick::dark_mode()); }
    // 电源命令只在闭包外执行：点一次不可能误关机。
    if let Some(mode) = acts.power.take() {
        if let Err(e) = power_action(mode) {
            crate::notify::push(format!("电源操作失败：{e}"), true);
        }
        st.close();
    }
    if acts.clear { st.notify_clear_at = Some(now); }
    // 清空离场 140ms 走完才落空态，列表不会瞬间变空。
    if clear_step(&mut st.notify_clear_at, now) { crate::notify::clear_history(); }
    if st.notify_clear_at.is_some() { ctx.request_repaint_after(Duration::from_millis(16)); }
    if acts.grant { crate::notify::request_access(); }
    if let Some(id) = acts.dismiss.take() { crate::notify::dismiss(id); }
    if let Some(d) = acts.density { *on_density = Some(d); }
    if st.pick_file && st.pick_job.is_none() {
        st.pick_file = false;
        st.pick_job = crate::filepicker::pick_async(None, &[], "选择要固定的文件", false);
    }
    if st.pick_folder && st.pick_job.is_none() {
        st.pick_folder = false;
        st.pick_job = crate::filepicker::pick_async(None, &[], "选择要固定的文件夹", true);
    }
}

/// 面板内的 egui 控件全部换成主题中性色：默认 visuals 的选中块是蓝的。
fn neutral_visuals(ui: &mut egui::Ui, theme: &Theme) {
    let v = ui.visuals_mut();
    v.dark_mode = theme.dark;
    v.panel_fill = theme.popup;
    v.window_fill = theme.popup;
    v.extreme_bg_color = theme.control_bg;
    v.faint_bg_color = theme.control_hover;
    v.hyperlink_color = theme.text;
    v.selection.bg_fill = theme.control_hover;
    v.selection.stroke = egui::Stroke::new(1.0_f32, theme.text);
    v.text_cursor.stroke = egui::Stroke::new(1.0_f32, theme.text);
    v.window_stroke = egui::Stroke::NONE;
    v.window_shadow = egui::epaint::Shadow::NONE;
    v.popup_shadow = egui::epaint::Shadow::NONE;
    v.striped = false;
    let states = [
        &mut v.widgets.noninteractive,
        &mut v.widgets.inactive,
        &mut v.widgets.hovered,
        &mut v.widgets.active,
        &mut v.widgets.open,
    ];
    for (i, w) in states.into_iter().enumerate() {
        let (bg, fg) = match i {
            0 => (theme.popup, theme.text),
            1 => (theme.control_bg, theme.text),
            _ => (theme.control_hover, theme.text),
        };
        w.bg_fill = bg;
        w.weak_bg_fill = bg;
        w.bg_stroke = if i == 0 {
            egui::Stroke::NONE
        } else {
            egui::Stroke::new(1.0_f32, theme.control_border)
        };
        w.fg_stroke = egui::Stroke::new(1.0_f32, fg);
        w.corner_radius = egui::CornerRadius::same(R_CTRL);
        w.expansion = 0.0;
    }
}

fn fg(c: Color32, t: f32) -> Color32 { crate::anim::dim(c, t) }

/// 区块容器填充：资源管理器大卡用控件面本色。
fn card_fill(theme: &Theme) -> Color32 { theme.control_bg }

/// 行卡填充：比大卡深一档，行卡压在大卡上才有层次。
fn row_fill(theme: &Theme) -> Color32 { crate::anim::mix(theme.control_bg, theme.chrome, 0.35) }

/// 区块容器：大卡底 + 描边，圆角 `R_CARD`。
fn group_card(p: &egui::Painter, r: Rect, theme: &Theme, t: f32) {
    panel_card(p, r, R_CARD, fg(card_fill(theme), t), fg(theme.control_border, t));
}

/// 行卡：行填充 + 描边，圆角 `R_ROW`。
fn row_card(p: &egui::Painter, r: Rect, theme: &Theme, t: f32) {
    panel_card(p, r, R_ROW, fg(row_fill(theme), t), fg(theme.control_border, t));
}

/// 统一容器：填充 + 内侧 1px 描边，圆角走 `R_*` 阶梯。
pub(super) fn panel_card(p: &egui::Painter, r: Rect, radius: u8, fill: Color32, edge: Color32) {
    p.rect_filled(r, egui::CornerRadius::same(radius), fill);
    p.rect_stroke(r, egui::CornerRadius::same(radius), egui::Stroke::new(1.0_f32, edge),
                  egui::StrokeKind::Inside);
}

fn icon_tex(icons: &mut MonoIconCache, vctx: &egui::Context, icon: MonoIcon, px: u32, c: Color32)
    -> Option<egui::TextureHandle> {
    icons.get(vctx, icon, px, c)
}

/// 面板图标缓存上限：64 项，可见行最多三十来个。
const PANEL_ICON_MAX: usize = 64;

/// 路径 → 真实 Windows Shell 图标纹理。`None` 也缓存：坏路径不会每帧重试。
///
/// 超限按最近最少使用淘汰一项：整表清空会让重排中的磁贴图标集体闪没。
#[derive(Default)]
pub struct PanelIconCache {
    items: HashMap<String, (Option<egui::TextureHandle>, u64)>,
    clock: u64,
}

impl PanelIconCache {
    /// `px` 是**绘制**像素；纹理按 2x 采样，缩到 16/24px 才不锯齿。
    fn get(&mut self, ctx: &egui::Context, path: &str, px: u32) -> Option<egui::TextureHandle> {
        let px = px.clamp(10, 64);
        let key = format!("{px}:{}", path.to_ascii_lowercase());
        if self.items.contains_key(&key) {
            self.touch(&key);
            return self.items.get(&key).and_then(|(t, _)| t.clone());
        }
        let src = icon_source(path);
        // 真实路径抽不到图标时改问 Shell 解析名：CLSID、AUMID 与无图标资源的 exe 只有它认。
        let tex = super::shell_icon_from_path(&src, px * 2)
            .or_else(|| super::shell_icon_from_parsing_name(path, px * 2))
            .map(|img| {
                ctx.load_texture(format!("zf-panel-icon-{key}"), img,
                                 egui::TextureOptions::LINEAR)
            });
        self.insert(key, tex.clone());
        tex
    }

    fn insert(&mut self, key: String, tex: Option<egui::TextureHandle>) {
        self.clock = self.clock.wrapping_add(1);
        if self.items.len() >= PANEL_ICON_MAX && !self.items.contains_key(&key) {
            self.evict_oldest();
        }
        self.items.insert(key, (tex, self.clock));
    }

    /// 记一次使用：命中路径与插入路径都要走，淘汰顺序才是真正的时间序。
    fn touch(&mut self, key: &str) {
        self.clock = self.clock.wrapping_add(1);
        let clock = self.clock;
        if let Some(item) = self.items.get_mut(key) { item.1 = clock; }
    }

    /// 淘汰最久没用的一项；清空只会退化成重新取图标，不会画错图标。
    fn evict_oldest(&mut self) {
        let oldest = self.items.iter()
            .min_by_key(|(_, (_, used))| *used)
            .map(|(k, _)| k.clone());
        if let Some(key) = oldest { self.items.remove(&key); }
    }
}

/// 图标的真实来源：`.lnk` 先解析目标，再退回快捷方式自己的图标。
fn icon_source(path: &str) -> std::path::PathBuf {
    let p = std::path::Path::new(path);
    if !crate::shortcut::is_shortcut(p) { return p.to_path_buf(); }
    crate::shortcut::target(p)
        .or_else(|| crate::shortcut::url_icon(p))
        .unwrap_or_else(|| p.to_path_buf())
}

/// 真实 Shell 图标优先，取不到才按扩展名/名字退回 MonoIcon。
#[allow(clippy::too_many_arguments)]
fn path_icon(ui: &mut egui::Ui, pico: &mut PanelIconCache, icons: &mut MonoIconCache,
             label: &str, path: &str, center: Pos2, px: f32, color: Color32, t: f32) {
    if let Some(tex) = pico.get(ui.ctx(), path, px as u32) {
        let r = Rect::from_center_size(center, Vec2::splat(px));
        let uv = Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0));
        ui.painter().image(tex.id(), r, uv, fg(Color32::WHITE, t));
        return;
    }
    let icon = super::icon_for_name(label, path);
    tile_icon(ui, icons, icon, center, px, color, t);
}

/// 面板标题条：标题 + 关闭叉。返回标题条下方的正文矩形。
///
/// 关闭叉**无条件自绘**（两段线），不加载任何图标纹理——纹理没就绪时按钮也
/// 必须在，否则面板关不掉。开始菜单不画标题条，由点击外部关闭。
fn header(ui: &mut egui::Ui, card: Rect, kind: PanelKind, theme: &Theme, t: f32,
          acts: &mut Acts) -> Rect {
    let h = Rect::from_min_size(card.min, Vec2::new(card.width(), HEAD_H));
    let title_r = Rect::from_min_max(h.min, Pos2::new(h.right() - 32.0, h.bottom()));
    ui.painter().with_clip_rect(title_r).text(
        Pos2::new(title_r.left() + 2.0, h.center().y), Align2::LEFT_CENTER, kind.title(),
        FontId::proportional(13.5), fg(theme.text, t),
    );
    let close_r = Rect::from_min_size(
        Pos2::new(h.right() - 26.0, h.top() + 1.0), Vec2::new(26.0, 24.0));
    let id = ui.id().with(("panel-close", kind as u8));
    let resp = ui.interact(close_r, id, Sense::click());
    let hover = hover_t(ui, id, resp.hovered());
    if hover > 0.01 {
        ui.painter().rect_filled(close_r, egui::CornerRadius::same(R_CTRL),
                                 fg(crate::anim::mix(theme.popup, theme.control_hover, hover), t));
    }
    // 按下时叉号缩小一圈：点击有可见反馈。
    let scale = crate::anim::pressed_scale(ui.ctx(), id, resp.is_pointer_button_down_on());
    let c = close_r.center();
    let s = 5.0 * scale;
    let stroke = egui::Stroke::new(1.4_f32, fg(theme.text, t));
    ui.painter().line_segment([Pos2::new(c.x - s, c.y - s), Pos2::new(c.x + s, c.y + s)], stroke);
    ui.painter().line_segment([Pos2::new(c.x + s, c.y - s), Pos2::new(c.x - s, c.y + s)], stroke);
    if resp.clicked() { acts.close = true; }
    Rect::from_min_max(Pos2::new(card.left(), h.bottom() + GAP), card.max)
}

/// 悬停过渡系数 0→1：面板里所有自绘按钮都走它，hover 不是硬切而是渐变。
fn hover_t(ui: &egui::Ui, key: impl std::hash::Hash, hovered: bool) -> f32 {
    crate::anim::fade(ui.ctx(), ("zf-panel-hover", key), hovered, crate::anim::HOVER)
}

/// 一个主题中性色按钮；返回是否被点击。
fn chip(ui: &mut egui::Ui, key: impl std::hash::Hash, r: Rect, label: &str,
        theme: &Theme, t: f32) -> bool {
    let id = ui.id().with(&key);
    let resp = ui.interact(r, id, Sense::click());
    let hover = hover_t(ui, id, resp.hovered());
    let scale = crate::anim::pressed_scale(ui.ctx(), id, resp.is_pointer_button_down_on());
    let rr = crate::anim::scale(r, scale);
    let base = crate::anim::mix(theme.control_bg, theme.control_hover, hover);
    panel_card(ui.painter(), rr, R_CTRL, fg(base, t), fg(theme.control_border, t));
    ui.painter().with_clip_rect(rr.shrink(2.0)).text(
        rr.center(), Align2::CENTER_CENTER, label, FontId::proportional(11.5), fg(theme.text, t));
    resp.clicked()
}

/// 分组标题：裁剪矩形取 `r ∩ ui 裁剪区`，滚动区外的标题不会画到别的区域。
fn section(ui: &egui::Ui, r: Rect, label: &str, color: Color32) {
    let clip = r.intersect(ui.clip_rect());
    ui.painter().with_clip_rect(clip).text(Pos2::new(r.left(), r.center().y), Align2::LEFT_CENTER,
                                           elide(label, 16), FontId::proportional(11.0), color);
}

/// 中性开关：轨道 26×14 贴着 `right` 右对齐；`on` 是 0..1 的过渡值。
fn switch(p: &egui::Painter, right: Pos2, on: f32, theme: &Theme, t: f32, enabled: bool) {
    let on = on.clamp(0.0, 1.0);
    let track = Rect::from_min_size(Pos2::new(right.x - 26.0, right.y - 7.0),
                                    Vec2::new(26.0, 14.0));
    let corner = egui::CornerRadius::same(7);
    let hot = if enabled { theme.accent } else { theme.text_faint };
    p.rect_filled(track, corner, fg(crate::anim::mix(theme.control_bg, hot, on * 0.9), t));
    p.rect_stroke(track, corner, egui::Stroke::new(1.0_f32, fg(theme.control_border, t)),
                  egui::StrokeKind::Inside);
    let cx = track.left() + 7.0 + (track.width() - 14.0) * on;
    p.circle_filled(Pos2::new(cx, track.center().y), 5.0,
                    fg(crate::anim::mix(theme.text, theme.popup, on), t));
}

/// 小图标按钮（开始菜单的用户区/电源区）；按下时图标缩小。
fn icon_button(ui: &mut egui::Ui, key: impl std::hash::Hash, r: Rect, icon: MonoIcon,
               icons: &mut MonoIconCache, theme: &Theme, t: f32) -> bool {
    let id = ui.id().with(&key);
    let resp = ui.interact(r, id, Sense::click());
    let hover = hover_t(ui, id, resp.hovered());
    if hover > 0.01 {
        ui.painter().rect_filled(r, egui::CornerRadius::same(R_CTRL),
                                 fg(crate::anim::mix(theme.popup, theme.control_hover, hover), t));
    }
    let scale = crate::anim::pressed_scale(ui.ctx(), id, resp.is_pointer_button_down_on());
    tile_icon(ui, icons, icon, r.center(), 16.0 * scale, fg(theme.text, t), t);
    resp.clicked()
}


/// 应用列视图状态：字母跳转表、已展开的文件夹、一次性跳转目标。
#[derive(Default)]
pub struct AppsView {
    alphabet: bool,
    expanded: Vec<String>,
    jump: Option<u8>,
}

impl AppsView {
    fn toggle(&mut self, name: &str) {
        match self.expanded.iter().position(|n| n == name) {
            Some(i) => { self.expanded.remove(i); }
            None => self.expanded.push(name.to_owned()),
        }
    }
}

/// 字母格数量：A…Z 之后补一格 `#`，非 ASCII 首字母与数字标点都归它。
const ALPHA_CELLS: usize = 27;

/// 首字母 → 格号；`#` 恒在末位。
fn letter_index(label: &str) -> usize {
    match label.chars().next() {
        Some(c) if c.is_ascii_alphabetic() => c.to_ascii_uppercase() as usize - 'A' as usize,
        _ => ALPHA_CELLS - 1,
    }
}

fn bucket_title(letter: usize) -> String {
    if letter + 1 == ALPHA_CELLS { "#".to_owned() } else { char::from(b'A' + letter as u8).to_string() }
}

/// 一段应用的模型：同一首字母下先文件夹、后根级应用。
struct AppSection<'a> {
    letter: usize,
    folders: Vec<AppFolder<'a>>,
    apps: Vec<&'a AppEntry>,
}

/// 一个文件夹：`open` 是状态，子项出现与否还要看展开进度。
struct AppFolder<'a> {
    name: String,
    apps: Vec<&'a AppEntry>,
    open: bool,
}

impl AppFolder<'_> {
    /// 子项按展开进度出现：进度归零后不占高度，也不可点。
    fn rows(&self, open: f32) -> &[&AppEntry] {
        if open > 0.001 { &self.apps } else { &[] }
    }
}

/// 分段：单字母一段，段内文件夹在前（按名升序）、根级应用在后（按 label 升序）。
/// 搜索模式只走扁平命中，不产生任何段。
fn app_sections<'a>(apps: &'a [AppEntry], expanded: &[String], searching: bool)
    -> Vec<AppSection<'a>> {
    if searching { return Vec::new(); }
    #[derive(Default)]
    struct Bucket<'a> {
        folders: Vec<(String, Vec<&'a AppEntry>)>,
        apps: Vec<&'a AppEntry>,
    }
    let mut buckets: Vec<Bucket<'a>> = (0..ALPHA_CELLS).map(|_| Bucket::default()).collect();
    for app in apps.iter().take(START_LIST_MAX) {
        let bucket = &mut buckets[letter_index(&app.label)];
        if app.group.is_empty() {
            bucket.apps.push(app);
        } else {
            match bucket.folders.iter_mut().find(|(name, _)| *name == app.group) {
                Some((_, items)) => items.push(app),
                None => bucket.folders.push((app.group.clone(), vec![app])),
            }
        }
    }
    buckets.into_iter().enumerate().filter_map(|(letter, mut b)| {
        if b.folders.is_empty() && b.apps.is_empty() { return None; }
        b.folders.sort_by(|x, y| x.0.cmp(&y.0));
        for (_, items) in b.folders.iter_mut() {
            items.sort_by(|x, y| x.label.cmp(&y.label).then_with(|| x.target.cmp(&y.target)));
        }
        b.apps.sort_by(|x, y| x.label.cmp(&y.label).then_with(|| x.target.cmp(&y.target)));
        Some(AppSection {
            letter,
            folders: b.folders.into_iter()
                .map(|(name, apps)| AppFolder {
                    open: expanded.contains(&name),
                    name,
                    apps,
                })
                .collect(),
            apps: b.apps,
        })
    }).collect()
}

/// 哪些字母确实有应用：没有的格子只能是禁用态。
fn letter_has_app(apps: &[AppEntry]) -> [bool; ALPHA_CELLS] {
    let mut out = [false; ALPHA_CELLS];
    for app in apps.iter().take(START_LIST_MAX) { out[letter_index(&app.label)] = true; }
    out
}

/// 第 `i` 个磁贴的矩形：固定 96×96，每行 3 列。
fn tile_cell(origin: Pos2, i: usize) -> Rect { tile_cell_f(origin, i as f32) }

/// 第 `slot` 位（可带小数）的磁贴矩形：拖动让位动画靠小数位插值。
fn tile_cell_f(origin: Pos2, slot: f32) -> Rect {
    let step = START_TILE + START_TILE_GAP;
    let col = slot.rem_euclid(START_TILE_COLS as f32);
    let row = (slot / START_TILE_COLS as f32).floor();
    Rect::from_min_size(
        Pos2::new(origin.x + col * step, origin.y + row * step),
        Vec2::splat(START_TILE),
    )
}

/// 磁贴的稳定键：启动目标小写，与磁盘顺序表、控件 id 共用同一套写法。
fn tile_key(target: &str) -> String { target.to_ascii_lowercase() }

/// 指针在网格里的浮点位置：磁贴以指针为中心跟随，格子内不跳变。
fn slot_at(origin: Pos2, pointer: Pos2) -> f32 {
    let step = START_TILE + START_TILE_GAP;
    let col = ((pointer.x - origin.x - START_TILE * 0.5) / step)
        .clamp(0.0, (START_TILE_COLS - 1) as f32);
    let row = ((pointer.y - origin.y - START_TILE * 0.5) / step).max(0.0);
    row.floor() * START_TILE_COLS as f32 + col
}

/// 指针位置 → 插入位次：按最近格子取整并夹回表内。
fn insert_index(origin: Pos2, pointer: Pos2, n: usize) -> usize {
    if n == 0 { return 0; }
    (slot_at(origin, pointer).round().max(0.0) as usize).min(n - 1)
}

/// 拖动中的位次：把 `from` 抽出来插到 `to`，中间的磁贴整体让一格。
fn shifted_index(i: usize, from: usize, to: usize) -> usize {
    if i == from { return to; }
    if from < to && i > from && i <= to { return i - 1; }
    if to < from && i >= to && i < from { return i + 1; }
    i
}

/// 一次拖动：起点序号与当前插入序号，都以拖动开始那帧的网格为准。
#[derive(Clone, Copy)]
struct TileDrag { from: usize, to: usize }

/// 磁贴顺序与拖动状态：顺序按启动目标持久化，不用序号。
#[derive(Default)]
pub struct TileState {
    order: Vec<String>,
    loaded: bool,
    drag: Option<TileDrag>,
    /// 落位代数与落位项：松手后按它放一次轻微弹回。
    drop: u64,
    drop_key: String,
}

impl TileState {
    /// 首次使用时读磁盘；读到之后不再重读，拖动结果不会被文件里的旧顺序覆盖。
    fn ensure_loaded(&mut self) {
        if self.loaded { return; }
        self.loaded = true;
        self.order = tiles::load_order();
    }
}

/// 开始菜单右列大卡：磁贴与固定项共用同一张，顶边与左列容器对齐。
fn tiles_card(card: Rect) -> Rect {
    let a = start_area(card);
    Rect::from_min_max(Pos2::new(start_list(card).right() + START_COL_GAP, a.top() + START_HEAD_H),
                       a.max)
}

/// 右列大卡的内容矩形：磁贴网格与固定项按 `CARD_PAD` 内缩。
fn tiles_inner(card: Rect) -> Rect { tiles_card(card).shrink(CARD_PAD) }

/// 磁贴区切分：上半固定高度的滚动区，下半「固定任意项」，中间留 GAP。
fn start_right_split(right: Rect) -> (Rect, Rect) {
    let cut = right.bottom() - START_PIN_H - GAP;
    (Rect::from_min_max(right.min, Pos2::new(right.right(), cut)),
     Rect::from_min_max(Pos2::new(right.left(), cut + GAP), right.max))
}

/// 「固定任意项」四件控件：输入框、固定、选择文件、选择文件夹共用右边界。
fn pin_input_rects(pin: Rect) -> (Rect, Rect, Rect, Rect) {
    let (fix_w, h1, h2) = (52.0, 26.0, 24.0);
    let row1 = Rect::from_min_size(Pos2::new(pin.left(), pin.bottom() - h1 - 28.0),
                                   Vec2::new(pin.width(), h1));
    let row2 = Rect::from_min_size(Pos2::new(pin.left(), pin.bottom() - h2),
                                   Vec2::new(pin.width(), h2));
    let input = Rect::from_min_size(row1.min, Vec2::new(row1.width() - fix_w - GAP, h1));
    let fix = Rect::from_min_max(Pos2::new(row1.right() - fix_w, row1.top()), row1.max);
    let half = (row2.width() - GAP) / 2.0;
    let file = Rect::from_min_size(row2.min, Vec2::new(half, h2));
    let folder = Rect::from_min_size(Pos2::new(row2.right() - half, row2.top()), Vec2::new(half, h2));
    (input, fix, file, folder)
}

/// 左列应用行标签：除图标 30 与行尾 4 外整宽可用，溢出靠 clip 截断。
fn start_row_label_rect(row: Rect) -> Rect {
    Rect::from_min_max(Pos2::new(row.left() + 30.0, row.top()),
                       Pos2::new(row.right() - 4.0, row.bottom()))
}

fn tile_icon(ui: &mut egui::Ui, icons: &mut MonoIconCache, icon: MonoIcon,
             center: Pos2, px: f32, color: Color32, t: f32) {
    let Some(tex) = icon_tex(icons, ui.ctx(), icon, (px as u32) * 2, color) else { return };
    let r = Rect::from_center_size(center, Vec2::splat(px));
    let uv = Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0));
    ui.painter().image(tex.id(), r, uv, fg(Color32::WHITE, t));
}

fn user_name() -> String {
    std::env::var("USERNAME").ok().filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "用户".to_string())
}

/// 电源菜单项：首击只进待确认，第二次点击才生成电源命令。
const POWER_ITEMS: [(&str, MonoIcon, &str); 3] = [
    ("关机", MonoIcon::Moon, "/s"),
    ("重启", MonoIcon::Refresh, "/r"),
    ("注销", MonoIcon::Share, "/l"),
];

/// 待确认态行文案；原标签保持不动，确认态只是临时替换。
const POWER_CONFIRM: [&str; 3] = ["确认关机", "确认重启", "确认注销"];
/// 待确认 3 秒没有第二次点击就自动取消。
const POWER_CONFIRM_SECS: f64 = 3.0;
/// 电源弹层几何：宽 132、行高 24、行间 2、内边距 4。
const POWER_MENU_W: f32 = 132.0;
const POWER_MENU_PAD: f32 = 4.0;
const POWER_ITEM_H: f32 = 24.0;
const POWER_ROW_GAP: f32 = 2.0;
/// 电源弹层入场：淡入 + 上浮 4px。
const POWER_ENTER_SECS: f32 = 0.22;
const POWER_RISE_PX: f32 = 8.0;

/// 电源弹层矩形：贴窄轨右侧、底边对齐电源按钮，落在卡片内。
fn power_menu_rect(rail: Rect) -> Rect {
    let n = POWER_ITEMS.len() as f32;
    let h = POWER_MENU_PAD * 2.0 + n * POWER_ITEM_H + (n - 1.0) * POWER_ROW_GAP;
    let bottom = rail_power(rail).bottom() - 4.0;
    Rect::from_min_size(Pos2::new(rail.right() + GAP, bottom - h), Vec2::new(POWER_MENU_W, h))
}

fn power_item_rect(m: Rect, i: usize) -> Rect {
    Rect::from_min_size(
        Pos2::new(m.left() + POWER_MENU_PAD,
                  m.top() + POWER_MENU_PAD + i as f32 * (POWER_ITEM_H + POWER_ROW_GAP)),
        Vec2::new(m.width() - POWER_MENU_PAD * 2.0, POWER_ITEM_H),
    )
}

/// 行文案：待确认行的标签换成「确认关机」这类，超时后自动回到原标签。
fn power_label(i: usize, pending: Option<(usize, f64)>, now: f64) -> &'static str {
    match pending {
        Some((k, t0)) if k == i && now - t0 < POWER_CONFIRM_SECS => POWER_CONFIRM[i],
        _ => POWER_ITEMS[i].0,
    }
}

/// 电源项点击：首击只进入待确认，第二次点击才给出命令。
fn power_step(pending: &mut Option<(usize, f64)>, i: usize, now: f64)
    -> Option<&'static str> {
    let armed = matches!(*pending, Some((k, t0)) if k == i && now - t0 < POWER_CONFIRM_SECS);
    *pending = if armed { None } else { Some((i, now)) };
    if armed { Some(POWER_ITEMS[i].2) } else { None }
}

#[cfg(windows)]
pub(super) fn power_action(mode: &str) -> std::io::Result<()> {
    std::process::Command::new("shutdown").arg(mode).spawn().map(|_| ())
}

#[cfg(not(windows))]
pub(super) fn power_action(_mode: &str) -> std::io::Result<()> {
    Err(std::io::Error::new(std::io::ErrorKind::Unsupported, "当前平台不支持电源操作"))
}

/// 左窄轨：整卡片高。
fn start_rail(card: Rect) -> Rect {
    Rect::from_min_size(card.min, Vec2::new(START_RAIL_W, card.height()))
}

/// 窄轨右侧的内容区：搜索框 + 应用列表 + 磁贴。
fn start_content(card: Rect) -> Rect {
    Rect::from_min_max(Pos2::new(card.left() + START_RAIL_W + 8.0, card.top()), card.max)
}

/// 顶部搜索框：横跨应用列表与磁贴区。
fn start_search(card: Rect) -> Rect {
    let c = start_content(card);
    Rect::from_min_size(c.min, Vec2::new(c.width(), START_SEARCH_H))
}

/// 搜索框下方的两列区。
fn start_area(card: Rect) -> Rect {
    let s = start_search(card);
    Rect::from_min_max(Pos2::new(s.left(), s.bottom() + 8.0),
                       Pos2::new(card.right(), card.bottom()))
}

/// 中间应用列表列。
fn start_list(card: Rect) -> Rect {
    let a = start_area(card);
    Rect::from_min_size(a.min, Vec2::new(START_LIST_W, a.height()))
}

/// 窄轨按钮：距底 `from_bottom` 处的 32×32 方块。
fn rail_btn(rail: Rect, from_bottom: f32) -> Rect {
    Rect::from_center_size(Pos2::new(rail.center().x, rail.bottom() - from_bottom),
                           Vec2::splat(RAIL_BTN))
}

fn rail_start(rail: Rect) -> Rect {
    Rect::from_center_size(Pos2::new(rail.center().x, rail.top() + 8.0 + RAIL_BTN * 0.5),
                           Vec2::splat(RAIL_BTN))
}

fn rail_power(rail: Rect) -> Rect { rail_btn(rail, 8.0 + RAIL_BTN * 0.5) }

fn rail_settings(rail: Rect) -> Rect {
    rail_btn(rail, 8.0 + RAIL_BTN * 1.5 + RAIL_GAP)
}

fn rail_user(rail: Rect) -> Rect {
    rail_btn(rail, 8.0 + RAIL_BTN * 2.5 + RAIL_GAP * 2.0)
}

#[allow(clippy::too_many_arguments)]
fn start_body(
    ui: &mut egui::Ui, card: Rect, a: &mut StartArgs, acts: &mut Acts,
    icons: &mut MonoIconCache, pico: &mut PanelIconCache, theme: &Theme, t: f32,
) {
    let text = fg(theme.text, t);

    // 左窄轨：顶部开始图标，底部头像 / 设置 / 电源竖排。
    let rail = start_rail(card);
    ui.painter().rect_filled(rail, egui::CornerRadius::ZERO, fg(theme.control_bg, t));
    ui.painter().vline(rail.right(), rail.y_range(),
                       egui::Stroke::new(1.0_f32, fg(theme.control_border, t)));
    if icon_button(ui, "zf-rail-start", rail_start(rail), MonoIcon::WinLogo, icons, theme, t) {
        acts.close = true;
    }

    let search_r = start_search(card);
    panel_card(ui.painter(), search_r, R_CELL, fg(theme.control_bg, t),
               fg(theme.control_border, t));
    tile_icon(ui, icons, MonoIcon::Search, Pos2::new(search_r.left() + 16.0, search_r.center().y),
              14.0, fg(theme.text_sub, t), t);
    let search_resp = ui.put(search_r, egui::TextEdit::singleline(a.search)
        .id(egui::Id::new("zf-start-search"))
        .frame(false)
        .margin(egui::Margin { left: 28, right: 6, top: 2, bottom: 2 })
        .hint_text("搜索应用、文件或文件夹")
        .desired_width(search_r.width() - 40.0));
    // 聚焦描边走渐变，不额外续帧。
    let focus = crate::anim::number(ui.ctx(), "zf-start-search-focus",
        if search_resp.has_focus() { 1.0 } else { 0.0 }, crate::anim::NORMAL);
    if focus > 0.01 {
        ui.painter().rect_stroke(search_r.shrink(1.0), egui::CornerRadius::same(R_CELL),
            egui::Stroke::new(1.0_f32,
                fg(crate::anim::mix(theme.control_border, theme.text, focus), t)),
            egui::StrokeKind::Inside);
    }

    let list = launch::matches(a.apps, a.search);
    apps_column(ui, start_list(card), a.view, &list, a.search, a.loaded, pico, icons, theme, t, acts);

    // 头像只有窄轨这一列宽，姓名不挤在这里。
    let user = rail_user(rail);
    let av = Rect::from_center_size(user.center(), Vec2::splat(26.0));
    ui.painter().circle_filled(av.center(), 13.0, fg(theme.control_hover, t));
    let initial = user_name().chars().next().unwrap_or('?').to_uppercase().to_string();
    ui.painter().with_clip_rect(av).text(av.center(), Align2::CENTER_CENTER, initial,
                                         FontId::proportional(12.0), text);
    if icon_button(ui, "zf-rail-settings", rail_settings(rail), MonoIcon::Settings,
                   icons, theme, t) {
        acts.quick = Some("zenfile:settings");
    }
    if icon_button(ui, "zf-rail-power", rail_power(rail), MonoIcon::Moon, icons, theme, t) {
        *a.power_menu = !*a.power_menu;
        // 收起清掉待确认；展开换一代，淡入重放。
        *a.power_pending = None;
        if *a.power_menu { *a.power_gen = a.power_gen.wrapping_add(1); }
    }
    let now = ui.ctx().input(|i| i.time);
    // 待确认 3 秒没有第二次点击：标签自动回到原样。
    if (*a.power_pending).is_some_and(|(_, t0)| now - t0 >= POWER_CONFIRM_SECS) {
        *a.power_pending = None;
    }
    if *a.power_menu {
        let enter = crate::anim::enter(ui.ctx(), ("zf-power-menu", *a.power_gen), 0.0,
                                       POWER_ENTER_SECS);
        let m = crate::anim::rise(power_menu_rect(rail), enter, POWER_RISE_PX);
        let at = t * enter;
        panel_card(ui.painter(), m, R_CELL, fg(theme.popup, at), fg(theme.control_border, at));
        if a.power_pending.is_some() {
            // 待确认会自己超时，指针不动也要续帧。
            ui.ctx().request_repaint_after(Duration::from_millis(100));
        }
        for i in 0..POWER_ITEMS.len() {
            let (icon, label) = (POWER_ITEMS[i].1, power_label(i, *a.power_pending, now));
            let r = power_item_rect(m, i);
            let id = ui.id().with(("zf-power-item", i));
            let resp = ui.interact(r, id, Sense::click());
            let hover = hover_t(ui, id, resp.hovered());
            let scale = crate::anim::pressed_scale(ui.ctx(), id, resp.is_pointer_button_down_on());
            let rr = crate::anim::scale(r, scale);
            if hover > 0.01 {
                ui.painter().rect_filled(rr, egui::CornerRadius::same(R_PILL),
                    fg(crate::anim::mix(theme.control_bg, theme.control_hover, hover), at));
            }
            tile_icon(ui, icons, icon, Pos2::new(rr.left() + 14.0, rr.center().y), 14.0,
                      fg(theme.text, at), at);
            ui.painter().with_clip_rect(rr.shrink(2.0)).text(
                Pos2::new(rr.left() + 28.0, rr.center().y), Align2::LEFT_CENTER, label,
                FontId::proportional(11.5), fg(theme.text, at));
            if resp.clicked() {
                if let Some(mode) = power_step(&mut *a.power_pending, i, now) {
                    acts.power = Some(mode);
                    *a.power_menu = false;
                }
            }
        }
    }

    // 右列整块一张大卡：磁贴与固定项同属一个区块，内容按 CARD_PAD 内缩。
    group_card(ui.painter(), tiles_card(card), theme, t);
    let (tiles_r, pin_r) = start_right_split(tiles_inner(card));
    start_tiles(ui, tiles_r, a.tiles, tiles::system_tiles(), pico, icons, theme, t, acts);
    section(ui, Rect::from_min_size(pin_r.min, Vec2::new(pin_r.width(), 14.0)), "固定任意项",
            fg(theme.text_sub, t));
    let (input, fix, file, folder) = pin_input_rects(pin_r);
    ui.put(input, egui::TextEdit::singleline(a.new_pin)
        .id(egui::Id::new("zf-start-new-pin"))
        .hint_text("文件或文件夹路径")
        .desired_width(input.width() - 12.0));
    if chip(ui, "start-fix", fix, "固定", theme, t) { acts.add_pin = true; }
    if chip(ui, "start-pick-file", file, "选择文件", theme, t) { *a.pick_file = true; }
    if chip(ui, "start-pick-folder", folder, "选择文件夹", theme, t) { *a.pick_folder = true; }
}

/// 应用列：表头 + 列表卡；字母视图覆盖整列，右列磁贴完全不动。
#[allow(clippy::too_many_arguments)]
fn apps_column(ui: &mut egui::Ui, column: Rect, view: &mut AppsView, apps: &[AppEntry],
               search: &str, loaded: bool, pico: &mut PanelIconCache, icons: &mut MonoIconCache,
               theme: &Theme, t: f32, acts: &mut Acts) {
    let searching = !search.trim().is_empty();
    // 搜索模式只列扁平命中，字母视图没有可跳的段。
    if searching { view.alphabet = false; }

    let head = Rect::from_min_size(column.min, Vec2::new(column.width(), START_HEAD_H));
    let label = if searching {
        format!("搜索结果 · {}", apps.len())
    } else {
        format!("所有应用 · {}", apps.len())
    };
    section(ui, head, &label, fg(theme.text_sub, t));

    let card = Rect::from_min_max(Pos2::new(column.left(), head.bottom()), column.max);
    group_card(ui.painter(), card, theme, t);
    let rows = card.shrink(CARD_PAD);
    let has = letter_has_app(apps);
    ui.scope_builder(egui::UiBuilder::new().max_rect(rows), |ui| {
        ui.set_clip_rect(rows);
        egui::ScrollArea::vertical()
            .id_salt("zf-start-apps")
            .auto_shrink([false, false])
            .max_height(rows.height())
            .show(ui, |ui| {
                let w = ui.available_width().max(20.0);
                if apps.is_empty() {
                    empty_apps(ui, w, loaded, fg(theme.text_sub, t));
                    return;
                }
                let mut seq = 0usize;
                if searching {
                    for app in apps {
                        let resp = app_row(ui, Vec2::new(w, START_ROW_H), app, 0.0, 1.0, seq,
                                           rows, pico, icons, theme, t);
                        if resp.clicked() { acts.launch = Some(app.target.clone()); }
                        seq += 1;
                    }
                    return;
                }
                for sec in &app_sections(apps, &view.expanded, searching) {
                    section_head(ui, w, sec, view, theme, t);
                    for f in &sec.folders {
                        let target = if f.open { 1.0 } else { 0.0 };
                        // 高度与内容透明度共用同一进度，收起时行会滑着消失。
                        let open = crate::anim::number(ui.ctx(), ("zf-apps-folder", f.name.as_str()),
                                                       target, crate::anim::NORMAL);
                        if folder_row(ui, w, &f.name, open, icons, theme, t) {
                            view.toggle(&f.name);
                        }
                        seq += 1;
                        for child in f.rows(open) {
                            let resp = app_row(ui, Vec2::new(w, START_ROW_H * open), child, 12.0,
                                               open, seq, rows, pico, icons, theme, t);
                            if resp.clicked() { acts.launch = Some(child.target.clone()); }
                            seq += 1;
                        }
                    }
                    for app in &sec.apps {
                        let resp = app_row(ui, Vec2::new(w, START_ROW_H), app, 0.0, 1.0, seq,
                                           rows, pico, icons, theme, t);
                        if resp.clicked() { acts.launch = Some(app.target.clone()); }
                        seq += 1;
                    }
                }
            });
    });
    alphabet_view(ui, column, view, &has, icons, theme, t);
}

/// 空态：扫描未结束时是「正在扫描」，不是「没有匹配」。
fn empty_apps(ui: &mut egui::Ui, w: f32, loaded: bool, color: Color32) {
    let (r, _) = ui.allocate_exact_size(Vec2::new(w, 40.0), Sense::hover());
    let tip = if loaded { "没有匹配的应用" } else { "正在扫描应用…" };
    ui.painter().with_clip_rect(r).text(r.center(), Align2::CENTER_CENTER, tip,
                                       FontId::proportional(11.5), color);
}

/// 段头：显示单个字母，点击打开字母视图。
fn section_head(ui: &mut egui::Ui, w: f32, sec: &AppSection, view: &mut AppsView,
                theme: &Theme, t: f32) {
    let (r, resp) = ui.allocate_exact_size(Vec2::new(w, START_HEAD_H), Sense::click());
    let hover = hover_t(ui, ("zf-apps-head", sec.letter), resp.hovered());
    if hover > 0.01 {
        ui.painter().rect_filled(r, egui::CornerRadius::same(R_PILL),
            fg(crate::anim::mix(theme.popup, theme.control_hover, hover), t));
    }
    section(ui, r, &bucket_title(sec.letter), fg(theme.text_sub, t));
    if resp.clicked() { view.alphabet = true; }
    // 跳转只触发一次，之后交给滚动区自己的动画。
    if view.jump == Some(sec.letter as u8) {
        ui.scroll_to_rect(r, Some(egui::Align::TOP));
        view.jump = None;
    }
}

/// 一行应用：悬停高亮、强调条、真实图标与标签；`alpha` 是文件夹展开进度。
#[allow(clippy::too_many_arguments)]
fn app_row(ui: &mut egui::Ui, size: Vec2, app: &AppEntry, indent: f32, alpha: f32, seq: usize,
           rows: Rect, pico: &mut PanelIconCache, icons: &mut MonoIconCache, theme: &Theme,
           t: f32) -> egui::Response {
    let (r, resp) = ui.allocate_exact_size(size, Sense::click());
    let a = t * alpha;
    let hover = hover_t(ui, ("zf-start-row", seq), resp.hovered()) * alpha;
    if hover > 0.01 {
        ui.painter().rect_filled(r, egui::CornerRadius::same(R_PILL),
            fg(crate::anim::mix(theme.popup, theme.control_hover, hover), a));
    }
    // 滚动到可视区外的行不取图标：否则整份列表会把 64 项缓存冲掉。
    if rows.intersects(r) {
        // 活动行左侧强调条走渐变，与中性高亮块分层。
        let sel = crate::anim::number(ui.ctx(), ("zf-start-row-sel", seq),
            if resp.hovered() || resp.is_pointer_button_down_on() { 1.0 } else { 0.0 },
            crate::anim::NORMAL) * alpha;
        if sel > 0.01 {
            let bar = Rect::from_min_size(Pos2::new(r.left(), r.top() + 3.0),
                Vec2::new(3.0, (r.height() - 6.0).max(2.0)));
            ui.painter().rect_filled(bar, egui::CornerRadius::same(1),
                fg(crate::anim::mix(theme.control_border, theme.text, sel), a));
        }
        path_icon(ui, pico, icons, &app.label, &app.target,
                  Pos2::new(r.left() + 14.0 + indent, r.center().y), 16.0, fg(theme.text, t), a);
    }
    let lr = start_row_label_rect(r).translate(Vec2::new(indent, 0.0));
    // 字符预算按可用宽度给，宽字形再交给 clip 截住。
    ui.painter().with_clip_rect(lr).text(
        Pos2::new(lr.left(), r.center().y), Align2::LEFT_CENTER,
        elide(&app.label, ((lr.width() / 6.5) as usize).max(8)),
        FontId::proportional(11.5), fg(theme.text, a));
    resp
}

/// 文件夹行：两个箭头按展开进度交叉淡入，点击切换展开。
fn folder_row(ui: &mut egui::Ui, w: f32, name: &str, open: f32,
              icons: &mut MonoIconCache, theme: &Theme, t: f32) -> bool {
    let (r, resp) = ui.allocate_exact_size(Vec2::new(w, START_ROW_H), Sense::click());
    let hover = hover_t(ui, ("zf-apps-folder-row", name), resp.hovered());
    if hover > 0.01 {
        ui.painter().rect_filled(r, egui::CornerRadius::same(R_PILL),
            fg(crate::anim::mix(theme.popup, theme.control_hover, hover), t));
    }
    tile_icon(ui, icons, MonoIcon::FolderOpen, Pos2::new(r.left() + 14.0, r.center().y),
              16.0, theme.text, t);
    let c = Pos2::new(r.right() - 14.0, r.center().y);
    tile_icon(ui, icons, MonoIcon::ChevronRight, c, 12.0, theme.text_sub, t * (1.0 - open));
    tile_icon(ui, icons, MonoIcon::ChevronDown, c, 12.0, theme.text_sub, t * open);
    let lr = start_row_label_rect(r);
    let lr = Rect::from_min_max(lr.min, Pos2::new(lr.right() - 16.0, lr.bottom()));
    ui.painter().with_clip_rect(lr).text(
        Pos2::new(lr.left(), r.center().y), Align2::LEFT_CENTER,
        elide(name, ((lr.width() / 6.5) as usize).max(8)),
        FontId::proportional(11.5), fg(theme.text, t));
    resp.clicked()
}

/// 第 `i` 个字母格的矩形：4 列均分列宽，格高固定 30。
fn alphabet_cell(column: Rect, i: usize) -> Rect {
    let w = (column.width() - ALPHA_GAP * (ALPHA_COLS as f32 - 1.0)) / ALPHA_COLS as f32;
    let col = (i % ALPHA_COLS) as f32;
    let row = (i / ALPHA_COLS) as f32;
    Rect::from_min_size(
        Pos2::new(column.left() + col * (w + ALPHA_GAP),
                  column.top() + ALPHA_BACK_H + row * (ALPHA_CELL_H + ALPHA_GAP)),
        Vec2::new(w, ALPHA_CELL_H))
}

/// 字母视图：覆盖应用列整列，返回行在上，下面 4 列网格排 A…Z 与 `#`。
fn alphabet_view(ui: &mut egui::Ui, column: Rect, view: &mut AppsView,
                 has: &[bool; ALPHA_CELLS], icons: &mut MonoIconCache, theme: &Theme, t: f32) {
    let a = crate::anim::number(ui.ctx(), "zf-apps-alphabet",
                                if view.alphabet { 1.0 } else { 0.0 }, crate::anim::NORMAL);
    if a <= 0.01 { return; }
    let ta = t * a;
    // 整列先铺底色再铺列表卡：字母格之间的缝隙不能透出下面的行。
    ui.painter().rect_filled(column, egui::CornerRadius::ZERO, fg(theme.popup, ta));
    let card = Rect::from_min_max(Pos2::new(column.left(), column.top() + START_HEAD_H),
                                  column.max);
    group_card(ui.painter(), card, theme, ta);

    let back = Rect::from_min_size(column.min, Vec2::new(column.width(), ALPHA_BACK_H));
    let id = ui.id().with("zf-apps-alpha-back");
    let resp = ui.interact(back, id, Sense::click());
    let hover = hover_t(ui, id, resp.hovered());
    if hover > 0.01 {
        ui.painter().rect_filled(back, egui::CornerRadius::same(R_PILL),
            fg(crate::anim::mix(theme.popup, theme.control_hover, hover), ta));
    }
    tile_icon(ui, icons, MonoIcon::ArrowLeft,
              Pos2::new(back.left() + 14.0, back.center().y), 14.0, theme.text, ta);
    ui.painter().with_clip_rect(back).text(
        Pos2::new(back.left() + 30.0, back.center().y), Align2::LEFT_CENTER, "所有应用",
        FontId::proportional(11.5), fg(theme.text, ta));
    if resp.clicked() { view.alphabet = false; }

    for (i, enabled) in has.iter().copied().enumerate() {
        let r = alphabet_cell(column, i);
        let e = crate::anim::enter(ui.ctx(), ("zf-apps-alpha-cell", i), i as f32 * 0.012,
                                   crate::anim::NORMAL);
        let ca = ta * e;
        let id = ui.id().with(("zf-apps-alpha-cell", i));
        let resp = ui.interact(r, id, if enabled { Sense::click() } else { Sense::hover() });
        let hover = if enabled { hover_t(ui, id, resp.hovered()) } else { 0.0 };
        panel_card(ui.painter(), r, R_CELL,
                   fg(crate::anim::mix(theme.control_bg, theme.control_hover, hover), ca),
                   fg(theme.control_border, ca));
        let color = if enabled { theme.text } else { theme.text_faint };
        ui.painter().with_clip_rect(r).text(r.center(), Align2::CENTER_CENTER,
                                          bucket_title(i), FontId::proportional(13.0),
                                          fg(color, ca));
        if enabled && resp.clicked() {
            view.jump = Some(i as u8);
            view.alphabet = false;
        }
    }
}

/// 系统磁贴区：固定 96×96 网格，可拖动排序；没有磁贴就只画空态。
#[allow(clippy::too_many_arguments)]
fn start_tiles(ui: &mut egui::Ui, area: Rect, ts: &mut TileState, system: Vec<(String, String)>,
               pico: &mut PanelIconCache, icons: &mut MonoIconCache, theme: &Theme, t: f32,
               acts: &mut Acts) {
    ts.ensure_loaded();
    let ordered = tiles::apply_order(&ts.order, system);
    ui.scope_builder(egui::UiBuilder::new().max_rect(area), |ui| {
        ui.set_clip_rect(area);
        // 悬浮细条不占布局宽度：网格右边界才能和输入框、按钮对齐成一条线。
        let s = &mut ui.style_mut().spacing.scroll;
        *s = egui::style::ScrollStyle {
            floating: true, floating_width: 4.0, bar_outer_margin: 2.0,
            dormant_handle_opacity: 0.35, ..*s };
        egui::ScrollArea::vertical().id_salt("zf-start-tiles").auto_shrink([false, false])
            .max_height(area.height())
            .show(ui, |ui| {
                let origin = ui.min_rect().min;
                if ordered.is_empty() {
                    empty_tiles(ui, Rect::from_min_size(origin, area.size()), theme, t);
                    return;
                }
                let n = ordered.len();
                let rows = n.div_ceil(START_TILE_COLS);
                ui.set_min_height(rows as f32 * (START_TILE + START_TILE_GAP) - START_TILE_GAP);
                // id 以启动目标为键：重排后磁贴不换身份，拖动状态与动画都跟得住。
                let hits: Vec<egui::Response> = (0..n).map(|i| {
                    ui.interact(tile_cell(origin, i),
                                ui.id().with(("zf-start-tile-hit", tile_key(&ordered[i].1))),
                                Sense::click_and_drag())
                }).collect();
                drag_begin(ts, &hits);
                let released = drag_track(ui, ts, &hits, origin, n);
                draw_tiles(ui, ts, &ordered, &hits, origin, area, pico, icons, theme, t, acts);
                // 落位放在绘制之后：本帧仍按拖动中的位置出图，下一帧才换新顺序。
                if released { drag_commit(ts, &ordered); }
            });
    });
}

/// 拖动起点：按下那一格决定被拖的磁贴与初始插入位。
fn drag_begin(ts: &mut TileState, hits: &[egui::Response]) {
    for (i, resp) in hits.iter().enumerate() {
        if resp.drag_started() { ts.drag = Some(TileDrag { from: i, to: i }); }
    }
}

/// 推进插入位；返回本帧是否松手。松手帧仍保留拖动状态，绘制不受影响。
fn drag_track(ui: &egui::Ui, ts: &mut TileState, hits: &[egui::Response], origin: Pos2,
              n: usize) -> bool {
    let Some(mut drag) = ts.drag else { return false };
    if let Some(p) = ui.ctx().pointer_interact_pos() { drag.to = insert_index(origin, p, n); }
    ts.drag = Some(drag);
    // 松手判定只认被拖那一格：其余格子的 drag_stopped 与本次手势无关。
    hits.get(drag.from).is_some_and(|r| r.drag_stopped() && !r.dragged())
}

/// 落位后的顺序：把第 `from` 项抽出来插到第 `to` 位。
fn reorder_targets(targets: &[String], from: usize, to: usize) -> Vec<String> {
    if targets.is_empty() { return Vec::new(); }
    let mut keys = targets.to_vec();
    let moved = keys.remove(from.min(keys.len() - 1));
    keys.insert(to.min(keys.len()), moved);
    keys
}

/// 落位：按插入位重排、回写磁盘，并给落位项放一次弹回。
fn drag_commit(ts: &mut TileState, ordered: &[(String, String)]) {
    let Some(drag) = ts.drag.take() else { return };
    if ordered.is_empty() { return; }
    let keys = reorder_targets(&ordered.iter().map(|(_, t)| t.clone()).collect::<Vec<_>>(),
                               drag.from, drag.to);
    if keys == ts.order { return; }
    ts.order = keys;
    tiles::save_order(&ts.order);
    ts.drop = ts.drop.wrapping_add(1);
    ts.drop_key = tile_key(&ordered[drag.from.min(ordered.len() - 1)].1);
}

/// 绘制全体磁贴：位置按让位动画的浮点位次算，被拖那一格跟着指针走。
#[allow(clippy::too_many_arguments)]
fn draw_tiles(ui: &mut egui::Ui, ts: &TileState, ordered: &[(String, String)],
              hits: &[egui::Response], origin: Pos2, area: Rect, pico: &mut PanelIconCache,
              icons: &mut MonoIconCache, theme: &Theme, t: f32, acts: &mut Acts) {
    let drag = ts.drag;
    let pointer = ui.ctx().pointer_interact_pos().map(|p| slot_at(origin, p));
    for (i, (label, target)) in ordered.iter().enumerate() {
        let key = tile_key(target);
        let dragged = drag.is_some_and(|d| d.from == i);
        let want = drag.map_or(i as f32, |d| shifted_index(i, d.from, d.to) as f32);
        // 被拖的磁贴按指针实时定位（近乎瞬时收敛），松手后才滑到新格子。
        let slot = match (dragged, pointer) {
            (true, Some(at)) => crate::anim::number(ui.ctx(), ("zf-tile-slot", &key), at, 0.001),
            _ => crate::anim::number(ui.ctx(), ("zf-tile-slot", &key), want, crate::anim::NORMAL),
        };
        // 落位弹回：代数变化那一帧放大一档再收回。
        let bounce = if ts.drop > 0 && key == ts.drop_key {
            crate::anim::pulse(ui.ctx(), ("zf-tile-drop", &key), ts.drop, TILE_DROP_SECS)
        } else { 0.0 };
        let Some(resp) = hits.get(i) else { continue };
        system_tile(ui, pico, icons, &key, i, tile_cell_f(origin, slot), resp, area, label,
                    target, theme, t, acts, dragged, bounce);
    }
}

/// 骨架呼吸相位与是否仍在推进；`start` 是空态首次出现的时刻。
fn breath(now: f64, start: f64) -> (f32, bool) {
    let el = (now - start).max(0.0);
    (((el as f32) * 2.4).sin() * 0.5 + 0.5, el < f64::from(BREATH_SECS))
}

/// 空态：磁贴读不到时只给提示与骨架，不编造磁贴。
fn empty_tiles(ui: &mut egui::Ui, band: Rect, theme: &Theme, t: f32) {
    let p = ui.painter();
    p.with_clip_rect(band).text(Pos2::new(band.left(), band.top() + 10.0), Align2::LEFT_CENTER,
                               "未读取到系统磁贴", FontId::proportional(11.0),
                               fg(theme.text_sub, t));
    if band.height() < 40.0 { return; }
    static START: std::sync::OnceLock<f64> = std::sync::OnceLock::new();
    let now = ui.ctx().input(|i| i.time);
    let (k, busy) = breath(now, *START.get_or_init(|| now));
    if busy { ui.ctx().request_repaint_after(Duration::from_millis(40)); }
    let (a, ghost) = (t * (0.55 + 0.45 * k),
                      crate::anim::mix(theme.popup, theme.control_bg, 0.5 + 0.5 * k));
    let origin = Pos2::new(band.left(), band.top() + 26.0);
    for i in 0..2 * START_TILE_COLS {
        let cell = tile_cell(origin, i);
        if cell.bottom() > band.bottom() { break; }
        p.rect_filled(cell, egui::CornerRadius::same(R_CTRL), fg(ghost, a));
    }
}

/// 单个磁贴：中性方块底、真实图标居中、标签贴底最多两行。
#[allow(clippy::too_many_arguments)]
fn system_tile(ui: &mut egui::Ui, pico: &mut PanelIconCache, icons: &mut MonoIconCache,
               key: &str, seq: usize, r: Rect, resp: &egui::Response, vis: Rect, label: &str,
               target: &str, theme: &Theme, t: f32, acts: &mut Acts, dragged: bool,
               bounce: f32) {
    // 动画 key 与控件 id 分开：磁贴用分配到的 response，不再重复注册同一矩形。
    let hover = hover_t(ui, ("zf-start-tile", key), resp.hovered() || dragged);
    let scale = crate::anim::pressed_scale(ui.ctx(), ("zf-start-tile-press", key),
                                          resp.is_pointer_button_down_on() && !dragged);
    // 入场：按序号错峰淡入，磁贴不会整块跳出。
    let enter = crate::anim::enter(ui.ctx(), ("zf-start-tile-in", key), seq as f32 * 0.020,
                                   ENTER_SECS);
    let a = t * enter;
    // 拖动抬高、落位弹回都只改缩放：磁贴尺寸与网格间距不变。
    let lift = if dragged { 1.0 + TILE_DRAG_LIFT } else { 1.0 + TILE_DROP_LIFT * bounce };
    let rr = crate::anim::scale(r, scale * lift);
    // 滚到边界只剩一道上沿的半块磁贴不画：否则底部留下一条残线。
    let seen = rr.intersect(ui.clip_rect());
    if seen.height() < 10.0 && !dragged { return; }
    if dragged {
        // 拖动中的磁贴带一层浅影，和静止的网格分开。
        ui.painter().rect_filled(rr.expand(2.0).translate(Vec2::new(0.0, 2.0)),
                                 egui::CornerRadius::same(R_CTRL),
                                 fg(Color32::from_black_alpha(70), a));
    }
    let base = tile_base(theme, if dragged { 1.0 } else { hover });
    panel_card(ui.painter(), rr, R_CTRL, fg(base, a), fg(theme.control_border, a));
    // 滚动区外的磁贴不取图标：每帧重取 Shell 图标会让首帧卡上百毫秒。
    // 拖动的磁贴不受这条限制——它此刻可能正好落在判定区外，缺图会被当成图标丢失。
    if dragged || vis.intersects(rr) {
        let fg_color = fg(theme.text, a);
        path_icon(ui, pico, icons, label, target,
                  Pos2::new(rr.center().x, rr.center().y - 10.0), 36.0, fg_color, a);
    }
    let label_r = Rect::from_min_max(
        Pos2::new(rr.left(), rr.bottom() - START_TILE_LABEL_H),
        Pos2::new(rr.right(), rr.bottom() - 2.0));
    paint_tile_label(ui.painter(), label_r, label, fg(theme.text, a));
    // 拖动不触发点击：两者互斥，松手不能顺带启动程序。
    if resp.clicked() && !resp.dragged() { acts.launch = Some(target.to_string()); }
}

/// 磁贴标签排版：最多两行，超长按宽度断字，两行仍放不下才在末尾省略。
fn tile_label_job(label: &str, width: f32, color: Color32) -> egui::text::LayoutJob {
    let mut job = egui::text::LayoutJob::simple(
        label.to_owned(), FontId::proportional(START_TILE_LABEL_FONT), color, width);
    job.wrap.max_rows = 2;
    job.wrap.break_anywhere = true;
    job
}

/// 标签在磁贴底部居中贴底；裁剪矩形即标签区，永远不会压到图标或越出磁贴。
fn paint_tile_label(p: &egui::Painter, area: Rect, label: &str, color: Color32) {
    let galley = p.layout_job(tile_label_job(
        label, area.width() - START_TILE_LABEL_PAD * 2.0, color));
    let pos = Pos2::new(area.center().x - galley.size().x * 0.5, area.bottom() - galley.size().y);
    p.with_clip_rect(area).galley(pos, galley, color);
}

/// 磁贴底色：中性面压在面板底色上一档，视觉主体交给自带颜色的真实图标。
fn tile_base(theme: &Theme, hover: f32) -> Color32 {
    let rest = if theme.dark { 0.075 } else { 0.045 };
    crate::anim::mix(crate::anim::mix(theme.popup, theme.text, rest), theme.text, hover * 0.10)
}


/// 快速设置一格的去向：真实开关，或一个外跳入口。
#[derive(Clone, Copy)]
enum QuickAct {
    /// 打开系统设置页 / 本程序设置页 / 系统投影面板。
    Open(&'static str),
    /// 网络：显示真实连接状态，点击进系统网络设置。
    Net,
    /// 勿扰：本程序自己的通知开关。
    Quiet,
    /// 夜间模式：面板深浅配色。
    Night,
}

/// 控制中心十格：前两行是真实开关，其余是外跳入口。
/// 飞行模式与投影没有公开的 Win32 简易接口，只做系统页外跳。
const QUICK_GRID: [(&str, MonoIcon, QuickAct, &'static str); 10] = [
    ("网络", MonoIcon::Cloud, QuickAct::Net, "系统网络设置"),
    ("蓝牙", MonoIcon::Link, QuickAct::Open("ms-settings:bluetooth"), "系统蓝牙设置"),
    ("勿扰", MonoIcon::EyeOff, QuickAct::Quiet, "新通知不弹出"),
    ("夜间模式", MonoIcon::Moon, QuickAct::Night, "深色 / 浅色配色"),
    ("飞行模式", MonoIcon::Navigation, QuickAct::Open("ms-settings:network-airplanemode"), "系统飞行模式"),
    ("投影", MonoIcon::Maximize, QuickAct::Open("DisplaySwitch.exe"), "系统投影面板"),
    ("系统设置", MonoIcon::Settings, QuickAct::Open("zenfile:settings"), "设置页接管系统项"),
    ("任务栏", MonoIcon::PanelLeft, QuickAct::Open("zenfile:settings"), "布局与图标"),
    ("个性化", MonoIcon::Color, QuickAct::Open("zenfile:settings"), "主题与配色"),
    ("通知", MonoIcon::Spark, QuickAct::Open("zenfile:settings"), "提醒与历史"),
];

/// 控制中心纵向骨架（相对正文顶部）：电池卡、网格上下沿与滑条顶。
///
/// 有电池时电池卡占一块，网格相应变矮；没有电池时这块完全不占位。
#[derive(Clone, Copy, Debug, PartialEq)]
struct CtlMetrics {
    battery_h: f32,
    grid_top: f32,
    grid_bottom: f32,
    sliders_top: f32,
}

fn control_metrics(body_h: f32, battery: bool) -> CtlMetrics {
    let battery_h = if battery { CTL_BATTERY_H + GAP } else { 0.0 };
    let grid_top = battery_h + CTL_SECTION_H + GAP;
    let sliders_h = 2.0 * CTL_SLIDER_ROW;
    let grid_bottom = (body_h - CTL_DENSITY_H - GAP - sliders_h - GAP)
        .max(grid_top + CTL_ROWS as f32 * 48.0);
    CtlMetrics { battery_h, grid_top, grid_bottom, sliders_top: grid_bottom + GAP }
}

/// 快捷格实际绘制区：网格容器内缩 `CARD_PAD`，格与容器边框之间留白。
fn control_cell_area(grid: Rect) -> Rect { grid.shrink(CARD_PAD) }

/// 2 列 × 3 格：按序号算精确矩形，格高平分网格高度（底边贴满，不留洞）。
fn quick_cell_rect(area: Rect, i: usize) -> Rect {
    let rows = CTL_ROWS as f32;
    let w = (area.width() - GAP * (CTL_COLS as f32 - 1.0)) / CTL_COLS as f32;
    let h = (area.height() - GAP * (rows - 1.0)) / rows;
    Rect::from_min_size(
        Pos2::new(area.left() + (i % CTL_COLS) as f32 * (w + GAP),
                  area.top() + (i / CTL_COLS) as f32 * (h + GAP)),
        Vec2::new(w, h),
    )
}

/// 本机网络是否已连上：只读托盘的后台网卡快照。
///
/// `GetIfTable2` 在部分机器上阻塞 3~5 秒，哪怕加了缓存，缓存过期那一帧也会
/// 把面板所在的 UI 线程按住，表现为「面板一打开就未响应」。快照由
/// `trayfly` 的采样线程维护，这里只剩一次加锁读。
fn net_connected() -> bool { super::trayfly::net_online() }

/// 本机是否真有可读的显示亮度：`GetDeviceGammaRamp` 成功且最亮档 > 0。
/// 只缓存成功结果，失败下次重试，避免开机早期探测失败后整场会话不可用。
#[cfg(windows)]
fn brightness_available() -> bool {
    use std::sync::atomic::{AtomicBool, Ordering};
    static OK: AtomicBool = AtomicBool::new(false);
    if OK.load(Ordering::Relaxed) { return true; }
    use windows_sys::Win32::Graphics::Gdi::{GetDC, ReleaseDC};
    use windows_sys::Win32::UI::ColorSystem::GetDeviceGammaRamp;
    let mut data = [0u16; 256 * 3];
    let ok = unsafe {
        let dc = GetDC(std::ptr::null_mut());
        if dc.is_null() { false } else {
            let ok = GetDeviceGammaRamp(dc, data.as_mut_ptr().cast()) != 0;
            ReleaseDC(std::ptr::null_mut(), dc);
            // 红通道第 0 档是黑点，恒为 0；可用性只能看最亮档。
            ok && data[255] > 0
        }
    };
    if ok { OK.store(true, Ordering::Relaxed); }
    ok
}

#[cfg(not(windows))]
fn brightness_available() -> bool { false }

/// 当前亮度百分比（1..=100），读不到返回 0。
fn brightness_now() -> u32 {
    let peak = gamma_peak();
    if peak == 0 { return 0; }
    ((peak as u32 * 100 + 0x7FFF) / 0xFFFF).clamp(1, 100)
}

/// 红通道最亮档：亮度滑条以它相对满量程的比例作为当前值。
#[cfg(windows)]
fn gamma_peak() -> u16 {
    use windows_sys::Win32::Graphics::Gdi::{GetDC, ReleaseDC};
    use windows_sys::Win32::UI::ColorSystem::GetDeviceGammaRamp;
    let mut data = [0u16; 256 * 3];
    unsafe {
        let dc = GetDC(std::ptr::null_mut());
        if dc.is_null() { return 0; }
        let ok = GetDeviceGammaRamp(dc, data.as_mut_ptr().cast()) != 0;
        ReleaseDC(std::ptr::null_mut(), dc);
        if !ok { return 0; }
    }
    data[255]
}

#[cfg(not(windows))]
fn gamma_peak() -> u16 { 0 }

/// 轨道上的横坐标 → 百分比；轨道外的输入被夹到 0/100。
fn pct_at(track: Rect, x: f32) -> u32 {
    let w = track.width().max(1.0);
    (((x - track.left()) / w).clamp(0.0, 1.0) * 100.0).round() as u32
}

/// 滑条文字：不可用时说“不可用”，绝不显示 0% 假值。
fn slider_label(label: &str, pct: u32, enabled: bool) -> String {
    if enabled { format!("{label} {pct}%") } else { format!("{label} 不可用") }
}

/// 相对亮度：只用于对比度断言，不做感知曲线校正。
fn luma(c: Color32) -> f32 {
    (0.2126 * c.r() as f32 + 0.7152 * c.g() as f32 + 0.0722 * c.b() as f32) / 255.0
}

/// 未填充轨道：控件面色抬到比面板底色亮一档，深色主题也看得出轨道；
/// 禁用态向边框色收一档，轨道变闷，与可用态一眼分开。
fn slider_track_bg(theme: &Theme, enabled: bool) -> Color32 {
    let base = if luma(theme.control_bg) > luma(theme.popup) + 0.004 { theme.control_bg }
               else { crate::anim::mix(theme.control_border, theme.control_bg, 0.25) };
    if enabled { base } else { crate::anim::mix(theme.popup, theme.control_border, 0.30) }
}

struct SliderOut { value: Option<u32>, switched: bool }

/// 滑条行：可拖拽/可点击的轨道，右侧可挂一个真实开关（音量静音）。
/// 轨道填充与把手位置都带缓动，拖拽时立即跟随。
#[allow(clippy::too_many_arguments)]
fn slider_row(ui: &mut egui::Ui, key: impl std::hash::Hash, r: Rect, label: &str, pct: u32,
              switch_on: Option<bool>, enabled: bool, theme: &Theme, t: f32) -> SliderOut {
    let id = ui.id().with(&key);
    let mut out = SliderOut { value: None, switched: false };
    // 行卡上下各留 1px：相邻两行之间才有可见缝隙，行高不变。
    row_card(ui.painter(), r.shrink2(Vec2::new(0.0, 1.0)), theme, t);
    let color = fg(if enabled { theme.text } else { theme.text_faint }, t);
    ui.painter().with_clip_rect(r).text(
        Pos2::new(r.left() + SLIDER_PAD, r.center().y), Align2::LEFT_CENTER,
        slider_label(label, pct, enabled), FontId::proportional(10.5), color);

    let sw_w = if switch_on.is_some() { 36.0 } else { 0.0 };
    let label_w = 68.0;
    let track = Rect::from_min_size(Pos2::new(r.left() + SLIDER_PAD + label_w, r.center().y - 3.0),
                                    Vec2::new((r.width() - label_w - sw_w - SLIDER_PAD - 10.0).max(24.0), 6.0));
    if let Some(on) = switch_on {
        let sid = id.with("switch");
        let hit = Rect::from_center_size(Pos2::new(r.right() - 13.0, r.center().y),
                                        Vec2::new(34.0, 24.0));
        let sresp = ui.interact(hit, sid, Sense::click());
        let on_t = crate::anim::number(ui.ctx(), sid, if on { 1.0 } else { 0.0 }, crate::anim::NORMAL);
        switch(ui.painter(), Pos2::new(r.right() - 2.0, r.center().y), on_t, theme, t, true);
        if sresp.clicked() { out.switched = true; }
    }
    let (corner, base) = (egui::CornerRadius::same(R_BAR), fg(slider_track_bg(theme, enabled), t));
    ui.painter().rect_filled(track, corner, base);
    ui.painter().rect_stroke(track, corner, egui::Stroke::new(1.0_f32, fg(theme.control_border, t)),
                             egui::StrokeKind::Inside);
    if !enabled { return out; }

    let hit = Rect::from_min_max(track.min - Vec2::new(6.0, 9.0),
                                 track.max + Vec2::new(6.0, 9.0));
    let resp = ui.interact(hit, id, Sense::click_and_drag());
    if resp.dragged() || resp.clicked() {
        if let Some(p) = resp.interact_pointer_pos() { out.value = Some(pct_at(track, p.x)); }
    }
    let a = crate::anim::number(ui.ctx(), id.with("fill"),
                               pct as f32 / 100.0, crate::anim::HOVER).clamp(0.0, 1.0);
    let hover = hover_t(ui, id.with("hover"), resp.hovered() || resp.dragged());
    // 填充段恒定用强调色：静息时就与未填充轨道、滑杆三段分明。
    let head = crate::anim::mix(theme.accent, theme.text, hover * 0.3);
    ui.painter().rect_filled(
        Rect::from_min_size(track.min, Vec2::new(track.width() * a, track.height())),
        egui::CornerRadius::same(R_BAR), fg(head, t));
    ui.painter().circle_filled(Pos2::new(track.left() + track.width() * a, track.center().y),
                               5.0, fg(theme.text, t));
    out
}

#[allow(clippy::too_many_arguments)]
fn control_body(ui: &mut egui::Ui, body: Rect, density: Density, acts: &mut Acts,
                icons: &mut MonoIconCache, theme: &Theme, t: f32) {
    let sub = fg(theme.text_sub, t);
    let vol = super::quick::volume_percent();
    let bri_now = brightness_now();
    let bri_ok = bri_now > 0 && brightness_available();
    let bri = if bri_ok { bri_now } else { 0 };
    let battery = super::quick::battery();
    let geo = control_metrics(body.height(), battery.is_some());

    // 电池卡片：本机没有电池时整块不画，也不占位。
    if let Some(b) = &battery {
        battery_card(ui, Rect::from_min_size(body.min,
                                             Vec2::new(body.width(), CTL_BATTERY_H)),
                     b, theme, t);
    }
    let label_r = Rect::from_min_size(
        Pos2::new(body.left(), body.top() + geo.battery_h),
        Vec2::new(body.width(), CTL_SECTION_H));
    section(ui, label_r, "快速设置", sub);

    let grid = Rect::from_min_max(Pos2::new(body.left(), body.top() + geo.grid_top),
                                  Pos2::new(body.right(), body.top() + geo.grid_bottom));
    group_card(ui.painter(), grid, theme, t);
    let cells = control_cell_area(grid);
    let net_on = net_connected();
    for (i, (label, icon, act, note)) in QUICK_GRID.iter().enumerate() {
        let on = match act {
            QuickAct::Net => Some(net_on),
            QuickAct::Quiet => Some(super::quick::notify_quiet()),
            QuickAct::Night => Some(super::quick::dark_mode()),
            QuickAct::Open(_) => None,
        };
        if !quick_cell(ui, icons, i, quick_cell_rect(cells, i), label, *icon, note, on,
                       theme, t) {
            continue;
        }
        match act {
            QuickAct::Open(uri) => acts.quick = Some(uri),
            QuickAct::Net => acts.quick = Some("ms-settings:network"),
            QuickAct::Quiet => acts.quiet = true,
            QuickAct::Night => acts.night = true,
        }
    }

    let y = body.top() + geo.sliders_top;
    let vol_r = Rect::from_min_size(Pos2::new(body.left(), y),
                                    Vec2::new(body.width(), CTL_SLIDER_ROW));
    let out = slider_row(ui, "zf-ctl-vol", vol_r, "音量", vol, Some(vol == 0), true, theme, t);
    if let Some(v) = out.value { super::quick::set_volume_percent(v); }
    if out.switched { acts.volume = true; }

    let bri_r = Rect::from_min_size(Pos2::new(body.left(), y + CTL_SLIDER_ROW),
                                    Vec2::new(body.width(), CTL_SLIDER_ROW));
    if let Some(v) = slider_row(ui, "zf-ctl-bri", bri_r, "亮度", bri, None, bri_ok, theme, t).value {
        super::quick::set_brightness_percent(v);
    }

    // 底部：任务栏布局（两档等宽，选中与悬停都带过渡）
    let density_label = Rect::from_min_size(Pos2::new(body.left(), body.bottom() - CTL_DENSITY_H),
                                            Vec2::new(body.width(), 14.0));
    section(ui, density_label, "任务栏布局", sub);
    let row_y = body.bottom() - 26.0;
    let half_w = (body.width() - GAP) / 2.0;
    for (i, d) in [Density::Compact, Density::Full].iter().enumerate() {
        let label = match d { Density::Compact => "小图标", Density::Full => "标准" };
        let r = Rect::from_min_size(Pos2::new(body.left() + i as f32 * (half_w + GAP), row_y),
                                    Vec2::new(half_w, 26.0));
        let id = ui.id().with(("zf-control-density", i));
        let resp = ui.interact(r, id, Sense::click());
        let hover = hover_t(ui, id, resp.hovered());
        let scale = crate::anim::pressed_scale(ui.ctx(), id, resp.is_pointer_button_down_on());
        let sel = crate::anim::number(ui.ctx(), ("zf-control-sel", i),
                                      if density == *d { 1.0 } else { 0.0 }, crate::anim::NORMAL);
        let base = crate::anim::mix(theme.control_bg, theme.control_hover, sel.max(hover * 0.7));
        let rr = crate::anim::scale(r, scale);
        panel_card(ui.painter(), rr, R_CTRL, fg(base, t), fg(theme.control_border, t));
        ui.painter().with_clip_rect(rr.shrink(3.0)).text(
            rr.center(), Align2::CENTER_CENTER, label, FontId::proportional(11.5), fg(theme.text, t));
        if resp.clicked() { acts.density = Some(*d); }
    }
}

/// 电池卡片：电量条 + 百分比 + 状态文字；电量变化与入场都带缓动。
fn battery_card(ui: &mut egui::Ui, r: Rect, b: &super::quick::Battery, theme: &Theme, t: f32) {
    // 入场淡入：面板整体淡入之外，卡片自己再补一层，避免和网格同帧跳出。
    let enter = crate::anim::enter(ui.ctx(), "zf-ctl-battery", 0.0, ENTER_SECS);
    let a = t * enter;
    group_card(ui.painter(), r, theme, t);
    let low = b.percent <= 20 && !b.ac;
    let ink = if b.charging || b.ac { theme.accent }
              else if low { theme.danger } else { theme.text };
    let gauge = Rect::from_min_size(Pos2::new(r.left() + 16.0, r.center().y - 7.0),
                                    Vec2::new(30.0, 14.0));
    super::trayicons::paint_battery(ui.ctx(), ui.painter(), gauge, b.percent, fg(ink, a), a,
                                    "zf-ctl-battery-fill");
    ui.painter().with_clip_rect(r.shrink(4.0)).text(
        Pos2::new(gauge.right() + 12.0, r.center().y), Align2::LEFT_CENTER,
        format!("{}%", b.percent), FontId::proportional(17.0), fg(theme.text, a));
    ui.painter().with_clip_rect(r.shrink(4.0)).text(
        Pos2::new(r.right() - 14.0, r.center().y), Align2::RIGHT_CENTER,
        super::quick::battery_text(b), FontId::proportional(10.5), fg(theme.text_sub, a));
}

/// 一个快捷开关格：图标 + 标题 + 状态行；有真实状态时右侧画开关。
#[allow(clippy::too_many_arguments)]
fn quick_cell(ui: &mut egui::Ui, icons: &mut MonoIconCache, i: usize, r: Rect, label: &str,
              icon: MonoIcon, note: &str, on: Option<bool>, theme: &Theme, t: f32) -> bool {
    let id = ui.id().with(("zf-quick-cell", i));
    let resp = ui.interact(r, id, Sense::click());
    let hover = hover_t(ui, id, resp.hovered());
    let scale = crate::anim::pressed_scale(ui.ctx(), id, resp.is_pointer_button_down_on());
    // 状态切换本身也是动画：不会瞬间跳色。
    let on_t = crate::anim::number(ui.ctx(), ("zf-quick-on", i),
                                  on.map_or(0.0, |v| if v { 1.0 } else { 0.0 }),
                                  crate::anim::NORMAL);
    let rr = crate::anim::scale(r, scale);
    let base = crate::anim::mix(theme.control_bg, theme.control_hover, hover);
    let fill = if on.is_some() { crate::anim::mix(base, theme.accent, on_t * 0.16) } else { base };
    panel_card(ui.painter(), rr, R_CELL, fg(fill, t), fg(theme.control_border, t));
    let ty = rr.top() + 34.0;
    tile_icon(ui, icons, icon, Pos2::new(rr.left() + 24.0, ty), 20.0, fg(theme.text, t), t);
    let text_r = Rect::from_min_max(Pos2::new(rr.left() + 44.0, ty - 10.0),
                                    Pos2::new(rr.right() - 46.0, ty + 10.0));
    ui.painter().with_clip_rect(text_r).text(
        Pos2::new(text_r.left(), ty), Align2::LEFT_CENTER, elide(label, 6),
        FontId::proportional(12.0), fg(theme.text, t));
    match on {
        Some(_) => switch(ui.painter(), Pos2::new(rr.right() - 14.0, ty), on_t, theme, t, true),
        // 占位入口不画假开关，用箭头表示“打开设置”。
        None => tile_icon(ui, icons, MonoIcon::ChevronRight, Pos2::new(rr.right() - 16.0, ty),
                          12.0, fg(theme.text_faint, t), t),
    }
    let note_r = Rect::from_min_max(Pos2::new(rr.left() + 16.0, rr.bottom() - 26.0),
                                    Pos2::new(rr.right() - 14.0, rr.bottom() - 8.0));
    ui.painter().with_clip_rect(note_r).text(
        Pos2::new(note_r.left(), note_r.center().y), Align2::LEFT_CENTER, elide(note, 12),
        FontId::proportional(10.0), fg(theme.text_sub, t));
    resp.clicked()
}


fn notify_list_height(body_h: f32) -> f32 {
    (body_h - NOTIFY_DATE_H - GAP - NOTIFY_FOOT_H - GAP).max(48.0)
}

/// 清空离场系数：1 正常显示，0 已淡出完；非离场帧顺手复位进度。
fn clear_leave(ui: &egui::Ui, leaving: bool) -> f32 {
    let p = crate::anim::since_change(ui.ctx(), "zf-notify-leave", leaving, NOTIFY_CLEAR_SECS);
    if leaving { 1.0 - p } else { 1.0 }
}

/// 离场计时：到点返回 true（历史此刻才真正清掉），否则继续等。
fn clear_step(pending: &mut Option<f64>, now: f64) -> bool {
    if matches!(*pending, Some(t0) if now - t0 >= NOTIFY_CLEAR_SECS as f64) {
        *pending = None;
        return true;
    }
    false
}

/// 最近 n 条的卡片高度：条数少时单条拉高，列表始终填满（不留空洞）。
fn notify_item_h(list_h: f32, n: usize) -> f32 {
    let n = n.max(1) as f32;
    ((list_h - GAP * (n - 1.0)) / n).clamp(44.0, list_h)
}

fn weekday_cn(d: chrono::Weekday) -> &'static str {
    use chrono::Weekday::*;
    match d { Mon => "周一", Tue => "周二", Wed => "周三", Thu => "周四",
              Fri => "周五", Sat => "周六", Sun => "周日" }
}

fn notify_body(ui: &mut egui::Ui, body: Rect, acts: &mut Acts, icons: &mut MonoIconCache,
               theme: &Theme, t: f32, leaving: bool) {
    let text = fg(theme.text, t);
    let sub = fg(theme.text_sub, t);
    let faint = fg(theme.text_faint, t);
    let now = chrono::Local::now();
    let leave = clear_leave(ui, leaving);

    let date_r = Rect::from_min_size(body.min, Vec2::new(body.width(), NOTIFY_DATE_H));
    ui.painter().with_clip_rect(date_r).text(
        Pos2::new(date_r.left(), date_r.center().y), Align2::LEFT_CENTER,
        format!("{} {}", now.format("%m月%d日"), weekday_cn(now.weekday())),
        FontId::proportional(12.0), text);
    ui.painter().with_clip_rect(date_r).text(
        Pos2::new(date_r.right(), date_r.center().y), Align2::RIGHT_CENTER,
        now.format("%H:%M").to_string(), FontId::proportional(12.0), sub);

    let list_h = notify_list_height(body.height());
    let list = Rect::from_min_size(Pos2::new(body.left(), date_r.bottom() + GAP),
                                   Vec2::new(body.width(), list_h));
    group_card(ui.painter(), list, theme, t);
    let inner = list.shrink(CARD_PAD);
    // 系统通知 + 自有通知合并按时间倒序；勿扰只压浮层，不影响读取历史。
    let quiet = super::quick::notify_quiet();
    let items = crate::notify::rows(NOTIFY_ITEMS_MAX);
    let unauthed = !crate::notify::access_granted();
    let (auth_r, inner) = if unauthed { split_auth(inner) } else { (None, inner) };
    if let Some(r) = auth_r { auth_banner(ui, r, acts, theme, t); }
    let mut n = items.len().min(NOTIFY_ITEMS_MAX);
    if unauthed { n = n.min(2); }
    if n == 0 {
        // 空态：占满列表区，不留空洞。
        let (title, hint) = if quiet {
            ("勿扰模式已开启", "关闭勿扰后恢复提示弹窗")
        } else {
            ("暂无通知", "系统通知与操作提醒都会列在这里")
        };
        tile_icon(ui, icons, if quiet { MonoIcon::Moon } else { MonoIcon::Info },
                  Pos2::new(inner.center().x, inner.center().y - 16.0), 20.0, faint, t);
        ui.painter().with_clip_rect(inner).text(
            Pos2::new(inner.center().x, inner.center().y + 8.0), Align2::CENTER_CENTER,
            title, FontId::proportional(12.0), sub);
        ui.painter().with_clip_rect(inner).text(
            Pos2::new(inner.center().x, inner.center().y + 26.0), Align2::CENTER_CENTER,
            hint, FontId::proportional(10.0), faint);
    } else {
        let item_h = notify_item_h(inner.height(), n);
        for (i, row) in items.iter().take(n).enumerate() {
            notify_row(ui, row, i, item_h, inner, acts, icons, theme, t, leave);
        }
    }

    let foot_y = body.bottom() - NOTIFY_FOOT_H;
    if chip(ui, "notify-clear", Rect::from_min_size(Pos2::new(body.left(), foot_y),
                                                    Vec2::new(60.0, NOTIFY_FOOT_H)),
            "清空", theme, t) {
        acts.clear = true;
    }
    let more_w = 84.0;
    if chip(ui, "notify-more", Rect::from_min_size(
            Pos2::new(body.right() - more_w, foot_y), Vec2::new(more_w, NOTIFY_FOOT_H)),
            "查看全部", theme, t) {
        acts.quick = Some("zenfile:settings");
    }
}

/// 未授权横幅从列表顶部切走一条，其余空间留给通知行。
fn split_auth(inner: Rect) -> (Option<Rect>, Rect) {
    let h = NOTIFY_AUTH_H.min(inner.height() - 44.0);
    if h < 24.0 { return (None, inner); }
    let auth = Rect::from_min_max(inner.min, Pos2::new(inner.right(), inner.top() + h));
    let rest = Rect::from_min_max(Pos2::new(inner.left(), auth.bottom() + GAP), inner.max);
    (Some(auth), rest)
}

/// 读取授权横幅：未询问给「授权」，已被拒绝则引导去系统设置。
fn auth_banner(ui: &mut egui::Ui, r: Rect, acts: &mut Acts, theme: &Theme, t: f32) {
    let denied = crate::notify::access_denied();
    let (title, hint, btn, key) = if denied {
        ("系统通知读取未授权", "在系统设置里允许读取通知", "系统设置", "notify-auth-denied")
    } else {
        ("需要授权才能读取系统通知", "授权后这里列出全部系统通知", "授权", "notify-auth-grant")
    };
    panel_card(ui.painter(), r, R_ROW,
               fg(crate::anim::mix(theme.control_bg, theme.accent, 0.12), t),
               fg(theme.control_border, t));
    let btn_r = Rect::from_min_size(Pos2::new(r.right() - 74.0, r.center().y - 13.0),
                                    Vec2::new(66.0, 26.0));
    let text_r = Rect::from_min_max(Pos2::new(r.left() + 10.0, r.top() + 3.0),
                                    Pos2::new(btn_r.left() - 8.0, r.bottom() - 3.0));
    ui.painter().with_clip_rect(text_r).text(
        Pos2::new(text_r.left(), text_r.top() + 9.0), Align2::LEFT_CENTER,
        elide(title, 18), FontId::proportional(11.0), fg(theme.text, t));
    ui.painter().with_clip_rect(text_r).text(
        Pos2::new(text_r.left(), text_r.bottom() - 9.0), Align2::LEFT_CENTER,
        elide(hint, 20), FontId::proportional(10.0), fg(theme.text_faint, t));
    if chip(ui, key, btn_r, btn, theme, t) {
        if denied { acts.quick = Some("ms-settings:notifications"); } else { acts.grant = true; }
    }
}

/// 一行通知：应用名 + 时间 / 标题 / 正文；系统通知点击即逐条移除。
#[allow(clippy::too_many_arguments)]
fn notify_row(ui: &mut egui::Ui, row: &crate::notify::Row, i: usize, item_h: f32,
              inner: Rect, acts: &mut Acts, icons: &mut MonoIconCache, theme: &Theme,
              t: f32, leave: f32) {
    let slot = Rect::from_min_size(
        Pos2::new(inner.left(), inner.top() + i as f32 * (item_h + GAP)),
        Vec2::new(inner.width(), item_h));
    // 身份取系统 id / 时间 / 标题：新到达的一条在顶部渐入，并从上方落定。
    let enter = crate::anim::enter(ui.ctx(),
        ("zf-notify-item", row.sys_id, &row.stamp, &row.title), i as f32 * 0.03, 0.18);
    let r = slot.translate(Vec2::new(0.0, -(1.0 - enter) * NOTIFY_SLIDE_PX));
    let a = t * enter * leave.powf(1.0 + i as f32 * 1.5);
    let bg = if row.error {
        crate::anim::mix(theme.control_bg, theme.danger, 0.18)
    } else { row_fill(theme) };
    panel_card(ui.painter(), r, R_CELL, fg(bg, a), fg(theme.control_border, a));
    let icon = if row.error { MonoIcon::Info } else { MonoIcon::Spark };
    tile_icon(ui, icons, icon, Pos2::new(r.left() + 18.0, r.top() + 24.0), 14.0,
              fg(theme.text_sub, a), a);
    let left = r.left() + 32.0;
    let head = Rect::from_min_max(Pos2::new(left, r.top() + 3.0),
                                  Pos2::new(r.right() - 76.0, r.top() + 19.0));
    let stamp_r = Rect::from_min_max(Pos2::new(r.right() - 74.0, r.top() + 3.0),
                                     Pos2::new(r.right() - 10.0, r.top() + 19.0));
    let title_r = Rect::from_min_max(Pos2::new(left, r.top() + 17.0),
                                     Pos2::new(r.right() - 10.0, r.top() + 35.0));
    ui.painter().with_clip_rect(head).text(
        Pos2::new(head.left(), head.center().y), Align2::LEFT_CENTER,
        elide(&row.app, 20), FontId::proportional(10.0), fg(theme.text_faint, a));
    ui.painter().with_clip_rect(stamp_r).text(
        Pos2::new(stamp_r.right(), stamp_r.center().y), Align2::RIGHT_CENTER,
        elide(&row.stamp, 12), FontId::proportional(9.5), fg(theme.text_faint, a));
    ui.painter().with_clip_rect(title_r).text(
        Pos2::new(title_r.left(), title_r.center().y), Align2::LEFT_CENTER,
        elide(&row.title, 26), FontId::proportional(11.5), fg(theme.text, a));
    // 正文只在行高够时出现：矮行保证不压标题。
    if !row.body.is_empty() && slot.height() >= 52.0 {
        let body_r = Rect::from_min_max(Pos2::new(left, r.bottom() - 19.0),
                                        Pos2::new(r.right() - 10.0, r.bottom() - 3.0));
        ui.painter().with_clip_rect(body_r).text(
            Pos2::new(body_r.left(), body_r.center().y), Align2::LEFT_CENTER,
            elide(&row.body, 34), FontId::proportional(10.0), fg(theme.text_sub, a));
    }
    // 系统通知点击即逐条移除；自有通知靠「清空」清理历史。
    if let Some(id) = row.sys_id {
        let resp = ui.interact(slot, ui.id().with(("zf-notify-dismiss", id)), Sense::click());
        if resp.hovered() { ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand); }
        if resp.clicked() { acts.dismiss = Some(id); }
    }
}

fn elide(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars { return s.to_owned(); }
    let mut out: String = s.chars().take(max_chars.saturating_sub(1)).collect();
    out.push('…');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app(s: &str) -> AppEntry {
        AppEntry { label: s.into(), target: s.into(), group: String::new() }
    }

    /// 带文件夹来源的夹具：`group` 为空表示直接放在 Programs 根下。
    fn grouped(s: &str, group: &str) -> AppEntry {
        AppEntry { label: s.into(), target: s.into(), group: group.into() }
    }

    /// 面板外框与正文矩形（与 `show` 内的算法一致）。
    fn bounds(kind: PanelKind) -> (Rect, Rect) {
        let full = Rect::from_min_size(Pos2::ZERO, Vec2::new(panel_w(kind), panel_h(kind)));
        let card = full.shrink(PAD);
        // 开始菜单没有标题条，正文就是整张卡片。
        let body = if kind == PanelKind::Start {
            card
        } else {
            Rect::from_min_max(Pos2::new(card.left(), card.top() + HEAD_H + GAP), card.max)
        };
        (full, body)
    }

    #[test]
    fn toggle_closes_same_panel() {
        let mut s = PanelState::default();
        s.toggle(PanelKind::Start);
        assert_eq!(s.open, Some(PanelKind::Start));
        s.toggle(PanelKind::Start);
        assert_eq!(s.open, None);
    }

    #[test]
    fn toggle_switches_panel() {
        let mut s = PanelState::default();
        s.toggle(PanelKind::Start);
        s.toggle(PanelKind::Control);
        assert_eq!(s.open, Some(PanelKind::Control));
        assert_eq!(s.shown, Some(PanelKind::Control));
    }

    #[test]
    fn close_clears_open() {
        let mut s = PanelState::default();
        s.toggle(PanelKind::Notify);
        s.close();
        assert_eq!(s.open, None);
        assert_eq!(s.shown, Some(PanelKind::Notify), "淡出期间视口仍要显示");
    }

    /// 三块面板互斥：任何时刻只有一个 open，也只有一个 shown。
    #[test]
    fn panels_are_mutually_exclusive() {
        let mut s = PanelState::default();
        for k in [PanelKind::Start, PanelKind::Control, PanelKind::Notify, PanelKind::Start] {
            s.toggle(k);
            assert_eq!(s.open, Some(k));
            assert_eq!(s.shown, Some(k));
            let opens = ALL.iter().filter(|x| s.open == Some(**x)).count();
            assert_eq!(opens, 1);
        }
    }

    /// 关闭必须经过淡出帧才隐藏视口：直接隐藏会闪一次未绘制的交换链。
    #[test]
    fn panel_fades_out_before_hiding() {
        let ctx = egui::Context::default();
        let mut st = PanelState::default();
        st.toggle(PanelKind::Notify);
        let frame = |ctx: &egui::Context, t: f64, st: &mut PanelState| {
            let mut alive = false;
            let input = egui::RawInput { time: Some(t), ..Default::default() };
            let _ = ctx.run(input, |c| alive = tick(c, st));
            alive
        };
        assert!(frame(&ctx, 0.0, &mut st));
        assert!(frame(&ctx, 0.30, &mut st));
        assert!(st.alpha > 0.99, "alpha={}", st.alpha);
        st.close();
        assert!(frame(&ctx, 0.34, &mut st), "淡出首帧视口必须还在");
        assert!(frame(&ctx, 0.40, &mut st), "淡出中视口必须还在");
        let fading = st.alpha;
        assert!(fading > 0.0 && fading < 1.0, "alpha={fading}");
        assert!(frame(&ctx, 0.44, &mut st), "淡出末段视口还在");
        assert!(frame(&ctx, 0.60, &mut st), "淡出后还要渲染一帧 want=false 才能隐藏");
        assert!(!frame(&ctx, 0.62, &mut st), "淡出结束必须隐藏");
        assert!(st.shown.is_none());
    }

    #[test]
    fn elides_long_labels() {
        let s = "很长的标题".repeat(10);
        assert!(elide(&s, 12).ends_with('…'));
    }

    /// 空态骨架呼吸只在前 2 秒推进，之后停止请求重绘。
    #[test]
    fn skeleton_breath_settles() {
        assert!(breath(0.0, 0.0).1, "入场首帧必须推进");
        assert!(breath(1.5, 0.0).1, "2 秒内继续呼吸");
        assert!(!breath(f64::from(BREATH_SECS) + 0.5, 0.0).1, "到点停止重绘");
        for now in [0.0, 0.3, 0.9, 5.0] {
            let (k, _) = breath(now, 0.0);
            assert!((0.0..=1.0).contains(&k), "相位必须在 0..1：{k}");
        }
    }

    /// 磁贴标签折成两行：常见长程序名不再被截断，两行仍放不下才省略且不越界。
    #[test]
    fn tile_labels_wrap_to_two_rows() {
        let ctx = egui::Context::default();
        crate::theme::configure_fonts(&ctx);
        let _ = ctx.run(egui::RawInput::default(), |_| {});
        let max_w = START_TILE - START_TILE_LABEL_PAD * 2.0;
        let layout = |text: &str| ctx.fonts(|f| f.layout_job(
            tile_label_job(text, max_w, Color32::WHITE)));
        if layout("mm").size().x <= 0.0 { return; }
        let inline = layout("HiBitUninstaller");
        assert!(inline.rows.len() <= 2, "两行内必须排完：{} 行", inline.rows.len());
        assert!(!inline.elided, "两行放得下就不能省略：{}", inline.text());
        assert!(inline.size().x <= max_w, "标签宽 {} 越出磁贴", inline.size().x);
        assert!(inline.size().y <= START_TILE_LABEL_H, "标签高 {} 压到图标", inline.size().y);
        let long = layout("SystemPropertiesAdvanced.exe");
        assert!(!long.elided, "29 字符名两行放得下：{}", long.text());
        let huge = layout(&"WindowsApplication".repeat(4));
        assert_eq!(huge.rows.len(), 2, "超长名字占满两行");
        assert!(huge.elided, "两行仍放不下必须省略");
        assert!(huge.size().x <= max_w && huge.size().y <= START_TILE_LABEL_H, "省略后仍越界");
    }

    /// 磁贴底色是中性面：不掺强调色，比面板底色高一档，hover 再拉开对比。
    #[test]
    fn tile_background_is_neutral_not_accent() {
        let gap = |a: Color32, b: Color32| {
            let d = |x: u8, y: u8| (x as i16 - y as i16).abs();
            d(a.r(), b.r()).max(d(a.g(), b.g())).max(d(a.b(), b.b()))
        };
        let spread = |c: Color32| {
            let (r, g, b) = (c.r() as i16, c.g() as i16, c.b() as i16);
            r.max(g).max(b) - r.min(g).min(b)
        };
        for theme in [crate::theme::Theme::light(), crate::theme::Theme::dark()] {
            let rest = tile_base(&theme, 0.0);
            assert!(gap(rest, theme.accent) > 24, "底色仍接近强调色 {rest:?}");
            assert!(gap(rest, theme.popup) >= 8, "底色与面板底色分不开 {rest:?}");
            assert!(spread(rest) <= 16, "底色不是中性面 {rest:?}");
            let hovered = tile_base(&theme, 1.0);
            assert!(gap(hovered, theme.popup) > gap(rest, theme.popup), "hover 没提亮 {hovered:?}");
        }
    }

    /// 首字母归类：ASCII 字母按序，数字与中文都进末位 `#`。
    #[test]
    fn letter_index_sorts_ascii_first_and_hash_last() {
        assert_eq!(letter_index("A"), 0);
        assert_eq!(letter_index("a"), 0);
        assert_eq!(letter_index("Zulu"), 25);
        assert_eq!(letter_index("zulu"), 25);
        for s in ["1Password", "7-Zip", "记事本", "", "#tag"] {
            assert_eq!(letter_index(s), ALPHA_CELLS - 1, "{s} 应进 # 段");
        }
        assert_eq!(bucket_title(0), "A");
        assert_eq!(bucket_title(25), "Z");
        assert_eq!(bucket_title(ALPHA_CELLS - 1), "#");
        // 空表不产生任何段。
        assert!(app_sections(&[], &[], false).is_empty());
        assert!(letter_has_app(&[]).iter().all(|on| !on));
    }

    /// 分段模型：同一字母内文件夹在前、根级应用在后，各自升序；空段不出现。
    #[test]
    fn sections_put_folders_before_root_apps() {
        let apps = vec![
            app("Zeta"),
            grouped("Anchor", "Accessories"),
            app("Alpha"),
            grouped("Appx", "Accessories"),
            grouped("Arduino", "Windows Tools"),
            app("Azure"),
            app("记事本"),
        ];
        let secs = app_sections(&apps, &[], false);
        let titles: Vec<String> = secs.iter().map(|s| bucket_title(s.letter)).collect();
        assert_eq!(titles, ["A", "Z", "#"], "空段不该出现：{titles:?}");

        let a = &secs[0];
        let folders: Vec<&str> = a.folders.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(folders, ["Accessories", "Windows Tools"], "文件夹按名升序且排在前面");
        let root: Vec<&str> = a.apps.iter().map(|x| x.label.as_str()).collect();
        assert_eq!(root, ["Alpha", "Azure"], "根级应用按 label 升序");
        let inner: Vec<&str> = a.folders[0].apps.iter().map(|x| x.label.as_str()).collect();
        assert_eq!(inner, ["Anchor", "Appx"], "段内也要升序");
        assert_eq!(a.folders[0].rows(0.0).len(), 0, "收起后子项不出现");
        assert_eq!(a.folders[0].rows(1.0).len(), 2, "展开后子项全在");
        assert_eq!(secs[2].apps[0].label, "记事本", "# 段收尾");
        // 分组合计覆盖全部条目，不丢行也不重复。
        let total: usize = secs.iter()
            .map(|s| s.apps.len() + s.folders.iter().map(|f| f.apps.len()).sum::<usize>())
            .sum();
        assert_eq!(total, apps.len());
    }

    /// 展开状态存在视图里：展开后子项才进布局，搜索模式不产生段与文件夹。
    #[test]
    fn expansion_state_drives_child_rows() {
        let apps = vec![grouped("Blend", "Accessories"), grouped("Bolt", "Accessories")];
        let mut view = AppsView::default();
        let closed = app_sections(&apps, &view.expanded, false);
        assert!(!closed[0].folders[0].open, "默认收起");
        assert!(closed[0].folders[0].rows(0.0).is_empty(), "收起后不占行");
        view.toggle("Accessories");
        let open = app_sections(&apps, &view.expanded, false);
        assert!(open[0].folders[0].open);
        assert_eq!(open[0].folders[0].rows(1.0).len(), 2);
        view.toggle("Accessories");
        assert!(!app_sections(&apps, &view.expanded, false)[0].folders[0].open, "再点一次收起");
        assert!(app_sections(&apps, &view.expanded, true).is_empty(), "搜索模式没有段");
    }

    /// 分段列表 + 字母视图真跑几帧：返回行与 `#` 格都画出来，图元不越出视口。
    #[test]
    fn segmented_list_and_alphabet_view_render() {
        let ctx = egui::Context::default();
        let theme = crate::theme::Theme::light();
        let (full, card) = bounds(PanelKind::Start);
        let column = start_list(card);
        let apps = vec![
            app("Alpha"), grouped("Anchor", "Accessories"), grouped("Appx", "Accessories"),
            app("Zeta"), app("记事本"),
        ];
        let mut icons = crate::monoicons::MonoIconCache::default();
        let mut pico = PanelIconCache::default();
        let mut acts = Acts::default();
        let mut view = AppsView::default();
        view.toggle("Accessories");
        view.alphabet = true;
        let mut texts: Vec<String> = Vec::new();
        for i in 0..8 {
            let input = egui::RawInput { time: Some(i as f64 * 0.05), ..Default::default() };
            let out = ctx.run(input, |ctx| {
                egui::CentralPanel::default().frame(egui::Frame::NONE).show(ctx, |ui| {
                    neutral_visuals(ui, &theme);
                    apps_column(ui, column, &mut view, &apps, "", true, &mut pico, &mut icons,
                                &theme, 1.0, &mut acts);
                });
            });
            let limit = full.expand(1.0);
            for cs in &out.shapes {
                let vis = cs.shape.visual_bounding_rect().intersect(cs.clip_rect);
                if vis.is_finite() && vis.width() > 0.0 && vis.height() > 0.0 {
                    assert!(limit.contains_rect(vis), "可见图元越界: {vis:?}");
                }
            }
            texts = out.shapes.iter().filter_map(|cs| match &cs.shape {
                egui::Shape::Text(t) => Some(t.galley.text().to_owned()),
                _ => None,
            }).collect();
        }
        assert!(texts.iter().any(|s| s == "所有应用"), "字母视图没有返回行：{texts:?}");
        assert!(texts.iter().any(|s| s == "#"), "字母格没排到 #：{texts:?}");
        assert!(acts.launch.is_none(), "渲染不该产生启动目标");
    }

    /// 字母网格：27 格都在应用列内、互不重叠、4 列对齐、格高固定。
    #[test]
    fn alphabet_grid_is_fixed_and_inside_the_column() {
        let (_, card) = bounds(PanelKind::Start);
        let column = start_list(card);
        let cells: Vec<Rect> = (0..ALPHA_CELLS).map(|i| alphabet_cell(column, i)).collect();
        for (i, r) in cells.iter().enumerate() {
            assert!(column.contains_rect(*r), "第 {i} 格越出应用列 {r:?} / {column:?}");
            assert!((r.height() - ALPHA_CELL_H).abs() < 0.01, "格高必须固定 {ALPHA_CELL_H}");
        }
        for a in 0..cells.len() {
            for b in a + 1..cells.len() {
                assert!(!cells[a].intersects(cells[b]), "字母格重叠 {a}/{b}");
            }
        }
        for col in 0..ALPHA_COLS {
            let first = cells[col];
            for row in 1..ALPHA_CELLS.div_ceil(ALPHA_COLS) {
                let Some(r) = cells.get(row * ALPHA_COLS + col) else { continue };
                assert!((r.left() - first.left()).abs() < 0.01, "第 {col} 列没对齐");
                assert!((r.width() - first.width()).abs() < 0.01, "同列格宽不一致");
            }
        }
        // 首行落在返回行下方，末行不越出列表区域。
        assert!((cells[0].top() - column.top() - ALPHA_BACK_H).abs() < 0.01);
        assert!(cells[ALPHA_CELLS - 1].bottom() <= column.bottom());
    }

    /// 三区几何：窄轨贴左、列表贴搜索框左缘、3 列 96 磁贴正好填满磁贴列、底部留 12px。
    #[test]
    fn start_regions_align_to_the_card() {
        let (full, card) = bounds(PanelKind::Start);
        assert_eq!(card, full.shrink(PAD), "开始菜单正文必须是整张卡片");
        let (rail, search) = (start_rail(card), start_search(card));
        let list = start_list(card);
        assert!((rail.left() - card.left()).abs() < 0.01
                && (rail.width() - START_RAIL_W).abs() < 0.01
                && (rail.height() - card.height()).abs() < 0.01, "窄轨没有贴满左缘 {rail:?}");
        assert!(search.left() > rail.right(), "搜索框压住窄轨");
        assert!((search.top() - card.top()).abs() < 0.01, "搜索框必须贴卡片顶部");
        assert!((list.left() - search.left()).abs() < 0.01
                && (list.top() - search.bottom()).abs() < 8.01, "应用列表错位 {list:?}");
        assert!((list.width() - START_LIST_W).abs() < 0.01);
        // 右列大卡顶边对齐左列列表容器顶边，右缘贴卡片，内留 CARD_PAD。
        let card_r = tiles_card(card);
        let list_card_top = start_list(card).top() + START_HEAD_H;
        assert!((card_r.left() - list.right() - START_COL_GAP).abs() < 0.01
                && (card_r.right() - card.right()).abs() < 0.01, "右列大卡没有贴右缘 {card_r:?}");
        assert!((card_r.top() - list_card_top).abs() < 0.01
                && (card_r.bottom() - start_area(card).bottom()).abs() < 0.01, "右列大卡错位");
        let tiles = tiles_inner(card);
        assert!((tiles.left() - card_r.left() - CARD_PAD).abs() < 0.01
                && (card_r.right() - tiles.right() - CARD_PAD).abs() < 0.01, "右列内边距不对称");
        // 固定尺寸磁贴：3 列 + 2 道间距正好等于磁贴列宽，不留横向空带。
        let span = START_TILE * START_TILE_COLS as f32 + START_TILE_GAP * (START_TILE_COLS as f32 - 1.0);
        assert_eq!(START_TILE_COLS, 3);
        assert!((tiles.width() - span).abs() < 0.01, "磁贴列 {} != {span}", tiles.width());
        let (grid_r, pin_r) = start_right_split(tiles);
        let (input, fix, file, folder) = pin_input_rects(pin_r);
        for (name, x) in [("网格", grid_r.right()), ("固定行", fix.right()), ("选择行", folder.right())] {
            assert!((x - tiles.right()).abs() < 0.01, "{name} 右边界 {x} != {}", tiles.right());
        }
        assert!((input.right() + GAP - fix.left()).abs() < 0.01
                && (file.right() + GAP - folder.left()).abs() < 0.01
                && !input.intersects(fix) && !file.intersects(folder), "行内控件重叠");
        assert!(panel_h(PanelKind::Start) - folder.bottom() >= 12.0 - 0.01, "按钮距面板底不足 12px");
        // 列表行标签：图标 30 与行尾 4 之外整宽可用。
        let lr = start_row_label_rect(Rect::from_min_size(list.min, Vec2::new(list.width(), START_ROW_H)));
        assert!((lr.width() - (list.width() - 34.0)).abs() < 0.01 && lr.width() / 6.5 > 16.0,
                "标签仍被压窄");
        assert!(lr.left() > list.left() + 16.0 && lr.right() < list.right(), "标签溢出列区");
    }

    /// 窄轨竖排：开始图标在顶，头像/设置/电源自下而上，互不重叠且都在卡片内。
    #[test]
    fn rail_buttons_stack_inside_the_card() {
        let (_, card) = bounds(PanelKind::Start);
        let rail = start_rail(card);
        let (top, user, set, power) =
            (rail_start(rail), rail_user(rail), rail_settings(rail), rail_power(rail));
        let btns = [user, set, power];
        for b in btns {
            assert!((b.width() - RAIL_BTN).abs() < 0.01 && (b.height() - RAIL_BTN).abs() < 0.01);
            assert!(rail.contains_rect(b), "按钮越出窄轨 {b:?} / {rail:?}");
            assert!(card.contains_rect(b), "按钮越出卡片 {b:?}");
        }
        assert!(user.top() > top.bottom() + 100.0, "头像贴到开始图标上了");
        assert!((set.top() - user.bottom() - RAIL_GAP).abs() < 0.01, "头像与设置间距不是 RAIL_GAP");
        assert!((power.top() - set.bottom() - RAIL_GAP).abs() < 0.01, "设置与电源间距不是 RAIL_GAP");
        assert!((rail.bottom() - power.bottom() - 8.0).abs() < 0.01, "电源没有贴窄轨底部");
        assert!((top.top() - rail.top() - 8.0).abs() < 0.01, "开始图标没有贴窄轨顶部");
    }

    /// 系统磁贴区：96 定尺、3 列满铺、行距恒定、滚动区与固定区留 GAP。
    #[test]
    fn system_tile_grid_is_fixed_size() {
        let (_, card) = bounds(PanelKind::Start);
        let tiles = tiles_inner(card);
        let (grid_r, pin_r) = start_right_split(tiles);
        assert!((pin_r.top() - grid_r.bottom() - GAP).abs() < 0.01
                && (grid_r.height() - (tiles.height() - START_PIN_H - GAP)).abs() < 0.01,
                "磁贴区与固定区之间必须留 GAP，滚动区高度固定");
        let cells: Vec<Rect> = (0..6).map(|i| tile_cell(grid_r.min, i)).collect();
        for c in &cells {
            assert_eq!(c.size(), Vec2::splat(START_TILE), "磁贴尺寸必须固定 96×96");
        }
        for a in 0..cells.len() {
            for b in a + 1..cells.len() {
                assert!(!cells[a].intersects(cells[b]), "磁贴重叠 {a}/{b}");
            }
        }
        assert!((cells[2].right() - grid_r.right()).abs() < 0.01, "末列没贴磁贴列右缘");
        assert!((cells[3].top() - cells[0].bottom() - START_TILE_GAP).abs() < 0.01, "行距不是固定值");
        assert!((cells[1].top() - cells[0].top()).abs() < 0.01, "同行磁贴没对齐");
    }

    /// 系统磁贴为空时只画空态骨架，不 panic、不生成可点击目标。
    #[test]
    fn empty_system_tiles_draw_the_placeholder_only() {
        let ctx = egui::Context::default();
        let theme = crate::theme::Theme::light();
        let (_, card) = bounds(PanelKind::Start);
        let (area, _) = start_right_split(tiles_inner(card));
        let (mut icons, mut pico, mut acts) = (
            crate::monoicons::MonoIconCache::default(), PanelIconCache::default(),
            Acts::default());
        let out = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().frame(egui::Frame::NONE).show(ctx, |ui| {
                neutral_visuals(ui, &theme);
                start_tiles(ui, area, &mut TileState::default(), Vec::new(), &mut pico, &mut icons,
                            &theme, 1.0, &mut acts);
            });
        });
        assert!(!acts.launch.is_some(), "空表不该产生启动目标");
        let tips: Vec<String> = out.shapes.iter().filter_map(|cs| match &cs.shape {
            egui::Shape::Text(t) => Some(t.galley.text().to_owned()),
            _ => None,
        }).collect();
        assert!(tips.iter().any(|s| s.contains("磁贴")), "空态没有提示文案：{tips:?}");
    }

    /// 电池卡片把真实百分比与状态文字都画出来，绝不显示编造的电量。
    #[test]
    fn battery_card_shows_percent_and_state() {
        let ctx = egui::Context::default();
        let theme = crate::theme::Theme::dark();
        let (_, body) = bounds(PanelKind::Control);
        let card = Rect::from_min_size(body.min, Vec2::new(body.width(), CTL_BATTERY_H));
        let b = super::super::quick::Battery {
            percent: 42, ac: false, charging: false, secs_left: Some(5400),
        };
        let out = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().frame(egui::Frame::NONE).show(ctx, |ui| {
                battery_card(ui, card, &b, &theme, 1.0);
            });
        });
        let texts: Vec<String> = out.shapes.iter().filter_map(|cs| match &cs.shape {
            egui::Shape::Text(t) => Some(t.galley.text().to_owned()),
            _ => None,
        }).collect();
        assert!(texts.iter().any(|s| s == "42%"), "卡片没有真实电量：{texts:?}");
        assert!(texts.iter().any(|s| s.contains("剩余")), "卡片没有状态文字：{texts:?}");
    }

    /// 滑条三段可分：未填充轨道比面板底色亮，填充/未填充/滑杆两两不同色。
    #[test]
    fn control_slider_segments_are_distinguishable() {
        // 最大通道差：色相不同但亮度接近时（强调色 vs 白滑杆）靠它判可分。
        let gap = |a: Color32, b: Color32| {
            let d = |x: u8, y: u8| (x as f32 - y as f32).abs();
            d(a.r(), b.r()).max(d(a.g(), b.g())).max(d(a.b(), b.b()))
        };
        for theme in [crate::theme::Theme::light(), crate::theme::Theme::dark()] {
            let (bg, off) = (slider_track_bg(&theme, true), slider_track_bg(&theme, false));
            assert!(luma(bg) > luma(theme.popup) + 0.004, "未填充轨道与面板底色同色 {bg:?}");
            assert!(luma(bg) > luma(off) + 0.004, "禁用态不够闷 {off:?}");
            assert!(gap(theme.control_border, theme.popup) >= 20.0, "轨道边框看不出");
            let filled = crate::anim::mix(theme.accent, theme.text, 0.0);
            for (a, b, name) in [(bg, filled, "未填充/填充"), (filled, theme.text, "填充/滑杆"),
                                 (bg, theme.text, "未填充/滑杆")] {
                assert!(gap(a, b) >= 24.0, "{name} 不可分 {a:?} {b:?}");
            }
        }
    }

    /// 图标缓存硬上限 64：滚动整份应用列表也不会跟着长。
    #[test]
    fn panel_icon_cache_is_capped() {
        let mut c = PanelIconCache::default();
        for i in 0..200 {
            c.insert(format!("16:c:\\app{i}.exe"), None);
            assert!(c.items.len() <= PANEL_ICON_MAX, "i={i} len={}", c.items.len());
        }
        assert_eq!(c.items.len(), PANEL_ICON_MAX);
    }

    /// 超限只淘汰最久没用的一项：整表清空会让重排中的磁贴图标集体闪没。
    #[test]
    fn panel_icon_cache_evicts_the_least_recently_used() {
        let mut c = PanelIconCache::default();
        for i in 0..PANEL_ICON_MAX { c.insert(format!("k{i}"), None); }
        c.touch("k0");
        c.insert("fresh".to_owned(), None);
        assert_eq!(c.items.len(), PANEL_ICON_MAX);
        assert!(c.items.contains_key("k0"), "刚用过的项不许被淘汰");
        assert!(!c.items.contains_key("k1"), "最久没用的项必须先淘汰");
        assert!(c.items.contains_key("fresh"));
    }

    /// 拖动插入位按网格取整：格心落在本格，行末与末行都夹回表内。
    #[test]
    fn tile_drag_inserts_at_the_nearest_cell() {
        let origin = Pos2::new(10.0, 20.0);
        for i in 0..6 {
            let p = tile_cell(origin, i).center();
            assert_eq!(insert_index(origin, p, 6), i, "第 {i} 格格心应插入到第 {i} 位");
        }
        assert_eq!(insert_index(origin, Pos2::new(-900.0, -900.0), 6), 0, "左上越界夹到首位");
        assert_eq!(insert_index(origin, Pos2::new(9999.0, 9999.0), 6), 5, "右下越界夹到末位");
        assert_eq!(insert_index(origin, Pos2::new(50.0, 50.0), 0), 0, "空表不越界");
    }

    /// 让位：被拖项之后（或之前）的磁贴整体让一格，其余不动。
    #[test]
    fn dragged_tile_shifts_the_others_by_one() {
        let slots: Vec<usize> = (0..6).map(|i| shifted_index(i, 1, 4)).collect();
        assert_eq!(slots, vec![0, 4, 1, 2, 3, 5], "向后拖：中间三格前移一格");
        let back: Vec<usize> = (0..6).map(|i| shifted_index(i, 4, 1)).collect();
        assert_eq!(back, vec![0, 2, 3, 4, 1, 5], "向前拖：中间三格后移一格");
        assert_eq!(shifted_index(0, 0, 0), 0, "原地不动");
    }

    /// 落位顺序按启动目标重排：同一目标不会重复，越界位次夹回表内。
    #[test]
    fn drop_order_moves_the_dragged_target() {
        let keys: Vec<String> = ["a", "b", "c", "d"].iter().map(|s| (*s).to_owned()).collect();
        assert_eq!(reorder_targets(&keys, 0, 2), vec!["b", "c", "a", "d"]);
        assert_eq!(reorder_targets(&keys, 3, 0), vec!["d", "a", "b", "c"]);
        assert_eq!(reorder_targets(&keys, 9, 9), vec!["a", "b", "c", "d"], "越界不丢项");
        assert!(reorder_targets(&[], 0, 0).is_empty());
    }

    /// 磁贴身份以启动目标为键：重排后 id 与图标缓存都不换，图标不会丢。
    #[test]
    fn tile_keys_ignore_position() {
        assert_eq!(tile_key("C:\\Windows\\notepad.exe"), tile_key("c:\\windows\\NOTEPAD.EXE"));
        assert_ne!(tile_key("C:\\a.exe"), tile_key("C:\\b.exe"));
    }

    /// 滑条轨道坐标 → 百分比：端点精确、中点 50、轨道外夹住。
    #[test]
    fn slider_track_maps_to_percent() {
        let track = Rect::from_min_size(Pos2::new(100.0, 0.0), Vec2::new(200.0, 6.0));
        assert_eq!(pct_at(track, 100.0), 0);
        assert_eq!(pct_at(track, 200.0), 50);
        assert_eq!(pct_at(track, 300.0), 100);
        assert_eq!(pct_at(track, 0.0), 0);
        assert_eq!(pct_at(track, 999.0), 100);
    }

    /// 亮度不可用时显示禁用态文案，绝不出现 0% 假值。
    #[test]
    fn unavailable_brightness_never_shows_zero_percent() {
        assert_eq!(slider_label("亮度", 0, false), "亮度 不可用");
        assert!(!slider_label("亮度", 0, false).contains('%'));
        assert_eq!(slider_label("音量", 42, true), "音量 42%");
        assert!(!brightness_available() || brightness_now() >= 1);
    }

    /// Win11 控制网格：2 列 × 5 格铺满网格区，滑条紧贴其下，底部布局行贴正文底。
    /// 有电池时电池卡占最上一块，网格变矮但不重叠也不留空带。
    #[test]
    fn control_grid_is_two_columns_of_five_rows() {
        assert_eq!(CTL_COLS, 2);
        assert_eq!(QUICK_GRID.len(), CTL_COLS * CTL_ROWS);
        let (_, body) = bounds(PanelKind::Control);
        for battery in [false, true] {
            let geo = control_metrics(body.height(), battery);
            assert_eq!(geo.battery_h > 0.0, battery, "电池卡只在有电池时占位");
            let grid = Rect::from_min_max(Pos2::new(body.left(), body.top() + geo.grid_top),
                                          Pos2::new(body.right(), body.top() + geo.grid_bottom));
            let rects: Vec<Rect> = (0..QUICK_GRID.len())
                .map(|i| quick_cell_rect(grid, i)).collect();
            for r in &rects {
                assert!(grid.expand(0.01).contains_rect(*r), "{r:?} 越出网格 {grid:?}");
                assert!(r.height() >= 64.0, "格高 {} 放不下图标与说明", r.height());
            }
            for a in 0..rects.len() {
                for b in a + 1..rects.len() {
                    assert!(!rects[a].intersects(rects[b]), "格子重叠 {a}/{b}");
                }
            }
            // 末行贴网格底、右列贴网格右：网格填满，不留空带。
            let last = rects[QUICK_GRID.len() - 1];
            assert!((last.bottom() - grid.bottom()).abs() < 0.5);
            assert!((last.right() - grid.right()).abs() < 0.5);
            assert!(rects[0].width() > rects[0].height(), "格子应是横向长条");
            // 滑条紧贴网格下方（间距 ≤ GAP），整页高度被用到最后一像素。
            assert!(geo.sliders_top - geo.grid_bottom <= GAP + 0.01);
            let used = geo.sliders_top + 2.0 * CTL_SLIDER_ROW + GAP + CTL_DENSITY_H;
            assert!((used - body.height()).abs() < 0.5, "used={used} body={}", body.height());
        }
    }

    /// 快捷格必须带图标：十格图标各不相同，入口目标齐全或带真实开关。
    #[test]
    fn quick_cells_carry_distinct_icons() {
        let mut seen = std::collections::HashSet::new();
        let mut toggles = 0;
        let mut nets = 0;
        for (label, icon, act, note) in QUICK_GRID.iter() {
            assert!(!label.is_empty() && !note.is_empty());
            match act {
                QuickAct::Open(uri) => assert!(
                    uri.starts_with("zenfile:") || uri.starts_with("ms-settings:")
                        || uri.starts_with("DisplaySwitch.exe"), "{uri}"),
                QuickAct::Net => nets += 1,
                QuickAct::Quiet | QuickAct::Night => toggles += 1,
            }
            assert!(seen.insert(*icon), "图标重复: {label}");
        }
        assert_eq!(nets, 1, "网络格必须且只能有一格");
        assert_eq!(seen.len(), QUICK_GRID.len());
        assert_eq!(toggles, 2, "勿扰与夜间模式必须是真实开关");
    }

    /// 通知中心是小弹窗，不是 400×520 整页。
    #[test]
    fn notify_popup_is_small() {
        assert!(panel_h(PanelKind::Notify) < 400.0);
        assert!((300.0..=340.0).contains(&panel_h(PanelKind::Notify)));
        assert!((360.0..=380.0).contains(&panel_w(PanelKind::Notify)));
        assert!(panel_h(PanelKind::Control) >= 480.0);
        assert!(panel_h(PanelKind::Start) >= 520.0);
    }

    /// 最近 n 条通知撑满列表区：条数少时单条拉高，不留空洞；底部按钮始终在正文内。
    #[test]
    fn notify_items_fill_the_list_without_a_void() {
        let (_, body) = bounds(PanelKind::Notify);
        let list_h = notify_list_height(body.height());
        assert!(list_h >= 44.0 * NOTIFY_ITEMS_MAX as f32, "list_h={list_h}");
        for n in 1..=NOTIFY_ITEMS_MAX {
            let h = notify_item_h(list_h, n);
            let used = h * n as f32 + GAP * (n as f32 - 1.0);
            assert!((used - list_h).abs() < 0.5, "n={n} used={used} list={list_h}");
        }
        let foot_y = body.bottom() - NOTIFY_FOOT_H;
        assert!(NOTIFY_DATE_H + GAP + list_h + GAP <= foot_y - body.top());
    }

    /// 关闭叉无条件绘制：带标题条的面板都要有两段线（不依赖图标纹理）。
    #[test]
    fn close_button_is_drawn_on_every_panel() {
        for kind in [PanelKind::Notify, PanelKind::Control] {
            let ctx = egui::Context::default();
            let (full, _) = bounds(kind);
            let mut acts = Acts::default();
            let out = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().frame(egui::Frame::NONE).show(ctx, |ui| {
                    header(ui, full.shrink(PAD), kind, &crate::theme::Theme::light(), 1.0, &mut acts);
                });
            });
            let lines = out.shapes.iter()
                .filter(|cs| matches!(cs.shape, egui::Shape::LineSegment { .. })).count();
            assert!(lines >= 2, "{kind:?} 关闭叉只画了 {lines} 段");
            assert!(!acts.close, "渲染时不应自动关闭");
        }
    }

    /// `.lnk` 必须先解析成真实目标再取图标。
    #[cfg(windows)]
    #[test]
    fn shortcut_icons_use_the_resolved_target() {
        let Some(dir) = std::env::var_os("APPDATA").map(std::path::PathBuf::from)
            .map(|a| a.join("Microsoft").join("Internet Explorer").join("Quick Launch")
                .join("User Pinned").join("TaskBar"))
        else { return };
        let Ok(rd) = std::fs::read_dir(dir) else { return };
        let lnk = rd.flatten().map(|e| e.path())
            .find(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("lnk")));
        let Some(lnk) = lnk else { return };
        let Some(target) = crate::shortcut::target(&lnk) else { return };
        let src = icon_source(&lnk.to_string_lossy());
        assert_eq!(src, target, "快捷方式图标必须取自目标，不是 .lnk 自身");
        assert_ne!(src, lnk);
    }

    /// 真实图标不再同质化：开始菜单前几个应用取到的位图必须彼此不同。
    #[cfg(windows)]
    #[test]
    fn real_app_icons_are_distinct() {
        let apps = launch::scan_apps();
        let mut seen = std::collections::HashSet::new();
        for app in apps.iter().take(6) {
            let Some(img) = super::super::shell_icon_from_path(&icon_source(&app.target), 32)
            else { continue };
            let mut h = 1469598103934665603u64;
            for p in &img.pixels {
                for b in p.to_array() { h = (h ^ b as u64).wrapping_mul(1099511628211); }
            }
            seen.insert(h);
        }
        assert!(seen.len() > 1, "6 个应用只取到 {} 种图标", seen.len());
    }

    /// 真实图标链路：exe 与文件夹都按 2x 出 32px 纹理，且缓存命中不重复取。
    #[cfg(windows)]
    #[test]
    fn real_shell_icons_become_textures() {
        let exe = "C:\\Windows\\System32\\notepad.exe";
        if !std::path::Path::new(exe).is_file() { return; }
        let ctx = egui::Context::default();
        let mut cache = PanelIconCache::default();
        let mut hits = 0;
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            let tex = cache.get(ctx, exe, 16).expect("exe 图标纹理");
            assert_eq!(tex.size(), [32, 32]);
            assert!(cache.get(ctx, exe, 16).is_some());
            assert_eq!(cache.items.len(), 1);
            hits += 1;
            let dir = cache.get(ctx, "C:\\Windows", 16).expect("文件夹图标纹理");
            assert_eq!(dir.size(), [32, 32]);
            assert_eq!(cache.items.len(), 2);
        });
        assert_eq!(hits, 1);
    }

    /// 图块图标真的画成了图像图元（资源/DLL 不可用时只跳过这一层）。
    #[test]
    fn control_cells_draw_icon_images() {
        let ctx = egui::Context::default();
        let theme = crate::theme::Theme::light();
        let mut icons = crate::monoicons::MonoIconCache::default();
        let mut probe = false;
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            probe = icons.get(ctx, QUICK_GRID[0].1, 32, theme.text).is_some();
        });
        if !probe { return; }
        let mut icons = crate::monoicons::MonoIconCache::default();
        let (_, body) = bounds(PanelKind::Control);
        let mut acts = Acts::default();
        let out = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().frame(egui::Frame::NONE).show(ctx, |ui| {
                neutral_visuals(ui, &theme);
                control_body(ui, body, Density::Compact, &mut acts, &mut icons, &theme, 1.0);
            });
        });
        let images = out.shapes.iter()
            .filter(|cs| matches!(&cs.shape, egui::Shape::Mesh(m)
                if m.texture_id != egui::TextureId::default()))
            .count();
        assert!(images >= QUICK_GRID.len(), "图块图标图元只有 {images} 个");
    }

    /// 圆角阶梯必须严格递减：面板内的容器、行卡、控件各用一档，不许漂移。
    #[test]
    fn radius_ladder_is_strictly_descending() {
        let ladder = [R_CARD, R_CELL, R_ROW, R_CTRL, R_PILL, R_BAR];
        assert_eq!(ladder, [9, 8, 7, 6, 5, 3]);
        for w in ladder.windows(2) {
            assert!(w[0] > w[1], "圆角阶梯不递减：{ladder:?}");
        }
    }

    /// 区块容器填充与大卡、行卡三层可分：容器面、行卡面、面板底色两两不同。
    #[test]
    fn card_and_row_fills_are_distinct() {
        for theme in [crate::theme::Theme::light(), crate::theme::Theme::dark()] {
            let (card, row) = (card_fill(&theme), row_fill(&theme));
            assert_ne!(card, row, "行卡与大卡同色，层级看不出来");
            assert_ne!(row, theme.popup, "行卡与面板底色同色");
        }
    }

    /// 区块容器必须整块落在正文内：容器描边不得越出面板视口。
    #[test]
    fn group_cards_stay_inside_the_body() {
        let (_, body) = bounds(PanelKind::Notify);
        let list_h = notify_list_height(body.height());
        let list = Rect::from_min_size(Pos2::new(body.left(), body.top() + NOTIFY_DATE_H + GAP),
                                       Vec2::new(body.width(), list_h));
        assert!(body.contains_rect(list), "通知区块越出正文 {list:?}");
        assert!(body.contains_rect(list.shrink(CARD_PAD)), "通知内容越出区块");
    }

    /// 离屏渲染三种面板正文：必须不 panic，且所有可见图元都落在视口内。
    #[test]
    fn panel_bodies_stay_inside_the_viewport() {
        for kind in ALL {
            let ctx = egui::Context::default();
            let (full, body) = bounds(kind);
            let theme = crate::theme::Theme::light();
            let mut icons = crate::monoicons::MonoIconCache::default();
            let mut pico = PanelIconCache::default();
            let mut search = String::new();
            let mut new_pin = String::new();
            let mut acts = Acts::default();
            let mut pm = false;
            let mut pending: Option<(usize, f64)> = None;
            let mut gen = 0u32;
            let (mut pick_file, mut pick_folder) = (false, false);
            let mut tiles = TileState::default();
            let mut view = AppsView::default();

            let out = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().frame(egui::Frame::NONE).show(ctx, |ui| {
                    neutral_visuals(ui, &theme);
                    let mut a = StartArgs {
                        search: &mut search,
                        new_pin: &mut new_pin,
                        apps: &[],
                        view: &mut view,
                        loaded: true,
                        pick_file: &mut pick_file,
                        pick_folder: &mut pick_folder,
                        power_menu: &mut pm,
                        power_pending: &mut pending,
                        power_gen: &mut gen,
                        tiles: &mut tiles,
                    };
                    match kind {
                        PanelKind::Start => start_body(ui, body, &mut a, &mut acts, &mut icons,
                                                       &mut pico, &theme, 1.0),
                        PanelKind::Notify => notify_body(ui, body, &mut acts, &mut icons,
                                                         &theme, 1.0, false),
                        PanelKind::Control => control_body(ui, body, Density::Compact, &mut acts,
                                                           &mut icons, &theme, 1.0),
                    }
                });
            });
            // 可见部分 = 图元矩形 ∩ 裁剪矩形；裁剪后仍在视口外才算越界
            //（滚动区里滚出去的行被裁掉是正确行为）。
            let limit = full.expand(1.0);
            for cs in out.shapes {
                let visible = cs.shape.visual_bounding_rect().intersect(cs.clip_rect);
                if !visible.is_finite() || visible.width() <= 0.0 || visible.height() <= 0.0 {
                    continue;
                }
                assert!(limit.contains_rect(visible),
                        "{kind:?} 可见图元越界: {visible:?} 不在 {full:?} {:?}",
                        cs.shape);
            }
        }
    }

    /// 电源弹层张开后必须落在卡片内：越出视口等于看不见的按钮。
    #[test]
    fn power_menu_opens_inside_the_card() {
        let (_, card) = bounds(PanelKind::Start);
        let rail = start_rail(card);
        let m = power_menu_rect(rail);
        assert!(card.contains_rect(m), "弹层越出卡片 {m:?} / {card:?}");
        assert!(m.left() >= rail.right(), "弹层压住窄轨 {m:?} / {rail:?}");
        assert!(!m.intersects(rail_user(rail)), "弹层压住头像");
        assert!(m.bottom() <= rail_power(rail).bottom(), "弹层没有贴着电源按钮");
        assert!(m.width() > 0.0 && m.height() > 0.0);
        let rects: Vec<Rect> = (0..POWER_ITEMS.len()).map(|i| power_item_rect(m, i)).collect();
        for r in &rects {
            assert!(m.expand(0.01).contains_rect(*r), "行越出弹层 {r:?} / {m:?}");
        }
        for a in 0..rects.len() {
            for b in a + 1..rects.len() {
                assert!(!rects[a].intersects(rects[b]), "行重叠 {a}/{b}");
            }
        }
        // 最后一行贴弹层底：底部内边距对称，不留空洞。
        assert!((rects[rects.len() - 1].bottom() - m.bottom() + POWER_MENU_PAD).abs() < 0.01);
        // 真跑一帧 power_menu=true：弹层图元确实画在弹层矩形里。
        let ctx = egui::Context::default();
        let theme = crate::theme::Theme::light();
        let mut icons = crate::monoicons::MonoIconCache::default();
        let mut pico = PanelIconCache::default();
        let (mut search, mut new_pin) = (String::new(), String::new());
        let (mut pick_file, mut pick_folder) = (false, false);
        let mut open = true;
        let mut pending: Option<(usize, f64)> = None;
        let mut gen = 1u32;
        let mut acts = Acts::default();
        let mut tiles = TileState::default();
        let mut view = AppsView::default();
        let mut draw = |t: f64| {
            let mut a = StartArgs {
                search: &mut search, new_pin: &mut new_pin, apps: &[], view: &mut view,
                loaded: true,
                pick_file: &mut pick_file, pick_folder: &mut pick_folder,
                power_menu: &mut open, power_pending: &mut pending, power_gen: &mut gen,
                tiles: &mut tiles,
            };
            let input = egui::RawInput { time: Some(t), ..Default::default() };
            let out = ctx.run(input, |ctx| {
                egui::CentralPanel::default().frame(egui::Frame::NONE).show(ctx, |ui| {
                    neutral_visuals(ui, &theme);
                    start_body(ui, card, &mut a, &mut acts, &mut icons, &mut pico, &theme, 1.0);
                });
            });
            out.shapes
        };
        draw(0.0);
        let shapes = draw(0.5);
        // 弹层底板 + 描边必须落在弹层矩形内；行内容按 item 矩形裁切，
        // 不依赖图元个数（egui 会合并同类 shape，计数不稳定）。
        let plate = shapes.iter()
            .map(|cs| cs.shape.visual_bounding_rect().intersect(cs.clip_rect))
            .filter(|r| r.is_finite() && r.width() > 0.0 && m.expand(0.5).contains_rect(*r))
            .count();
        assert!(plate >= 2, "弹层底板与描边没有画在弹层矩形内（{plate} 个图元）");
        // 三行电源项各自必须真的画出内容。底板与描边横跨整个弹层，会与
        // 每一行都相交，所以几何图元只认「仅落在本行」的；测试上下文没有
        // 加载字体，Text 的 visual_bounding_rect 是 NaN，因此按 `pos` 判定。
        let rects: Vec<Rect> = (0..POWER_ITEMS.len()).map(|i| power_item_rect(m, i)).collect();
        let visible: Vec<Rect> = shapes.iter()
            .map(|cs| cs.shape.visual_bounding_rect().intersect(cs.clip_rect))
            .filter(|r| r.is_finite() && r.width() > 0.0 && r.height() > 0.0)
            .collect();
        let texts: Vec<Pos2> = shapes.iter()
            .filter_map(|cs| match &cs.shape { egui::Shape::Text(t) => Some(t.pos), _ => None })
            .collect();
        for (i, r) in rects.iter().enumerate() {
            let own_rect = visible.iter().filter(|v| {
                let others = rects.iter().enumerate()
                    .any(|(j, o)| j != i && v.intersect(*o).is_positive());
                v.intersect(*r).is_positive() && !others
            }).count();
            let own_text = texts.iter().filter(|p| r.expand(1.0).contains(**p)).count();
            assert!(own_rect + own_text >= 1,
                    "电源行 {i} 没有任何图元落进行矩形 {r:?}（{own_rect}/{own_text}）");
        }
    }

    /// 电源项首击只进待确认，第二次点击才给命令；超时后要重新确认。
    #[test]
    fn power_action_needs_a_second_click() {
        let mut p: Option<(usize, f64)> = None;
        assert_eq!(power_step(&mut p, 0, 0.0), None, "首击不能直接关机");
        assert_eq!(p.map(|(k, _)| k), Some(0));
        assert_eq!(power_step(&mut p, 0, 1.0), Some("/s"), "第二次点击才关机");
        assert!(p.is_none());

        // 点另一项：重新确认，不沿用上一项。
        assert_eq!(power_step(&mut p, 1, 2.0), None);
        assert_eq!(power_step(&mut p, 2, 2.5), None, "换项必须重新确认");
        assert_eq!(p.map(|(k, _)| k), Some(2));

        // 超过 3 秒：确认失效。
        assert_eq!(power_step(&mut p, 2, 2.5 + POWER_CONFIRM_SECS + 0.1), None);
        assert_eq!(p.map(|(k, _)| k), Some(2));
    }

    /// 待确认文案只临时替换；POWER_ITEMS 原标签不能变成「确认…」。
    #[test]
    fn power_labels_only_show_confirm_while_pending() {
        for i in 0..POWER_ITEMS.len() {
            assert!(!POWER_ITEMS[i].0.contains("确认"), "原标签被改成确认态: {}", POWER_ITEMS[i].0);
            assert_eq!(power_label(i, None, 0.0), POWER_ITEMS[i].0);
            assert_eq!(power_label(i, Some((i, 0.0)), 1.0), POWER_CONFIRM[i]);
            assert!(POWER_CONFIRM[i].starts_with("确认"));
            // 别的行在待确认时保持原标签。
            let other = (i + 1) % POWER_ITEMS.len();
            assert_eq!(power_label(other, Some((i, 0.0)), 1.0), POWER_ITEMS[other].0);
            // 超时后回到原标签。
            assert_eq!(power_label(i, Some((i, 0.0)), POWER_CONFIRM_SECS + 0.01),
                       POWER_ITEMS[i].0);
        }
    }

    /// 清空不是瞬间变空：140ms 离场走完才真正清历史。
    #[test]
    fn notify_clear_waits_for_the_fade() {
        let mut pending: Option<f64> = None;
        assert!(!clear_step(&mut pending, 0.0), "没有请求时不该清");
        pending = Some(1.0);
        assert!(!clear_step(&mut pending, 1.0 + 0.10), "淡出中不能提前清空");
        assert!(pending.is_some());
        assert!(clear_step(&mut pending, 1.0 + NOTIFY_CLEAR_SECS as f64 + 0.001));
        assert!(pending.is_none(), "清完必须复位，否则每帧都清");
    }

    /// 落点几何与 builder 一致，且按物理像素返回。
    #[test]
    fn panel_screen_rect_matches_builder_geometry() {
        let bar = (0.0, 2000.0, 3840.0, 96.0);
        for ppp in [1.0f32, 1.25, 2.0] {
            for kind in [PanelKind::Start, PanelKind::Notify, PanelKind::Control] {
                let (w, h) = (panel_w(kind), panel_h(kind));
                let (left, top, width) = (bar.0 / ppp, bar.1 / ppp, bar.2 / ppp);
                let x = match kind {
                    PanelKind::Start => (left + layout::EDGE).min((left + width - w).max(left)),
                    _ => (left + width - layout::DESKTOP_W - w).max(left),
                };
                let y = (top - h).max(0.0);
                let r = panel_screen_rect(kind, bar, 36.0, false, ppp);
                assert!((r.left() / ppp - x).abs() < 0.01, "{kind:?} ppp={ppp} x");
                assert!((r.top() / ppp - y).abs() < 0.01, "{kind:?} ppp={ppp} y");
                assert!((r.width() - w * ppp).abs() < 0.01, "{kind:?} ppp={ppp} w");
                assert!((r.height() - h * ppp).abs() < 0.01, "{kind:?} ppp={ppp} h");
                assert!(r.left() >= bar.0 && r.right() <= bar.0 + bar.2, "{kind:?} 越屏");
                assert!((r.bottom() - bar.1).abs() < 0.01, "{kind:?} 底边贴任务栏上沿");
                let up = panel_screen_rect(kind, bar, 36.0, true, ppp);
                assert!((up.top() - (bar.1 + bar.3)).abs() < 0.01, "{kind:?} 顶部向下展开");
            }
        }
    }
}
