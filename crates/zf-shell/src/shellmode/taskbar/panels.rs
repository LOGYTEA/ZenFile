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
use crate::monoicons::{MonoIcon, MonoIconCache};
use crate::theme::Theme;

/// 开始菜单（Win10 风格：左列表 + 右分组磁贴）固定尺寸。
pub const START_W: f32 = 600.0;
pub const START_H: f32 = 560.0;
/// 控制中心（Win11 风格快捷开关）固定尺寸。
pub const CONTROL_W: f32 = 400.0;
pub const CONTROL_H: f32 = 520.0;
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

const START_SEARCH_H: f32 = 34.0;
const START_LEFT_W: f32 = 232.0;
const START_ROW_H: f32 = 26.0;
const START_USER_H: f32 = 44.0;
const START_TILE_COLS: usize = 3;
const START_TILE_H: f32 = 76.0;
const START_GROUP_HEAD: f32 = 18.0;
const START_PIN_H: f32 = 76.0;
const START_TILE_LABEL: usize = 12;
// shortcut: 磁贴最多 240 个、左列最多 300 行，超出部分只能靠搜索命中。
const START_TILE_MAX: usize = 240;
const START_LIST_MAX: usize = 300;

const CTL_COLS: usize = 2;
const CTL_ROWS: usize = 3;
const CTL_SECTION_H: f32 = 18.0;
const CTL_SLIDER_ROW: f32 = 28.0;
const CTL_DENSITY_H: f32 = 44.0;

const NOTIFY_ITEMS_MAX: usize = 3;
const NOTIFY_DATE_H: f32 = 20.0;
const NOTIFY_FOOT_H: f32 = 26.0;
/// 清空离场时长：先淡出这么久，再落空态。
const NOTIFY_CLEAR_SECS: f32 = 0.14;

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
    /// 后台扫描是否已经落地：未落地时列表空是「正在扫描」，不是「没有匹配」。
    loaded: bool,
    pins: &'a [Pin],
    pick_file: &'a mut bool,
    pick_folder: &'a mut bool,
    power_menu: &'a mut bool,
    power_pending: &'a mut Option<(usize, f64)>,
    power_gen: &'a mut u32,
}

/// 面板正文产生的动作，统一在视口闭包结束后执行。
#[derive(Default)]
struct Acts {
    close: bool,
    launch: Option<String>,
    add_pin: bool,
    remove_pin: Option<String>,
    quick: Option<&'static str>,
    volume: bool,
    brightness: bool,
    clear: bool,
    density: Option<Density>,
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
        loaded: st.apps_loaded,
        pins: &*pins,
        pick_file: &mut st.pick_file,
        pick_folder: &mut st.pick_folder,
        power_menu: &mut st.power_menu,
        power_pending: &mut st.power_pending,
        power_gen: &mut st.power_gen,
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
                    let body = header(ui, card, kind, theme, t, acts_ref);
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
    if let Some(path) = acts.remove_pin.take() {
        let before = pins.len();
        pins.retain(|p| p.path != path);
        if pins.len() != before {
            pinned::save(pins);
            *pins_changed = true;
        }
    }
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
        w.corner_radius = egui::CornerRadius::same(5);
        w.expansion = 0.0;
    }
}

fn fg(c: Color32, t: f32) -> Color32 { crate::anim::dim(c, t) }

fn icon_tex(icons: &mut MonoIconCache, vctx: &egui::Context, icon: MonoIcon, px: u32, c: Color32)
    -> Option<egui::TextureHandle> {
    icons.get(vctx, icon, px, c)
}

/// 面板图标缓存上限：64 项，可见行最多三十来个，再多就整表清空重取。
const PANEL_ICON_MAX: usize = 64;

/// 路径 → 真实 Windows Shell 图标纹理。`None` 也缓存：坏路径不会每帧重试。
#[derive(Default)]
pub struct PanelIconCache {
    items: HashMap<String, Option<egui::TextureHandle>>,
}

impl PanelIconCache {
    /// `px` 是**绘制**像素；纹理按 2x 采样，缩到 16/24px 才不锯齿。
    fn get(&mut self, ctx: &egui::Context, path: &str, px: u32) -> Option<egui::TextureHandle> {
        let px = px.clamp(10, 64);
        let key = format!("{px}:{}", path.to_ascii_lowercase());
        if let Some(v) = self.items.get(&key) { return v.clone(); }
        let src = icon_source(path);
        let tex = super::shell_icon_from_path(&src, px * 2).map(|img| {
            ctx.load_texture(format!("zf-panel-icon-{key}"), img, egui::TextureOptions::LINEAR)
        });
        self.insert(key, tex.clone());
        tex
    }

    fn insert(&mut self, key: String, tex: Option<egui::TextureHandle>) {
        if self.items.len() >= PANEL_ICON_MAX && !self.items.contains_key(&key) {
            self.items.clear();
        }
        self.items.insert(key, tex);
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
/// 必须在，否则面板关不掉。
fn header(ui: &mut egui::Ui, card: Rect, kind: PanelKind, theme: &Theme, t: f32,
          acts: &mut Acts) -> Rect {
    let h = Rect::from_min_size(card.min, Vec2::new(card.width(), HEAD_H));
    let start = kind == PanelKind::Start;
    if start {
        ui.painter().rect_filled(h, egui::CornerRadius::ZERO, fg(theme.control_bg, t));
        ui.painter().hline(h.x_range(), h.bottom(),
                           egui::Stroke::new(1.0_f32, fg(theme.control_border, t)));
    }
    let title_r = Rect::from_min_max(h.min, Pos2::new(h.right() - 32.0, h.bottom()));
    let title = if start { "开始菜单" } else { kind.title() };
    let pad = if start { 8.0 } else { 2.0 };
    ui.painter().with_clip_rect(title_r).text(
        Pos2::new(title_r.left() + pad, h.center().y), Align2::LEFT_CENTER, title,
        FontId::proportional(13.5), fg(theme.text, t),
    );
    let close_r = Rect::from_min_size(
        Pos2::new(h.right() - 26.0, h.top() + 1.0), Vec2::new(26.0, 24.0));
    let id = ui.id().with(("panel-close", kind as u8));
    let resp = ui.interact(close_r, id, Sense::click());
    let hover = hover_t(ui, id, resp.hovered());
    if hover > 0.01 {
        let base = if start { theme.control_bg } else { theme.popup };
        ui.painter().rect_filled(close_r, egui::CornerRadius::same(5),
                                 fg(crate::anim::mix(base, theme.control_hover, hover), t));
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
    ui.painter().rect_filled(rr, egui::CornerRadius::same(5), fg(base, t));
    ui.painter().rect_stroke(rr, egui::CornerRadius::same(5),
                             egui::Stroke::new(1.0_f32, fg(theme.control_border, t)),
                             egui::StrokeKind::Inside);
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
        ui.painter().rect_filled(r, egui::CornerRadius::same(5),
                                 fg(crate::anim::mix(theme.popup, theme.control_hover, hover), t));
    }
    let scale = crate::anim::pressed_scale(ui.ctx(), id, resp.is_pointer_button_down_on());
    tile_icon(ui, icons, icon, r.center(), 16.0 * scale, fg(theme.text, t), t);
    resp.clicked()
}

// ---------------------------------------------------------------------------
// 开始菜单
// ---------------------------------------------------------------------------

/// 磁贴分组：已固定在最前，其余应用按首字母每 3 个字母一组。
/// 标签借用应用/固定项切片，逐帧重建不克隆字符串。
struct TileGroup<'a> {
    title: String,
    tiles: Vec<(&'a str, &'a str)>,
}

const LETTER_BUCKETS: [&str; 10] = ["A–C", "D–F", "G–I", "J–L", "M–O", "P–R", "S–U", "V–X", "Y–Z", "#"];

fn letter_bucket(label: &str) -> usize {
    let c = label.chars().next().unwrap_or('#').to_ascii_uppercase();
    if !c.is_ascii_uppercase() { return LETTER_BUCKETS.len() - 1; }
    ((c as usize - 'A' as usize) / 3).min(LETTER_BUCKETS.len() - 2)
}

fn start_groups<'a>(apps: &'a [AppEntry], pins: &'a [Pin]) -> Vec<TileGroup<'a>> {
    let mut out: Vec<TileGroup<'a>> = Vec::new();
    if !pins.is_empty() {
        out.push(TileGroup {
            title: "已固定".to_string(),
            tiles: pins.iter().take(pinned::MAX_PINS)
                .map(|p| (p.label.as_str(), p.path.as_str())).collect(),
        });
    }
    let mut buckets: Vec<TileGroup<'a>> = LETTER_BUCKETS.iter()
        .map(|t| TileGroup { title: (*t).to_string(), tiles: Vec::new() })
        .collect();
    for app in apps.iter().take(START_TILE_MAX) {
        let b = letter_bucket(&app.label);
        buckets[b].tiles.push((app.label.as_str(), app.target.as_str()));
    }
    out.extend(buckets.into_iter().filter(|g| !g.tiles.is_empty()));
    out
}

/// 磁贴列宽：3 列等宽整除，末列右边界与输入框、按钮落成同一条线。
fn tile_w_for(right_w: f32) -> f32 {
    ((right_w - GAP * (START_TILE_COLS as f32 - 1.0)) / START_TILE_COLS as f32).max(24.0)
}

/// 一组占高：标题行紧跟磁贴行，组末留一道 GAP 与下一组分隔。
fn tile_group_h(rows: usize) -> f32 { START_GROUP_HEAD + rows as f32 * (START_TILE_H + GAP) }

/// 磁贴区排版：只排有磁贴的组，返回 (组下标, 相对内容顶的 y) 与内容总高。
fn tile_layout(groups: &[TileGroup]) -> (Vec<(usize, f32)>, f32) {
    let (mut out, mut y) = (Vec::new(), 0.0_f32);
    for (i, g) in groups.iter().enumerate() {
        if g.tiles.is_empty() { continue; }
        out.push((i, y));
        y += tile_group_h(g.tiles.len().div_ceil(START_TILE_COLS));
    }
    (out, y)
}

/// 右列切分：上半固定高度的磁贴滚动区，下半「固定任意项」，中间留 GAP。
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

/// 电源弹层矩形：贴在电源按钮上方，落在左列内。
fn power_menu_rect(user: Rect) -> Rect {
    let n = POWER_ITEMS.len() as f32;
    let h = POWER_MENU_PAD * 2.0 + n * POWER_ITEM_H + (n - 1.0) * POWER_ROW_GAP;
    Rect::from_min_size(Pos2::new(user.right() - POWER_MENU_W, user.top() - h - GAP),
                        Vec2::new(POWER_MENU_W, h))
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
fn power_action(mode: &str) -> std::io::Result<()> {
    std::process::Command::new("shutdown").arg(mode).spawn().map(|_| ())
}

#[cfg(not(windows))]
fn power_action(_mode: &str) -> std::io::Result<()> {
    Err(std::io::Error::new(std::io::ErrorKind::Unsupported, "当前平台不支持电源操作"))
}

/// 正文分栏：左列（应用列表 + 用户区）、右列（磁贴）。
fn start_columns(body: Rect) -> (Rect, Rect) {
    let area = Rect::from_min_max(Pos2::new(body.left(), body.top() + START_SEARCH_H + 8.0),
                                  body.max);
    let left = Rect::from_min_size(area.min, Vec2::new(START_LEFT_W, area.height()));
    let right = Rect::from_min_max(Pos2::new(left.right() + 10.0, area.top()), area.max);
    (left, right)
}

/// 用户/电源区矩形：贴左列底部。
fn start_user_rect(left: Rect) -> Rect {
    Rect::from_min_size(Pos2::new(left.left(), left.bottom() - START_USER_H),
                        Vec2::new(left.width(), START_USER_H))
}

#[allow(clippy::too_many_arguments)]
fn start_body(
    ui: &mut egui::Ui, body: Rect, a: &mut StartArgs, acts: &mut Acts,
    icons: &mut MonoIconCache, pico: &mut PanelIconCache, theme: &Theme, t: f32,
) {
    let sub = fg(theme.text_sub, t);
    let text = fg(theme.text, t);

    let search_r = Rect::from_min_size(body.min, Vec2::new(body.width(), START_SEARCH_H));
    ui.painter().rect_filled(search_r, egui::CornerRadius::same(8), fg(theme.control_bg, t));
    ui.painter().rect_stroke(search_r, egui::CornerRadius::same(8),
                             egui::Stroke::new(1.0_f32, fg(theme.control_border, t)),
                             egui::StrokeKind::Inside);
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
        ui.painter().rect_stroke(search_r.shrink(1.0), egui::CornerRadius::same(8),
            egui::Stroke::new(1.0_f32,
                fg(crate::anim::mix(theme.control_border, theme.text, focus), t)),
            egui::StrokeKind::Inside);
    }

    let list = launch::matches(a.apps, a.search);
    let (left, right) = start_columns(body);

    // ---- 左列：所有应用（可滚动）+ 底部用户/电源区 -------------------------
    let user_h = START_USER_H;
    let list_h = (left.height() - user_h - GAP).max(60.0);
    let head = Rect::from_min_size(left.min, Vec2::new(left.width(), 16.0));
    let head_label = if a.search.trim().is_empty() {
        format!("所有应用 · {}", list.len())
    } else {
        format!("搜索结果 · {}", list.len())
    };
    section(ui, head, &head_label, sub);

    let list_r = Rect::from_min_max(Pos2::new(left.left(), head.bottom() + 4.0),
                                    Pos2::new(left.right(), left.top() + list_h));
    ui.scope_builder(egui::UiBuilder::new().max_rect(list_r), |ui| {
        ui.set_clip_rect(list_r);
        egui::ScrollArea::vertical()
            .id_salt("zf-start-apps")
            .auto_shrink([false, false])
            .max_height(list_r.height())
            .show(ui, |ui| {
                let w = ui.available_width().max(20.0);
                if list.is_empty() {
                    let (r, _) = ui.allocate_exact_size(Vec2::new(w, 40.0), Sense::hover());
                    let tip = if a.loaded { "没有匹配的应用" } else { "正在扫描应用…" };
                    ui.painter().with_clip_rect(r).text(
                        r.center(), Align2::CENTER_CENTER, tip,
                        FontId::proportional(11.5), sub);
                }
                for (i, app) in list.iter().take(START_LIST_MAX).enumerate() {
                    let (r, resp) = ui.allocate_exact_size(Vec2::new(w, START_ROW_H), Sense::click());
                    let hover = hover_t(ui, ("zf-start-row", i), resp.hovered());
                    if hover > 0.01 {
                        ui.painter().rect_filled(
                            r, egui::CornerRadius::same(3),
                            fg(crate::anim::mix(theme.popup, theme.control_hover, hover), t));
                    }
                    // 滚动到可视区外的行不取图标：否则整份列表会把 64 项缓存冲掉。
                    if list_r.intersects(r) {
                        // 活动行左侧强调条走渐变，与中性高亮块分层。
                        let sel = crate::anim::number(ui.ctx(), ("zf-start-row-sel", i),
                            if resp.hovered() || resp.is_pointer_button_down_on() { 1.0 } else { 0.0 },
                            crate::anim::NORMAL);
                        if sel > 0.01 {
                            let bar = Rect::from_min_size(Pos2::new(r.left(), r.top() + 3.0),
                                Vec2::new(3.0, (r.height() - 6.0).max(2.0)));
                            ui.painter().rect_filled(bar, egui::CornerRadius::same(1),
                                fg(crate::anim::mix(theme.control_border, theme.text, sel), t));
                        }
                        path_icon(ui, pico, icons, &app.label, &app.target,
                                  Pos2::new(r.left() + 14.0, r.center().y), 16.0, text, t);
                    }
                    let lr = start_row_label_rect(r);
                    // 字符预算按可用宽度给，宽字形再交给 clip 截住。
                    ui.painter().with_clip_rect(lr).text(
                        Pos2::new(lr.left(), r.center().y), Align2::LEFT_CENTER,
                        elide(&app.label, ((lr.width() / 6.5) as usize).max(8)),
                        FontId::proportional(11.5), text);
                    if resp.clicked() { acts.launch = Some(app.target.clone()); }
                }
            });
    });

    let user = start_user_rect(left);
    ui.painter().hline(user.x_range(), user.top(),
                       egui::Stroke::new(1.0_f32, fg(theme.control_border, t)));
    let av = Rect::from_center_size(Pos2::new(user.left() + 16.0, user.center().y), Vec2::splat(26.0));
    ui.painter().circle_filled(av.center(), 13.0, fg(theme.control_hover, t));
    let name = user_name();
    let initial = name.chars().next().unwrap_or('?').to_uppercase().to_string();
    ui.painter().with_clip_rect(av).text(av.center(), Align2::CENTER_CENTER, initial,
                                         FontId::proportional(12.0), text);
    let name_r = Rect::from_min_max(Pos2::new(av.right() + 8.0, user.top()),
                                    Pos2::new(user.right() - 64.0, user.bottom()));
    ui.painter().with_clip_rect(name_r).text(Pos2::new(name_r.left(), user.center().y),
        Align2::LEFT_CENTER, elide(&name, 10), FontId::proportional(11.5), text);
    let set_r = Rect::from_center_size(Pos2::new(user.right() - 58.0, user.center().y), Vec2::splat(26.0));
    if icon_button(ui, "zf-start-settings", set_r, MonoIcon::Settings, icons, theme, t) {
        acts.quick = Some("zenfile:settings");
    }
    let power_r = Rect::from_center_size(Pos2::new(user.right() - 28.0, user.center().y), Vec2::splat(26.0));
    if icon_button(ui, "zf-start-power", power_r, MonoIcon::Moon, icons, theme, t) {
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
        let m = crate::anim::rise(power_menu_rect(user), enter, POWER_RISE_PX);
        let at = t * enter;
        ui.painter().rect_filled(m, egui::CornerRadius::same(6), fg(theme.control_bg, at));
        ui.painter().rect_stroke(m, egui::CornerRadius::same(6),
                                 egui::Stroke::new(1.0_f32, fg(theme.control_border, at)),
                                 egui::StrokeKind::Inside);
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
                ui.painter().rect_filled(rr, egui::CornerRadius::same(4),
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

    // ---- 右列：分组磁贴（固定高度滚动区）+ 底部固定入口 -------------------
    let groups = start_groups(&list, a.pins);
    let (tiles_r, pin_r) = start_right_split(right);
    start_tiles(ui, tiles_r, &groups, a.loaded, pico, icons, theme, t, acts);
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

/// 右列磁贴：固定高度滚动区，组标题紧跟自己那组，空组连标题都不画；剩余高度由骨架填满。
#[allow(clippy::too_many_arguments)]
fn start_tiles(ui: &mut egui::Ui, tiles: Rect, groups: &[TileGroup], loaded: bool,
               pico: &mut PanelIconCache, icons: &mut MonoIconCache, theme: &Theme, t: f32,
               acts: &mut Acts) {
    let (w, tile_w) = (tiles.width().max(80.0), tile_w_for(tiles.width().max(80.0)));
    let (offsets, content_h) = tile_layout(groups);
    ui.scope_builder(egui::UiBuilder::new().max_rect(tiles), |ui| {
        ui.set_clip_rect(tiles);
        // 悬浮细条不占布局宽度：网格右边界才能和输入框、按钮对齐成一条线。
        let s = &mut ui.style_mut().spacing.scroll;
        *s = egui::style::ScrollStyle {
            floating: true, floating_width: 4.0, bar_outer_margin: 2.0,
            dormant_handle_opacity: 0.35, ..*s };
        egui::ScrollArea::vertical().id_salt("zf-start-tiles").auto_shrink([false, false])
            .max_height(tiles.height())
            .show(ui, |ui| {
                let origin = ui.min_rect().min;
                ui.set_min_height(content_h.max(tiles.height()));
                let mut seq = 0usize;
                for (gi, top) in offsets {
                    let g = &groups[gi];
                    let head = Rect::from_min_size(Pos2::new(origin.x, origin.y + top),
                                                   Vec2::new(w, START_GROUP_HEAD));
                    section(ui, head, &g.title, fg(theme.text_sub, t));
                    for (k, (label, target)) in g.tiles.iter().enumerate() {
                        let cell = Rect::from_min_size(Pos2::new(
                            origin.x + (k % START_TILE_COLS) as f32 * (tile_w + GAP),
                            origin.y + top + START_GROUP_HEAD
                                + (k / START_TILE_COLS) as f32 * (START_TILE_H + GAP)),
                            Vec2::new(tile_w, START_TILE_H));
                        let resp = ui.interact(cell, ui.id().with(("zf-start-tile-hit", seq)),
                                               Sense::click());
                        start_tile(ui, pico, icons, seq, cell, &resp, tiles, label, target,
                                   theme, t, acts);
                        seq += 1;
                    }
                }
                // 占位只画在剩余区域上：内容顶满时不再盖住磁贴。
                let band = Rect::from_min_max(
                    Pos2::new(origin.x, (origin.y + content_h).max(tiles.top())), tiles.max);
                if band.height() > 40.0 && (!loaded || groups.is_empty()) {
                    tiles_placeholder(ui, band, tile_w, loaded, theme, t);
                }
            });
    });
}

/// 未加载占位：呼吸式骨架磁贴 + “正在扫描应用…”；加载完成改为空态文案。
fn tiles_placeholder(ui: &mut egui::Ui, band: Rect, tile_w: f32, loaded: bool, theme: &Theme,
                     t: f32) {
    let (p, tip) = (ui.painter(), if loaded { "没有匹配的应用" } else { "正在扫描应用…" });
    p.with_clip_rect(band).text(Pos2::new(band.left(), band.top() + 10.0), Align2::LEFT_CENTER,
                               tip, FontId::proportional(11.0), fg(theme.text_sub, t));
    if loaded || band.height() < 40.0 { return; }
    ui.ctx().request_repaint_after(Duration::from_millis(40));
    let k = (ui.ctx().input(|i| i.time) as f32 * 2.4).sin() * 0.5 + 0.5;
    let (a, ghost) = (t * (0.55 + 0.45 * k),
                      crate::anim::mix(theme.popup, theme.control_bg, 0.5 + 0.5 * k));
    for i in 0..2 * START_TILE_COLS {
        let cell = Rect::from_min_size(
            Pos2::new(band.left() + (i % START_TILE_COLS) as f32 * (tile_w + GAP),
                      band.top() + 26.0 + (i / START_TILE_COLS) as f32 * (START_TILE_H + GAP)),
            Vec2::new(tile_w, START_TILE_H));
        if cell.bottom() > band.bottom() { break; }
        p.rect_filled(cell, egui::CornerRadius::same(6), fg(ghost, a));
    }
}

/// 大图标视图：透明底、图标居中、标签下置，仅悬停出浅色选中块。
#[allow(clippy::too_many_arguments)]
fn start_tile(ui: &mut egui::Ui, pico: &mut PanelIconCache, icons: &mut MonoIconCache,
              seq: usize, r: Rect, resp: &egui::Response, vis: Rect, label: &str, target: &str,
              theme: &Theme, t: f32, acts: &mut Acts) {
    // 动画 key 与控件 id 分开：磁贴用分配到的 response，不再重复注册同一矩形。
    let hover = hover_t(ui, ("zf-start-tile", seq), resp.hovered());
    let scale = crate::anim::pressed_scale(ui.ctx(), ("zf-start-tile-press", seq),
                                          resp.is_pointer_button_down_on());
    // 入场：按序号错峰淡入，磁贴不会整块跳出。
    let enter = crate::anim::enter(ui.ctx(), ("zf-start-tile-in", seq), seq as f32 * 0.020, ENTER_SECS);
    let a = t * enter;
    let rr = crate::anim::scale(r, scale);
    // 滚到边界只剩一道圆角上沿的半块磁贴不画：否则底部留下一条残线。
    let seen = rr.intersect(ui.clip_rect());
    if seen.height() < 10.0 { return; }
    if hover > 0.01 {
        ui.painter().rect_filled(rr, egui::CornerRadius::same(4),
            fg(crate::anim::mix(theme.popup, theme.control_hover, hover), a));
    }
    // 滚动区外的磁贴不取图标：240 个磁贴每帧重取 Shell 图标会让首帧卡上百毫秒。
    if vis.intersects(rr) {
        path_icon(ui, pico, icons, label, target,
                  Pos2::new(rr.center().x, rr.center().y - 8.0),
                  24.0, fg(theme.text, a), a);
    }
    ui.painter().with_clip_rect(seen.shrink(3.0)).text(
        Pos2::new(rr.center().x, rr.bottom() - 12.0), Align2::CENTER_CENTER,
        elide(label, START_TILE_LABEL), FontId::proportional(10.5), fg(theme.text, a));
    if resp.clicked() { acts.launch = Some(target.to_string()); }
    if resp.secondary_clicked() { acts.remove_pin = Some(target.to_string()); }
}

// ---------------------------------------------------------------------------
// 控制中心
// ---------------------------------------------------------------------------

/// 控制中心六格：前四格打开应用设置，蓝牙/网络打开系统设置页。
const QUICK_GRID: [(&str, MonoIcon, &'static str, &'static str); 6] = [
    ("系统设置", MonoIcon::Settings, "zenfile:settings", "外观与行为"),
    ("任务栏", MonoIcon::PanelLeft, "zenfile:settings", "布局与图标"),
    ("个性化", MonoIcon::Color, "zenfile:settings", "主题与配色"),
    ("通知", MonoIcon::Spark, "zenfile:settings", "提醒与历史"),
    ("蓝牙", MonoIcon::Link, "ms-settings:bluetooth", "系统蓝牙设置"),
    ("网络", MonoIcon::Cloud, "ms-settings:network", "系统网络设置"),
];
/// 只有网络格拿得到真实状态；蓝牙按需求做占位入口，不画假开关。
const QUICK_NET: usize = 5;

/// 控制中心纵向骨架（相对正文顶部）：(网格顶, 网格底, 滑条顶)。
///
/// 亮度不可用时滑条行仍然占位显示禁用态，所以几何与可用性无关，
/// 页面上不会因为少一行而留出空带。
fn control_metrics(body_h: f32) -> (f32, f32, f32) {
    let grid_top = CTL_SECTION_H + GAP;
    let sliders_h = 2.0 * CTL_SLIDER_ROW;
    let grid_bottom = (body_h - CTL_DENSITY_H - GAP - sliders_h - GAP).max(grid_top + 3.0 * 48.0);
    (grid_top, grid_bottom, grid_bottom + GAP)
}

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

/// 本机是否真有可读的显示亮度：`GetDeviceGammaRamp` 成功且首值 > 0。
#[cfg(windows)]
fn brightness_available() -> bool {
    static AVAILABLE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *AVAILABLE.get_or_init(|| {
        use windows_sys::Win32::Graphics::Gdi::{GetDC, ReleaseDC};
        use windows_sys::Win32::UI::ColorSystem::GetDeviceGammaRamp;
        let mut data = [0u16; 256 * 3];
        unsafe {
            let dc = GetDC(std::ptr::null_mut());
            if dc.is_null() { return false; }
            let ok = GetDeviceGammaRamp(dc, data.as_mut_ptr().cast()) != 0;
            ReleaseDC(std::ptr::null_mut(), dc);
            ok && data[0] > 0
        }
    })
}

#[cfg(not(windows))]
fn brightness_available() -> bool { false }

/// 当前亮度百分比（1..=100），读不到返回 0。
fn brightness_now() -> u32 {
    let first = gamma_first();
    if first == 0 { return 0; }
    ((first as u32 * 100 + 0x7FFF) / 0xFFFF).clamp(1, 100)
}

#[cfg(windows)]
fn gamma_first() -> u16 {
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
    data[0]
}

#[cfg(not(windows))]
fn gamma_first() -> u16 { 0 }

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
    let color = fg(if enabled { theme.text } else { theme.text_faint }, t);
    ui.painter().with_clip_rect(r).text(
        Pos2::new(r.left(), r.center().y), Align2::LEFT_CENTER,
        slider_label(label, pct, enabled), FontId::proportional(10.5), color);

    let sw_w = if switch_on.is_some() { 36.0 } else { 0.0 };
    let label_w = 68.0;
    let track = Rect::from_min_size(Pos2::new(r.left() + label_w, r.center().y - 3.0),
                                    Vec2::new((r.width() - label_w - sw_w - 6.0).max(24.0), 6.0));
    if let Some(on) = switch_on {
        let sid = id.with("switch");
        let hit = Rect::from_center_size(Pos2::new(r.right() - 13.0, r.center().y),
                                        Vec2::new(34.0, 24.0));
        let sresp = ui.interact(hit, sid, Sense::click());
        let on_t = crate::anim::number(ui.ctx(), sid, if on { 1.0 } else { 0.0 }, crate::anim::NORMAL);
        switch(ui.painter(), Pos2::new(r.right() - 2.0, r.center().y), on_t, theme, t, true);
        if sresp.clicked() { out.switched = true; }
    }
    let (corner, base) = (egui::CornerRadius::same(3), fg(slider_track_bg(theme, enabled), t));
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
        egui::CornerRadius::same(3), fg(head, t));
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
    let (grid_top, grid_bottom, sliders_top) = control_metrics(body.height());

    section(ui, Rect::from_min_size(Pos2::new(body.left(), body.top()),
                                    Vec2::new(body.width(), CTL_SECTION_H)), "快速设置", sub);

    let grid = Rect::from_min_max(Pos2::new(body.left(), body.top() + grid_top),
                                  Pos2::new(body.right(), body.top() + grid_bottom));
    let net_on = net_connected();
    for (i, (label, icon, uri, note)) in QUICK_GRID.iter().enumerate() {
        let on = if i == QUICK_NET { Some(net_on) } else { None };
        if quick_cell(ui, icons, i, quick_cell_rect(grid, i), label, *icon, note, on, theme, t) {
            acts.quick = Some(*uri);
        }
    }

    let y = body.top() + sliders_top;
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
    let label_r = Rect::from_min_size(Pos2::new(body.left(), body.bottom() - CTL_DENSITY_H),
                                      Vec2::new(body.width(), 14.0));
    section(ui, label_r, "任务栏布局", sub);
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
        ui.painter().rect_filled(rr, egui::CornerRadius::same(5), fg(base, t));
        ui.painter().rect_stroke(rr, egui::CornerRadius::same(5),
                                 egui::Stroke::new(1.0_f32, fg(theme.control_border, t)),
                                 egui::StrokeKind::Inside);
        ui.painter().with_clip_rect(rr.shrink(3.0)).text(
            rr.center(), Align2::CENTER_CENTER, label, FontId::proportional(11.5), fg(theme.text, t));
        if resp.clicked() { acts.density = Some(*d); }
    }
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
    ui.painter().rect_filled(rr, egui::CornerRadius::same(7), fg(fill, t));
    ui.painter().rect_stroke(rr, egui::CornerRadius::same(7),
                             egui::Stroke::new(1.0_f32, fg(theme.control_border, t)),
                             egui::StrokeKind::Inside);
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

// ---------------------------------------------------------------------------
// 通知中心（小弹窗）
// ---------------------------------------------------------------------------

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
    let items = crate::notify::history_items();
    let n = items.len().min(NOTIFY_ITEMS_MAX);
    if n == 0 {
        // 空态：占满列表区，不留空洞。
        tile_icon(ui, icons, MonoIcon::Info, Pos2::new(list.center().x, list.center().y - 16.0),
                  20.0, faint, t);
        ui.painter().with_clip_rect(list).text(
            Pos2::new(list.center().x, list.center().y + 8.0), Align2::CENTER_CENTER,
            "暂无通知", FontId::proportional(12.0), sub);
        ui.painter().with_clip_rect(list).text(
            Pos2::new(list.center().x, list.center().y + 26.0), Align2::CENTER_CENTER,
            "操作提醒会保留在这里", FontId::proportional(10.0), faint);
    } else {
        let item_h = notify_item_h(list_h, n);
        for (i, (msg, error, stamp)) in items.iter().take(n).enumerate() {
            let r = Rect::from_min_size(Pos2::new(list.left(), list.top() + i as f32 * (item_h + GAP)),
                                        Vec2::new(list.width(), item_h));
            let bg = if *error {
                crate::anim::mix(theme.control_bg, theme.danger, 0.18)
            } else { theme.control_bg };
            // 逐条错峰淡入：最近一条最先出现。
            let enter = crate::anim::enter(ui.ctx(), ("zf-notify-item", i), i as f32 * 0.03, 0.18);
            let a = t * enter * leave.powf(1.0 + i as f32 * 1.5);
            ui.painter().rect_filled(r, egui::CornerRadius::same(6), fg(bg, a));
            tile_icon(ui, icons, if *error { MonoIcon::Info } else { MonoIcon::Spark },
                      Pos2::new(r.left() + 16.0, r.top() + 18.0), 14.0, fg(theme.text_sub, a), a);
            let msg_r = Rect::from_min_max(Pos2::new(r.left() + 30.0, r.top() + 6.0),
                                           Pos2::new(r.right() - 10.0, r.top() + 30.0));
            ui.painter().with_clip_rect(msg_r).text(
                Pos2::new(msg_r.left(), msg_r.center().y), Align2::LEFT_CENTER,
                elide(msg, 26), FontId::proportional(11.5), fg(theme.text, a));
            ui.painter().with_clip_rect(r.shrink(6.0)).text(
                Pos2::new(r.left() + 30.0, r.bottom() - 12.0), Align2::LEFT_CENTER,
                elide(stamp, 20), FontId::proportional(10.0), fg(theme.text_sub, a));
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

fn elide(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars { return s.to_owned(); }
    let mut out: String = s.chars().take(max_chars.saturating_sub(1)).collect();
    out.push('…');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app(s: &str) -> AppEntry { AppEntry { label: s.into(), target: s.into() } }

    fn pin(s: &str) -> Pin { Pin { path: s.into(), label: s.into() } }

    /// 面板外框与正文矩形（与 `show` 内的算法一致）。
    fn bounds(kind: PanelKind) -> (Rect, Rect) {
        let full = Rect::from_min_size(Pos2::ZERO, Vec2::new(panel_w(kind), panel_h(kind)));
        let card = full.shrink(PAD);
        let body = Rect::from_min_max(Pos2::new(card.left(), card.top() + HEAD_H + GAP), card.max);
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

    /// 12 字以内的名字必须完整显示。
    #[test]
    fn tile_labels_keep_twelve_characters() {
        for name in ["Calculator", "SteelSeries", "FluxDown", "FlClash"] {
            assert_eq!(elide(name, START_TILE_LABEL), name, "{name}");
        }
        assert_eq!(elide(&"名".repeat(20), START_TILE_LABEL).chars().count(), START_TILE_LABEL);
        assert_eq!(elide("File Explorer", START_TILE_LABEL), "File Explor…");
    }

    /// 开始菜单右侧按组显示：已固定在前，其余按首字母 3 个一组，每组带标题。
    #[test]
    fn start_tiles_are_grouped_with_titles() {
        let apps: Vec<AppEntry> = ["Alpha", "Beta", "Charlie", "Delta", "Foxtrot", "Zulu",
                                   "1Password", "记事本"]
            .iter().map(|s| app(s)).collect();
        let pins = vec![pin("C:\\a.exe")];
        let g = start_groups(&apps, &pins);
        assert_eq!(g[0].title, "已固定");
        assert_eq!(g[0].tiles.len(), 1);
        let titles: Vec<&str> = g.iter().skip(1).map(|x| x.title.as_str()).collect();
        for want in ["A–C", "D–F", "Y–Z", "#"] {
            assert!(titles.contains(&want), "{want} 缺失: {titles:?}");
        }
        assert_eq!(g.iter().skip(1).map(|x| x.tiles.len()).sum::<usize>(), apps.len());
        assert!(g.len() >= 4, "分组数 {}", g.len());
        assert!(LETTER_BUCKETS.len() == 10);
        // 分组顺序稳定：字母组按桶序递增。
        let idx: Vec<usize> = titles.iter()
            .map(|t| LETTER_BUCKETS.iter().position(|b| b == t).unwrap()).collect();
        assert!(idx.windows(2).all(|w| w[0] < w[1]), "{idx:?}");
    }

    #[test]
    fn letter_bucket_spreads_across_the_alphabet() {
        assert_eq!(letter_bucket("Alpha"), 0);
        assert_eq!(letter_bucket("Echo"), 1);
        assert_eq!(letter_bucket("Zulu"), 8);
        assert_eq!(letter_bucket("记事本"), LETTER_BUCKETS.len() - 1);
        assert_eq!(letter_bucket(""), LETTER_BUCKETS.len() - 1);
    }

    /// 右列：3 列铺满、网格/固定行/选择行同一右边界、左右留白一致、底部留 12px；左列标签整宽。
    #[test]
    fn start_right_edges_align() {
        let (full, body) = bounds(PanelKind::Start);
        let (card, (left, right)) = (full.shrink(PAD), start_columns(body));
        let (tiles, pin) = start_right_split(right);
        let (input, fix, file, folder) = pin_input_rects(pin);
        let grid = tiles.left() + tile_w_for(tiles.width()) * START_TILE_COLS as f32
            + GAP * (START_TILE_COLS as f32 - 1.0);
        assert_eq!(START_TILE_COLS, 3);
        for (name, x) in [("网格", grid), ("固定行", fix.right()), ("选择行", folder.right())] {
            assert!((x - right.right()).abs() < 0.01, "{name} 右边界 {x} != {}", right.right());
        }
        assert!((right.right() - card.right()).abs() < 0.01
                && (right.left() - card.left() - START_LEFT_W - 10.0).abs() < 0.01
                && (tiles.right() - grid).abs() < 0.01, "左右留白必须等于 PAD，末列贴右边界");
        assert!((input.right() + GAP - fix.left()).abs() < 0.01
                && (file.right() + GAP - folder.left()).abs() < 0.01
                && !input.intersects(fix) && !file.intersects(folder), "行内控件重叠");
        assert!(panel_h(PanelKind::Start) - folder.bottom() >= 12.0 - 0.01, "按钮距面板底不足 12px");
        // 左列标签：列区可用到 right 侧 95px 的部分也必须用上。
        let lr = start_row_label_rect(Rect::from_min_size(left.min, Vec2::new(left.width(), START_ROW_H)));
        let budget = (lr.width() / 6.5) as usize;
        assert!((lr.width() - (left.width() - 34.0)).abs() < 0.01 && budget > 16, "标签仍被压窄");
        assert!(lr.left() > left.left() + 16.0 && lr.right() < left.right(), "标签溢出列区");
        assert!(elide(&"A".repeat(60), budget).chars().count() > 16, "仍按 16 字截断");
    }

    /// 组标题紧跟自己那组磁贴：无磁贴的组连标题都不画，不会留下孤立标题。
    #[test]
    fn tile_headers_sit_with_their_own_tiles() {
        let apps: Vec<AppEntry> = ["Alpha", "Delta", "Zulu", "记事本"].iter().map(|s| app(s)).collect();
        let pins = vec![pin("C:\\a.exe"), pin("C:\\b.exe"), pin("C:\\c.exe"), pin("C:\\d.exe")];
        let mut g = start_groups(&apps, &pins);
        g.insert(1, TileGroup { title: "空组".into(), tiles: Vec::new() });
        let (offs, content_h) = tile_layout(&g);
        assert_eq!(offs.len(), g.iter().filter(|x| !x.tiles.is_empty()).count());
        assert!(!offs.iter().any(|(i, _)| g[*i].title == "空组"), "空组标题被画出来");
        let mut expect = 0.0_f32;
        for (i, y) in &offs {
            // 组顶紧接上一组底：中间不留空带，标题紧跟自己那组磁贴。
            let h = tile_group_h(g[*i].tiles.len().div_ceil(START_TILE_COLS));
            assert!((*y - expect).abs() < 0.01, "组 {i} 顶 {y} 与上一组底 {expect} 之间有空白");
            assert!(h > START_GROUP_HEAD + START_TILE_H - 0.01, "组 {i} 只有标题没有磁贴");
            expect = *y + h;
        }
        assert!((content_h - expect).abs() < 0.01, "内容高度 {content_h} != {expect}");
        // 固定高度的滚动区：网格与「固定任意项」之间留 GAP，高度不随内容变。
        let right = start_columns(bounds(PanelKind::Start).1).1;
        let (tiles, pin_r) = start_right_split(right);
        assert!((pin_r.top() - tiles.bottom() - GAP).abs() < 0.01
                && (tiles.height() - (right.height() - START_PIN_H - GAP)).abs() < 0.01,
                "网格与固定区之间必须留 GAP，滚动区高度固定");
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
        assert!(c.items.len() < PANEL_ICON_MAX);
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

    /// Win11 控制网格：2 列 × 3 格铺满网格区，滑条紧贴其下，底部布局行贴正文底。
    #[test]
    fn control_grid_is_two_columns_of_three_rows() {
        assert_eq!(CTL_COLS, 2);
        assert_eq!(QUICK_GRID.len(), CTL_COLS * CTL_ROWS);
        let (_, body) = bounds(PanelKind::Control);
        let (grid_top, grid_bottom, sliders_top) = control_metrics(body.height());
        let grid = Rect::from_min_max(Pos2::new(body.left(), body.top() + grid_top),
                                      Pos2::new(body.right(), body.top() + grid_bottom));
        let rects: Vec<Rect> = (0..QUICK_GRID.len()).map(|i| quick_cell_rect(grid, i)).collect();
        for r in &rects {
            assert!(grid.expand(0.01).contains_rect(*r), "{r:?} 越出网格 {grid:?}");
        }
        for a in 0..rects.len() {
            for b in a + 1..rects.len() {
                assert!(!rects[a].intersects(rects[b]), "格子重叠 {a}/{b}");
            }
        }
        // 末行贴网格底、右列贴网格右：网格填满，不留空带。
        assert!((rects[5].bottom() - grid.bottom()).abs() < 0.5);
        assert!((rects[5].right() - grid.right()).abs() < 0.5);
        assert!(rects[0].width() > rects[0].height(), "格子应是横向长条");
        // 滑条紧贴网格下方（间距 ≤ GAP），整页高度被用到最后一像素：没有 70px 空洞。
        assert!(sliders_top - grid_bottom <= GAP + 0.01);
        let used = sliders_top + 2.0 * CTL_SLIDER_ROW + GAP + CTL_DENSITY_H;
        assert!((used - body.height()).abs() < 0.5, "used={used} body={}", body.height());
    }

    /// 快捷格必须带图标：六格图标各不相同，入口 URI 齐全。
    #[test]
    fn quick_cells_carry_distinct_icons() {
        let mut seen = std::collections::HashSet::new();
        for (label, icon, uri, note) in QUICK_GRID {
            assert!(!label.is_empty() && !note.is_empty());
            assert!(uri.starts_with("zenfile:") || uri.starts_with("ms-settings:"), "{uri}");
            assert!(seen.insert(icon), "图标重复: {label}");
        }
        assert_eq!(seen.len(), QUICK_GRID.len());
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

    /// 关闭叉无条件绘制：三种面板都要有两段线（不依赖图标纹理）。
    #[test]
    fn close_button_is_drawn_on_every_panel() {
        for kind in ALL {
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
        if !probe {
            eprintln!("跳过：图标资源不可用，纹理取不到");
            return;
        }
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
            let pins: Vec<Pin> = Vec::new();

            let out = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().frame(egui::Frame::NONE).show(ctx, |ui| {
                    neutral_visuals(ui, &theme);
                    let mut a = StartArgs {
                        search: &mut search,
                        new_pin: &mut new_pin,
                        apps: &[],
                        loaded: true,
                        pins: &pins,
                        pick_file: &mut pick_file,
                        pick_folder: &mut pick_folder,
                        power_menu: &mut pm,
                        power_pending: &mut pending,
                        power_gen: &mut gen,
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
        let (full, body) = bounds(PanelKind::Start);
        let card = full.shrink(PAD);
        let (left, _) = start_columns(body);
        let user = start_user_rect(left);
        let m = power_menu_rect(user);
        assert!(card.contains_rect(m), "弹层越出卡片 {m:?} / {card:?}");
        assert!(left.contains_rect(m), "弹层越出左列 {m:?} / {left:?}");
        assert!(m.bottom() <= user.top(), "弹层压住用户区 {m:?} / {user:?}");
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
        let pins: Vec<Pin> = Vec::new();
        let mut acts = Acts::default();
        let mut draw = |t: f64| {
            let mut a = StartArgs {
                search: &mut search, new_pin: &mut new_pin, apps: &[], loaded: true, pins: &pins,
                pick_file: &mut pick_file, pick_folder: &mut pick_folder,
                power_menu: &mut open, power_pending: &mut pending, power_gen: &mut gen,
            };
            let input = egui::RawInput { time: Some(t), ..Default::default() };
            let out = ctx.run(input, |ctx| {
                egui::CentralPanel::default().frame(egui::Frame::NONE).show(ctx, |ui| {
                    neutral_visuals(ui, &theme);
                    start_body(ui, body, &mut a, &mut acts, &mut icons, &mut pico, &theme, 1.0);
                });
            });
            out.shapes
        };
        draw(0.0);
        let shapes = draw(0.5);
        let inside = shapes.iter()
            .map(|cs| cs.shape.visual_bounding_rect().intersect(cs.clip_rect))
            .filter(|r| r.is_finite() && r.width() > 0.0 && m.contains_rect(*r))
            .count();
        assert!(inside >= POWER_ITEMS.len(), "弹层只画了 {inside} 个图元");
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
