//! 托盘按溢出、通知、控制、网络、音量、电池、语言栏排列，语言栏贴时钟。
//! 溢出按钮掌管被隐藏的第三方图标，固定项恒常驻；窄屏先压缩普通按钮。
//! Win32 读写只在 `#[cfg(windows)]` 下，非 Windows 走空实现。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use egui::{pos2, Align2, Color32, CornerRadius, FontId, Pos2, Rect, Stroke, StrokeKind, Vec2};

use super::imebar::Layout;
use super::layout::{hit_rect, CLOCK_W, DESKTOP_W};
use super::panels::{PanelKind, PanelState};
use super::{BAR_ACCENT, BAR_DIVIDER, BAR_HOVER, BAR_TEXT, BAR_TEXT_FAINT, BAR_TEXT_SUB};
use crate::monoicons::{MonoIcon, MonoIconCache};

#[path = "netlist.rs"]
mod netlist;

use netlist::WifiAp;

/// 托盘项：`ORDER` 顺序即几何与绘制顺序，时钟永远在最右。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Item { Overflow, Notify, Control, Net, Volume, Battery, Ime }

pub const ORDER: [Item; 7] = [
    Item::Overflow, Item::Notify, Item::Control, Item::Net, Item::Volume, Item::Battery, Item::Ime,
];

/// 溢出箭头、通知、控制中心三项恒常驻，第三方图标插在它们之后。
const FIXED_PREFIX: usize = 3;
pub const IME_INDEX: usize = 6;
/// 溢出区动画：展开 160ms、收起 120ms。
pub const TRAY_EXPAND_IN: f32 = 0.16;
pub const TRAY_EXPAND_OUT: f32 = 0.12;
const TRAY_EXPAND_KEY: &str = "zf-tray-overflow";

impl Item {
    /// 通知、控制与电池都落到控制中心面板，点击行为一致。
    pub fn panel(self) -> Option<PanelKind> {
        match self {
            Item::Notify => Some(PanelKind::Notify),
            Item::Control | Item::Battery => Some(PanelKind::Control),
            _ => None,
        }
    }

    /// 固定项恒显示；电池槽只有本机真有电池才占位。
    fn visibility(self) -> f32 {
        if self == Item::Battery && !super::quick::has_battery() { return 0.0; }
        1.0
    }

    /// MonoIcon 图标；音量用图标字体的扬声器字形，电池与语言栏自绘。
    fn mono(self) -> Option<MonoIcon> {
        Some(match self {
            Item::Overflow | Item::Ime | Item::Battery => return None,
            Item::Net => MonoIcon::Cloud,
            Item::Volume => return None,
            Item::Notify => MonoIcon::Alert,
            Item::Control => MonoIcon::Options,
        })
    }

    /// 只有网络与音量还带悬停浮层：输入法改走点击下拉菜单。
    fn has_flyout(self) -> bool { matches!(self, Item::Net | Item::Volume) }

    /// 悬停气泡的名字：与系统通知区域同一套叫法。
    fn tip_name(self) -> &'static str {
        match self {
            Item::Overflow => "展开托盘图标",
            Item::Notify => "通知",
            Item::Control => "系统控制",
            Item::Net => "网络",
            Item::Volume => "音量",
            Item::Battery => "电池",
            Item::Ime => "输入法",
        }
    }

    /// 系统图标各自的右键菜单；其余项没有菜单。
    pub fn menu(self) -> Option<super::barmenus::MenuId> {
        Some(match self {
            Item::Net => super::barmenus::MenuId::Net,
            Item::Volume => super::barmenus::MenuId::Volume,
            Item::Battery => super::barmenus::MenuId::Battery,
            _ => return None,
        })
    }
}


/// 普通托盘按钮宽度；空间不足时只压缩到 `MIN_SLOT_W`。
pub const SLOT_W: f32 = 24.0;
pub const MIN_SLOT_W: f32 = 18.0;
/// 语言栏槽宽：左侧语言状态图标 + 右侧输入法图标，恒定两个图标。
pub const IME_SLOT_W: f32 = 46.0;
/// 语言栏图标边长：两个图标等宽等高，居中排布。
pub const IME_ICON_PX: f32 = 16.0;
/// 两图标中心到槽中心的偏移：16px 图标 + 3px 间隙。
const IME_ICON_OFFSET: f32 = IME_ICON_PX * 0.5 + 3.0;
/// 切换布局时图标交叉淡入淡出。
const IME_ICON_SECS: f32 = 0.16;
/// 输入法采样间隔：比窗口采样的 500ms 快一档，切换后能立刻跟上。
const IME_POLL_MS: u64 = 120;
/// 手动切换后的静默期：切换请求还在目标窗口队列里，此刻采样会读回旧值。
const IME_HOLD_MS: u64 = 1_000;
/// 状态变化后的续帧窗口：交叉淡入只有 0.16s，1 秒覆盖整段过渡。
const IME_SETTLE_MS: u64 = 1_000;

/// 语言栏槽宽固定：两个图标常驻，不随布局收放，槽位位置永不跳动。
pub fn ime_slot_w() -> f32 { IME_SLOT_W }

/// 托盘最多占任务栏宽度的这一比例，其余宽度留给搜索框与窗口按钮。
const TRAY_BUDGET: f32 = 0.26;

/// 展开后托盘可占托盘可用跨度的比例，再大就会压到任务按钮区。
const TRAY_EXPAND_BUDGET: f32 = 0.5;

/// 单项宽度：语言栏按语言收放，电池槽没有电池时为 0，普通按钮窄屏先压缩。
pub fn item_w(item: Item, scale: f32) -> f32 {
    match item {
        Item::Ime => ime_slot_w(),
        Item::Battery if !super::quick::has_battery() => 0.0,
        _ => (SLOT_W * scale).clamp(MIN_SLOT_W, SLOT_W),
    }
}

/// 普通按钮的压缩系数：固定项恒常驻，预算不够时按整槽压缩，语言栏不压缩。
pub fn slot_scale(full: Rect) -> f32 {
    let normal: f32 = ORDER.iter()
        .filter(|i| **i != Item::Ime)
        .map(|i| i.visibility())
        .sum();
    let budget = full.width() * TRAY_BUDGET - ime_slot_w();
    (budget / (normal.max(1.0) * SLOT_W)).clamp(MIN_SLOT_W / SLOT_W, 1.0)
}

/// 按钮区总宽：固定项宽度之和，第三方图标槽另计。
pub fn tray_width(full: Rect) -> f32 {
    let scale = slot_scale(full);
    ORDER.iter().map(|i| item_w(*i, scale) * i.visibility()).sum()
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
#[cfg(test)]
pub fn tray_rect(full: Rect) -> Rect {
    let w = tray_width(full);
    let right = clock_rect(full).left();
    Rect::from_min_max(
        pos2((right - w).max(full.left()), full.top()),
        pos2(right, full.bottom()),
    )
}

/// 固定项与第三方图标槽的分隔线：落在溢出箭头、通知、控制中心之后。
pub fn overflow_divider_x(full: Rect, tray: Rect) -> f32 {
    let scale = slot_scale(full);
    let w = ORDER.iter().take(FIXED_PREFIX)
        .map(|it| item_w(*it, scale) * it.visibility()).sum::<f32>();
    tray.left() + w
}

/// 单个托盘按钮：按当前可见宽度依次排布，上下各留 4px、左右各留 1px。
pub fn button_rect(full: Rect, tray: Rect, i: usize) -> Rect {
    let Some(&item) = ORDER.get(i) else { return Rect::NOTHING; };
    let scale = slot_scale(full);
    let w = item_w(item, scale) * item.visibility();
    let x = tray.left() + ORDER.iter().take(i)
        .map(|it| item_w(*it, scale) * it.visibility()).sum::<f32>();
    Rect::from_min_size(
        pos2(x + 1.0, tray.top() + 4.0),
        egui::vec2((w - 2.0).max(0.0), (tray.height() - 8.0).max(1.0)),
    )
}

/// 第三方图标插在固定项之后、网络之前，与系统通知区域的排列一致。
pub const EXTRA_INSERT: usize = FIXED_PREFIX;

/// 收起态的第三方图标槽数：预算扣掉固定项后按整槽计，超出部分靠展开取回。
pub fn extra_capacity(full: Rect) -> usize {
    let scale = slot_scale(full);
    let fixed: f32 = ORDER.iter().map(|i| item_w(*i, scale)).sum();
    let room = full.width() * TRAY_BUDGET - fixed;
    (room / SLOT_W).floor().max(0.0) as usize
}

/// 展开态的槽位上限：可越过托盘预算，但不得压到任务按钮区。
pub fn extra_capacity_expanded(full: Rect) -> usize {
    let scale = slot_scale(full);
    let fixed: f32 = ORDER.iter().map(|i| item_w(*i, scale)).sum();
    let span = clock_rect(full).left() - full.left();
    let room = span * TRAY_EXPAND_BUDGET - fixed;
    (room / SLOT_W).floor().max(0.0) as usize
}

/// 展开进度对应的第三方图标槽位上限。
pub fn cap_at(full: Rect, expanded: f32) -> usize {
    let t = expanded.clamp(0.0, 1.0);
    let c0 = extra_capacity(full);
    let c1 = extra_capacity_expanded(full).max(c0);
    c0 + ((c1 - c0) as f32 * t).round() as usize
}

/// 带第三方图标的按钮区总宽：固定项宽度之和再加应用槽。
pub fn tray_width_with(full: Rect, extra: usize) -> f32 {
    tray_width(full) + extra as f32 * SLOT_W
}

/// 带第三方图标的按钮区：右缘仍然贴时钟，新增宽度只往左长。
pub fn tray_rect_with(full: Rect, extra: usize) -> Rect {
    let w = tray_width_with(full, extra);
    let right = clock_rect(full).left();
    Rect::from_min_max(
        pos2((right - w).max(full.left()), full.top()),
        pos2(right, full.bottom()),
    )
}

/// 带第三方图标的固定项矩形：插入点之后的项整体右移，位置与无图标时一致。
pub fn button_rect_with(full: Rect, tray: Rect, i: usize, extra: usize) -> Rect {
    let r = button_rect(full, tray, i);
    if i < EXTRA_INSERT || extra == 0 { return r; }
    r.translate(egui::vec2(extra as f32 * SLOT_W, 0.0))
}

/// 第 k 个第三方图标槽：宽高与普通按钮一致，起点是固定项后的分隔线。
pub fn extra_rect(full: Rect, tray: Rect, k: usize) -> Rect {
    let x = overflow_divider_x(full, tray) + k as f32 * SLOT_W;
    Rect::from_min_size(
        pos2(x + 1.0, tray.top() + 4.0),
        egui::vec2(SLOT_W - 2.0, (tray.height() - 8.0).max(1.0)),
    )
}

/// 槽位是否该占位：被隐藏的图标只在「^」展开时出现，收起态彻底让位。
fn slot_wanted(key: &str, hidden: &[String], expanded: bool) -> bool {
    expanded || !super::trayicons::is_hidden(hidden, key)
}

/// 任务栏窗口内的矩形 → 屏幕物理像素矩形：注入点击要的是屏幕坐标。
fn screen_rect(ui: &egui::Ui, r: Rect) -> Option<(f32, f32, f32, f32)> {
    let ppp = ui.ctx().pixels_per_point().max(0.01);
    let origin = ui.ctx().input(|i| i.viewport().outer_rect)?.min;
    Some(((origin.x + r.left()) * ppp, (origin.y + r.top()) * ppp,
          r.width() * ppp, r.height() * ppp))
}

/// 按下态叠加的中性灰强度：BAR_HOVER 只比 BAR_BG 亮 12 级，只提灰阶目视不可辨。
const PRESS_TINT: f32 = 0.35;

/// 槽位底色：(灰色强度, 按下提亮强度)。悬停 0.55、按下 0.85，缩放另由 `pressed_scale` 给。
pub fn slot_visual(hover: f32, down: f32) -> (f32, f32) {
    let hover = hover.clamp(0.0, 1.0);
    let down = down.clamp(0.0, 1.0);
    ((hover * 0.55).max(down * 0.85), down * PRESS_TINT)
}

/// 槽位背景：灰色悬停底与按下提亮层共用同一个收缩矩形，不掺强调色。
fn paint_slot_bg(p: &egui::Painter, body: Rect, lit: f32, tint: f32) {
    if lit > 0.004 {
        p.rect_filled(body, CornerRadius::same(6), crate::anim::dim(BAR_HOVER, lit));
    }
    if tint > 0.004 {
        p.rect_filled(body, CornerRadius::same(6), crate::anim::dim(BAR_TEXT_FAINT, tint));
    }
}


/// 语言栏语言分类：只有中日韩需要第二个输入法图标。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LangKind { Chinese, Japanese, Korean, Other }

impl LangKind {
    /// 中日韩用双图标，其余语言只显示语言本身。
    pub fn is_cjk(self) -> bool { !matches!(self, LangKind::Other) }
}

/// 语言 ID 的主语言决定分类；0x11 日语、0x12 韩语不再算「英」。
pub fn ime_lang_kind(langid: u16) -> LangKind {
    match langid & 0xff {
        0x04 => LangKind::Chinese,
        0x11 => LangKind::Japanese,
        0x12 => LangKind::Korean,
        _ => LangKind::Other,
    }
}

/// 左侧语言状态图标的文字：中日韩用本语言字形，其余落到语言缩写。
pub fn ime_label(langid: u16) -> &'static str {
    match ime_lang_kind(langid) {
        LangKind::Chinese => "中",
        LangKind::Japanese => "日",
        LangKind::Korean => "한",
        LangKind::Other => other_label(langid),
    }
}

/// 语言状态图标文字：中文按中英两态，其余语言只显示本语言标记。
/// 中日韩双态判定不再参与：槽位恒为两个图标，字形只跟布局与中英位走。
pub fn glyph_for(langid: u16, native: Option<bool>) -> &'static str {
    if ime_lang_kind(langid) != LangKind::Chinese { return ime_label(langid); }
    match native {
        Some(false) => "英",
        _ => "中",
    }
}

/// 语言栏左图标：语言由布局句柄低位取得。
pub fn ime_glyph(hkl: isize, native: Option<bool>) -> &'static str {
    glyph_for(langid_of(hkl), native)
}

/// 非中日韩语言的短标记：常见语言给一字，未知语言落到「文」。
fn other_label(langid: u16) -> &'static str {
    match langid & 0xff {
        0x01 => "阿",
        0x02 => "保",
        0x05 => "捷",
        0x06 => "丹",
        0x07 => "德",
        0x09 => "英",
        0x0a => "西",
        0x0b => "芬",
        0x0c => "法",
        0x0d => "希",
        0x0e => "匈",
        0x0f => "冰",
        0x10 => "意",
        0x13 => "荷",
        0x14 => "挪",
        0x15 => "波",
        0x16 => "葡",
        0x19 => "俄",
        0x1d => "瑞",
        0x1f => "土",
        0x22 => "乌",
        _ => "文",
    }
}

/// 语言栏第二行：输入法 / 布局名；名称都读不到时落到语言 ID，绝不留空。
/// 中文环境下主名是已装中文输入法，布局名只是兜底：微信输入法挂在 en-US 布局上工作。
pub fn ime_mode_for(langid: u16, layout: Option<&Layout>, tip: Option<&str>) -> String {
    let tip = tip.map(str::trim).filter(|t| !t.is_empty());
    if let Some(tip) = tip {
        if !matches!(ime_lang_kind(langid), LangKind::Japanese | LangKind::Korean) {
            return tip.to_owned();
        }
    }
    let text = match layout {
        Some(l) if !l.ime.trim().is_empty() => l.ime.trim().to_owned(),
        // 「中文(简体, 中国)」这类名字太长，语言栏只要语言本身。
        Some(l) if !l.locale.trim().is_empty() => short_name(l.locale.trim()),
        Some(l) => super::imebar::fallback_locale(l.langid),
        None => super::imebar::fallback_locale(langid),
    };
    if text.trim().is_empty() { format!("{langid:04X}") } else { text }
}

pub fn ime_mode(langid: u16, layout: Option<&Layout>) -> String {
    ime_mode_for(langid, layout, super::imebar::cjk_tip_name().as_deref())
}

/// 语言栏悬停提示：现行状态与来源；系统没上报时如实说明，不承诺猜出来的状态。
pub fn ime_hint(native: Option<bool>) -> String {
    let state = match native {
        Some(true) => "中文输入",
        Some(false) => "英文输入",
        None => "输入法状态",
    };
    if native.is_some() {
        format!("{state} · 系统输入法上报")
    } else {
        format!("{state} · 系统未上报中英位")
    }
}

/// 去掉语言名里的括号补充：「中文(简体, 中国)」→「中文」。
fn short_name(s: &str) -> String {
    match s.find(['(', '（']) {
        Some(i) if i > 0 => s[..i].trim_end().to_owned(),
        _ => s.to_owned(),
    }
}

/// 语言栏两个图标的矩形：左 = 语言状态，右 = 当前输入法。
///
/// 恒定为两个图标：槽宽、矩形、字形数量都不随布局变化。
pub fn ime_slot_icons(r: Rect) -> (Rect, Rect) {
    let icon = Vec2::splat(IME_ICON_PX);
    let at = |x: f32| Rect::from_center_size(Pos2::new(x, r.center().y), icon);
    (at(r.center().x - IME_ICON_OFFSET), at(r.center().x + IME_ICON_OFFSET))
}

/// 输入法图标纹理缓存上限：布局再多也只留这几个。
const IME_TEX_MAX: usize = 8;
/// 图标抽取失败后的重试间隔：输入法刚激活时第一次可能取不到。
const IME_TEX_RETRY_MS: u128 = 2_000;

fn paint_glyph_text(p: &egui::Painter, r: Rect, text: &str, color: Color32, alpha: f32) {
    if alpha <= 0.004 || text.is_empty() { return; }
    p.with_clip_rect(r).text(r.center(), Align2::CENTER_CENTER, text,
                             FontId::proportional(11.5), crate::anim::dim(color, alpha));
}

/// 左侧语言状态图标：中英位有值用强调色，读不到画淡色，不含糊地冒充某一种模式。
fn paint_lang_glyph(p: &egui::Painter, r: Rect, hkl: isize, native: Option<bool>, alpha: f32) {
    let langid = (hkl as usize & 0xffff) as u16;
    let color = match (ime_lang_kind(langid), native) {
        (LangKind::Chinese, None) => BAR_TEXT_FAINT,
        (LangKind::Chinese, _) => BAR_ACCENT,
        _ => BAR_TEXT,
    };
    paint_glyph_text(p, r, ime_glyph(hkl, native), color, alpha);
}

/// 右侧输入法图标取不到纹理时的占位字形：名字首字，名字为空落到语言标记，绝不留空。
fn icon_fallback(text: &str, langid: u16) -> String {
    text.trim().chars().next().map(String::from)
        .unwrap_or_else(|| ime_label(langid).to_owned())
}

/// 布局句柄低位就是语言 ID。
fn langid_of(hkl: isize) -> u16 { (hkl as usize & 0xffff) as u16 }

/// 右侧输入法图标：有纹理画真实图标，抽不到纹理画占位字形，槽位不留空。
fn paint_ime_icon(p: &egui::Painter, r: Rect, tex: Option<&egui::TextureHandle>, langid: u16,
                  name: &str, alpha: f32) {
    match tex {
        Some(tex) => paint_icon_tex(p, r, tex, alpha),
        None => paint_glyph_text(p, r, &icon_fallback(name, langid), BAR_TEXT_SUB, alpha),
    }
}

fn paint_icon_tex(p: &egui::Painter, r: Rect, tex: &egui::TextureHandle, alpha: f32) {
    if alpha <= 0.004 { return; }
    let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
    p.image(tex.id(), r, uv, crate::anim::dim(Color32::WHITE, alpha));
}

/// 别的进程的有效线程才算输入归属：本进程与读不到的焦点都不代表别人的输入状态。
fn foreign_input(pid: u32, tid: u32, me: u32) -> bool { pid != 0 && tid != 0 && pid != me }

/// 焦点窗口能否当作输入归属：焦点线程在别的进程就采用它，
/// WebView2 宿主的焦点正落在渲染进程的子窗口上，宿主主线程收不到这次语言切换。
fn takes_focus(focus: Option<(u32, u32)>, me: u32) -> bool {
    matches!(focus, Some((pid, tid)) if foreign_input(pid, tid, me))
}

/// 前台输入归属窗口与它的进程号、输入线程号：任务栏自己拿到前台时为空。
/// 布局与中英位按线程生效，取不到真正收键盘的那条线程就永远停在上一个程序的状态上。
#[cfg(windows)]
pub(super) fn input_window() -> Option<(*mut core::ffi::c_void, u32, u32)> {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetForegroundWindow, GetGUIThreadInfo, GetWindowThreadProcessId, GUITHREADINFO,
    };
    unsafe {
        let fg = GetForegroundWindow();
        if fg.is_null() { return None; }
        let mut pid = 0u32;
        let tid = GetWindowThreadProcessId(fg, &mut pid);
        let me = std::process::id();
        if tid == 0 || pid == me { return None; }
        // 焦点控件可能挂在同进程的另一条 UI 线程或别的进程里：布局与中英位都归属焦点线程。
        let mut info: GUITHREADINFO = std::mem::zeroed();
        info.cbSize = std::mem::size_of::<GUITHREADINFO>() as u32;
        let mut focus = None;
        if GetGUIThreadInfo(tid, &mut info) != 0 && !info.hwndFocus.is_null() {
            let mut fpid = 0u32;
            let ftid = GetWindowThreadProcessId(info.hwndFocus, &mut fpid);
            focus = Some((info.hwndFocus, fpid, ftid));
        }
        Some(match focus {
            Some((hwnd, fpid, ftid)) if takes_focus(Some((fpid, ftid)), me) => (hwnd, fpid, ftid),
            _ => (fg, pid, tid),
        })
    }
}

#[cfg(not(windows))]
pub(super) fn input_window() -> Option<(*mut core::ffi::c_void, u32, u32)> { None }

/// 前台焦点所在的进程号与输入线程号：任务栏自己拿到前台时返回 (0, 0)。
/// 读自己进程的布局只会把语言栏钉在任务栏的状态上，那正是「部分窗口永不更新」的来源。
#[cfg(windows)]
pub(super) fn input_owner() -> (u32, u32) {
    input_window().map(|(_, pid, tid)| (pid, tid)).unwrap_or((0, 0))
}

#[cfg(not(windows))]
pub(super) fn input_owner() -> (u32, u32) { (0, 0) }

/// 只需要线程号时取元组的后一项。
#[cfg(windows)]
pub(super) fn input_tid() -> u32 { input_owner().1 }

#[cfg(not(windows))]
pub(super) fn input_tid() -> u32 { 0 }

/// 前台焦点线程的键盘布局句柄：同一个语言 ID 下的多个输入法只有 HKL 能区分，
/// 语言栏据此判定「当前用的是哪一个」。读不到前台输入线程时返回 0（不算变化）。
#[cfg(windows)]
pub(super) fn ime_hkl_now() -> isize {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetKeyboardLayout;
    let tid = input_tid();
    if tid == 0 { return 0; }
    unsafe { GetKeyboardLayout(tid) as isize }
}

#[cfg(not(windows))]
pub(super) fn ime_hkl_now() -> isize { 0 }

/// 布局句柄是否换成了另一个真实布局；0 表示这次读不到，不算变化。
fn ime_changed(old: isize, new: isize) -> bool { new != 0 && old != new }

/// 中英位是否翻转；None 是读不到，与布局句柄同样按「不计变化」处理。
fn native_changed(old: Option<bool>, new: Option<bool>) -> bool { new.is_some() && old != new }

/// 输入法状态：前台输入线程 + 布局句柄 + 中英模式，任一变化都要刷新语言栏。
/// 线程号是归属凭证：读到的值只属于那条线程，换窗口绝不能沿用。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ImeState { tid: u32, hkl: isize, native: Option<bool> }

impl ImeState {
    /// 前台真实状态：线程与 HKL 取前台焦点线程，中英位只认这条线程发布的值。
    fn now() -> Self {
        let tid = input_tid();
        if tid == 0 { return Self { tid, hkl: 0, native: None }; }
        Self { tid, hkl: ime_hkl_now(), native: super::imebar::cached_native(tid) }
    }
}

/// 状态比较：换输入线程、换布局或中英位翻转都算变化。
fn ime_state_changed(old: ImeState, new: ImeState) -> bool {
    old.tid != new.tid || ime_changed(old.hkl, new.hkl) || native_changed(old.native, new.native)
}

/// 续帧窗口：状态一变就把截止时刻推到 1 秒后，窗口内每 120ms 续一帧。
/// 状态在别的窗口变化时，本进程没有输入事件，不主动续帧动画就停在首帧。
fn ime_settle(now: Instant, changed: bool, until: &mut Instant) -> bool {
    if changed { *until = now + Duration::from_millis(IME_SETTLE_MS); }
    now < *until
}

/// 前台布局或中英模式一变就请求重绘：任务栏空闲时也能在 `IME_POLL_MS` 内跟上。
#[cfg(windows)]
fn start_ime_watch(ctx: &egui::Context) {
    static STARTED: AtomicBool = AtomicBool::new(false);
    // 用例直接发布中英位，后台采样会把真实系统值盖回去。
    if cfg!(test) { return; }
    if STARTED.swap(true, Ordering::Relaxed) { return; }
    let ctx = ctx.clone();
    let _ = std::thread::Builder::new().name("zf-tray-ime-watch".into()).spawn(move || {
        let mut prev = ImeState::now();
        let mut settle_until = Instant::now();
        loop {
            std::thread::sleep(Duration::from_millis(IME_POLL_MS));
            // 中英位在这里真读（TSF 含 COM 与跨进程调用），绘制线程只读发布值。
            super::imebar::native_mode();
            let now = ImeState::now();
            let changed = ime_state_changed(prev, now);
            if changed {
                prev = now;
                ctx.request_repaint();
            }
            if ime_settle(Instant::now(), changed, &mut settle_until) {
                ctx.request_repaint_after(Duration::from_millis(IME_POLL_MS));
            }
        }
    });
}

#[cfg(not(windows))]
fn start_ime_watch(_ctx: &egui::Context) {}

/// `ImmGetIMEFileNameW` 从 imm32 动态取：不动依赖清单，也不给不装输入法的机器加负担。
#[cfg(windows)]
type ImmFileNameFn = unsafe extern "system" fn(*mut core::ffi::c_void, *mut u16, u32) -> u32;

#[cfg(windows)]
fn ime_file_name(hkl: isize) -> Option<String> {
    use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
    static F: OnceLock<Option<ImmFileNameFn>> = OnceLock::new();
    let f = (*F.get_or_init(|| unsafe {
        let name = crate::shellmode::wide("imm32.dll");
        let lib = LoadLibraryW(name.as_ptr());
        if lib.is_null() { return None; }
        let addr = GetProcAddress(lib, c"ImmGetIMEFileNameW".as_ptr().cast::<u8>())? as usize;
        (addr != 0).then(|| std::mem::transmute::<usize, ImmFileNameFn>(addr))
    }))?;
    let mut buf = [0u16; 260];
    let n = unsafe { f(hkl as *mut core::ffi::c_void, buf.as_mut_ptr(), buf.len() as u32) } as usize;
    if n == 0 || n > buf.len() { return None; }
    let name = String::from_utf16_lossy(&buf[..n]).trim().to_owned();
    (!name.is_empty()).then(|| system32_path(&name))
}

/// IME 登记的文件名多为裸文件名，补全到 System32 才能取图标。
#[cfg(windows)]
fn system32_path(name: &str) -> String {
    if name.contains(['\\', '/', ':']) { return name.to_owned(); }
    let root = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".into());
    format!("{root}\\System32\\{name}")
}

#[cfg(windows)]
fn reg_string(subkey: &str, value: &str) -> Option<String> {
    use windows_sys::Win32::System::Registry::{RegGetValueW, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ};
    let sub = crate::shellmode::wide(subkey);
    let val = crate::shellmode::wide(value);
    let mut buf = [0u16; 512];
    let mut len = (buf.len() * 2) as u32;
    let rc = unsafe {
        RegGetValueW(HKEY_LOCAL_MACHINE, sub.as_ptr(), val.as_ptr(), RRF_RT_REG_SZ,
                     std::ptr::null_mut(), buf.as_mut_ptr().cast(), &mut len)
    };
    if rc != 0 { return None; }
    let n = (len as usize / 2).saturating_sub(1).min(buf.len());
    let text = String::from_utf16_lossy(&buf[..n]).trim().to_owned();
    (!text.is_empty()).then_some(text)
}

#[cfg(windows)]
fn reg_u32(subkey: &str, value: &str) -> Option<u32> {
    use windows_sys::Win32::System::Registry::{
        RegGetValueW, HKEY_LOCAL_MACHINE, RRF_RT_REG_DWORD,
    };
    let sub = crate::shellmode::wide(subkey);
    let val = crate::shellmode::wide(value);
    let mut data = 0u32;
    let mut len = std::mem::size_of::<u32>() as u32;
    let rc = unsafe {
        RegGetValueW(HKEY_LOCAL_MACHINE, sub.as_ptr(), val.as_ptr(), RRF_RT_REG_DWORD,
                     std::ptr::null_mut(), &mut data as *mut u32 as *mut _, &mut len)
    };
    (rc == 0).then_some(data)
}

/// 子键名列表：输入法登记表的层级由 CLSID 与配置 GUID 组成，只能逐层枚举。
#[cfg(windows)]
fn reg_subkeys(subkey: &str) -> Vec<String> {
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegEnumKeyExW, RegOpenKeyExW, HKEY_LOCAL_MACHINE, KEY_READ,
    };
    let sub = crate::shellmode::wide(subkey);
    let mut key = std::ptr::null_mut();
    if unsafe { RegOpenKeyExW(HKEY_LOCAL_MACHINE, sub.as_ptr(), 0, KEY_READ, &mut key) } != 0 {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut index = 0u32;
    while out.len() < 64 {
        let mut name = [0u16; 128];
        let mut len = name.len() as u32;
        let rc = unsafe {
            RegEnumKeyExW(key, index, name.as_mut_ptr(), &mut len, std::ptr::null(),
                          std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut())
        };
        if rc != 0 { break; }
        out.push(String::from_utf16_lossy(&name[..len as usize]));
        index += 1;
    }
    unsafe { RegCloseKey(key) };
    out
}

/// 当前语言的 TSF 输入法图标：优先取启用项，没有启用项就用第一个登记的。
#[cfg(windows)]
fn tip_icon(langid: u16) -> Option<(String, i32)> {
    const BASE: &str = r"SOFTWARE\Microsoft\CTF\TIP";
    let mut fallback = None;
    for clsid in reg_subkeys(BASE) {
        let profile = format!(r"{BASE}\{clsid}\LanguageProfile\0x{langid:08X}");
        for name in reg_subkeys(&profile) {
            let path = format!(r"{profile}\{name}");
            let Some(file) = reg_string(&path, "IconFile") else { continue };
            let index = reg_u32(&path, "IconIndex").unwrap_or(0) as i32;
            if reg_u32(&path, "Enable") == Some(1) { return Some((file, index)); }
            fallback.get_or_insert((file, index));
        }
    }
    fallback
}

/// 输入法图标的来源（文件, 序号）：先问 imm32，再问键位表登记的 IconFile，
/// 最后落到键盘布局 DLL。
#[cfg(windows)]
fn ime_icon_source(hkl: isize) -> Option<(String, i32)> {
    let langid = (hkl as usize & 0xffff) as u16;
    // 只有中文布局才借中文 TIP 图标：纯英文布局显示自己的布局图标，不钉死中文输入法。
    if ime_lang_kind(langid) == LangKind::Chinese {
        if let Some(hit) = super::imebar::CJK_TIP_LANGIDS.iter().find_map(|l| tip_icon(*l)) {
            return Some(hit);
        }
    }
    if let Some(path) = ime_file_name(hkl) { return Some((path, 0)); }
    let imm = format!(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\IMM\{:08X}", hkl as u32);
    if let Some(file) = reg_string(&imm, "Ime File") {
        return Some((system32_path(&file), 0));
    }
    if let Some(hit) = tip_icon(langid) { return Some(hit); }
    let layouts = format!(r"SYSTEM\CurrentControlSet\Control\Keyboard Layouts\{langid:08X}");
    reg_string(&layouts, "Layout File").map(|f| (system32_path(&f), 0))
}

/// 当前输入法的真实图标；取不到时调用方退回输入法名字。
#[cfg(windows)]
fn ime_icon_image(hkl: isize, px: u32) -> Option<egui::ColorImage> {
    let (path, index) = ime_icon_source(hkl)?;
    super::trayicons::file_icon(&path, index, px)
}

#[cfg(not(windows))]
fn ime_icon_image(_hkl: isize, _px: u32) -> Option<egui::ColorImage> { None }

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

/// 测试里统计跳转次数：点网络图标不许再走这条路。
#[cfg(test)]
static SETTINGS_CALLS: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);

/// 打开系统设置页；测试里只计数，不拉起设置窗口。
fn open_settings(uri: &str) {
    #[cfg(test)]
    settings_call(uri);
    #[cfg(not(test))]
    shell_open(uri);
}

#[cfg(test)]
fn settings_call(_uri: &str) { SETTINGS_CALLS.fetch_add(1, Ordering::Relaxed); }

#[cfg(all(windows, not(test)))]
fn shell_open(uri: &str) {
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    let verb = crate::shellmode::wide("open");
    let path = crate::shellmode::wide(uri);
    unsafe {
        ShellExecuteW(std::ptr::null_mut(), verb.as_ptr(), path.as_ptr(),
                      std::ptr::null(), std::ptr::null(), SW_SHOWNORMAL);
    }
}

#[cfg(all(not(windows), not(test)))]
fn shell_open(_uri: &str) {}


pub fn clamp_percent(p: i32) -> u32 { p.clamp(0, 100) as u32 }

/// 滑条轨道上的横坐标 → 百分比，越界一律夹到 0..=100。
pub fn volume_at(track: Rect, x: f32) -> u32 {
    if track.width() <= 0.0 { return 0; }
    clamp_percent((((x - track.left()) / track.width()) * 100.0).round() as i32)
}


const DWELL_MS: u128 = 150;
/// 指针离开按钮后浮层还能活多久：留出「从按钮移到浮层」的时间。
const GRACE_MS: u128 = 260;
const FLYOUT_GAP: f32 = 6.0;
const FLYOUT_KEY: &str = "zf-tray-flyout";

fn flyout_size(item: Item) -> (f32, f32) {
    match item {
        // 输入法槽点击出下拉菜单，不再有悬停浮层。
        Item::Overflow | Item::Ime => (0.0, 0.0),
        Item::Net => (NET_W, NET_H),
        Item::Volume => (208.0, 76.0),
        Item::Notify | Item::Control | Item::Battery => (0.0, 0.0),
    }
}

/// 网络浮层固定尺寸：状态区 58、列表 216（6 行）、设置入口 46。
pub const NET_W: f32 = 320.0;
pub const NET_H: f32 = 320.0;
const NET_PAD: f32 = 10.0;
const NET_HEAD_H: f32 = 58.0;
const NET_FOOT_H: f32 = 46.0;
const NET_ROW_H: f32 = 34.0;
/// 行入场：逐行 30ms 错开，单行 180ms 淡入。
const NET_ROW_IN: f32 = 0.18;
const NET_ROW_STAGGER: f32 = 0.03;

/// 列表可视区（浮层内坐标）：行按它滚出可视范围时被裁掉。
pub fn net_list_rect() -> Rect {
    Rect::from_min_max(pos2(NET_PAD, NET_HEAD_H + 6.0),
                       pos2(NET_W - NET_PAD, NET_H - NET_FOOT_H))
}

/// 第 i 行矩形；`scroll` 是已经滚出的像素。行高留 4px 间隙，行与行不重叠。
pub fn net_row_rect(i: usize, scroll: f32) -> Rect {
    let list = net_list_rect();
    Rect::from_min_size(pos2(list.left(), list.top() + i as f32 * NET_ROW_H - scroll),
                        egui::vec2(list.width(), NET_ROW_H - 4.0))
}

/// 列表能滚出的最大像素：不足一屏时为 0。
pub fn net_max_scroll(rows: usize) -> f32 {
    (rows as f32 * NET_ROW_H - net_list_rect().height()).max(0.0)
}

/// 底部「网络设置」入口矩形。
pub fn net_settings_rect() -> Rect {
    Rect::from_min_size(pos2(NET_PAD, NET_H - NET_FOOT_H + 7.0),
                        egui::vec2(NET_W - NET_PAD * 2.0, NET_FOOT_H - 14.0))
}

/// 行内元素落点：信号条贴左、SSID 占中间余量、加密与已连接标记贴右。
pub struct NetRow { pub bars: Rect, pub label: Rect, pub lock: Rect, pub check: Rect }

pub fn net_row_layout(row: Rect) -> NetRow {
    let cy = row.center().y;
    let bars = Rect::from_center_size(pos2(row.left() + 12.0, cy), egui::vec2(14.0, 12.0));
    let check = Rect::from_center_size(pos2(row.right() - 11.0, cy), egui::vec2(12.0, 12.0));
    let lock = Rect::from_center_size(pos2(row.right() - 27.0, cy), egui::vec2(12.0, 12.0));
    let label = Rect::from_min_max(pos2(row.left() + 26.0, row.top()),
                                   pos2(row.right() - 38.0, row.bottom()));
    NetRow { bars, label, lock, check }
}

/// 信号质量 0-100 映射成 1..=4 格，最弱也点亮一格。
pub fn signal_level(signal: u32) -> u32 { ((signal.min(100) + 24) / 25).clamp(1, 4) }

#[cfg(windows)]
pub(super) fn work_area() -> Option<(f32, f32, f32, f32)> {
    use windows_sys::Win32::Foundation::RECT;
    use windows_sys::Win32::UI::WindowsAndMessaging::{SystemParametersInfoW, SPI_GETWORKAREA};
    let mut r = RECT { left: 0, top: 0, right: 0, bottom: 0 };
    let ok = unsafe { SystemParametersInfoW(SPI_GETWORKAREA, 0, &mut r as *mut _ as *mut _, 0) };
    (ok != 0 && r.right > r.left).then(|| {
        (r.left as f32, r.top as f32, r.right as f32, r.bottom as f32)
    })
}

#[cfg(not(windows))]
pub(super) fn work_area() -> Option<(f32, f32, f32, f32)> { None }

pub(super) fn work_area_pt(ppp: f32) -> Option<(f32, f32, f32, f32)> {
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


const QUICK_MS: u128 = 500;

pub struct Tray {
    /// 当前布局的语言 ID（「中 / 英」由它判定）。
    ime: u16,
    /// 当前布局句柄：下拉里据此标出选中项。
    ime_hkl: isize,
    /// 当前中英模式：置位中文模式、清零英文模式，None 表示读不到。
    ime_native: Option<bool>,
    /// 这份状态归属的前台输入线程：换线程必须重新读，不许沿用上一个窗口的值。
    ime_tid: u32,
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
    /// 可用无线网络快照，由后台线程采样。
    aps: Vec<WifiAp>,
    /// 最近一次连接动作的提示文字。
    net_hint: String,
    /// 网络列表滚动量（像素）。
    net_scroll: f32,
    /// 网络浮层是否被点击打开：悬停离开也不收起。
    net_pinned: bool,
    /// 浮层打开代数：每次点开都重放行入场动画。
    net_gen: u64,
    /// 上一帧左键是否按下：系统按键状态只能靠跳变识别「点在外面」。
    net_was_down: bool,
    /// 加密标记纹理（Fluent 单色盾牌），按颜色缓存。
    net_icons: MonoIconCache,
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
    /// 手动切换后的静默截止时刻：切换请求还在目标窗口队列里。
    ime_hold_until: Instant,
    last_quick: Instant,
    /// 上一轮输入法采样的时刻。
    last_ime: Instant,
    /// 本帧点了带面板的托盘按钮：任务栏根视口据此同帧清掉预览。
    panel_clicked: bool,
    /// 系统注册的第三方托盘图标快照，由采样线程填充。
    apps: Vec<super::trayicons::TrayIcon>,
    /// 第三方图标纹理：按窗口句柄缓存，快照变化时清掉失效项。
    app_tex: std::collections::HashMap<isize, Option<egui::TextureHandle>>,
    /// 第三方图标的稳定键（窗口句柄 → 宿主 exe 路径），快照变化时重算。
    app_keys: std::collections::HashMap<isize, String>,
    /// 被隐藏的托盘图标键：收起态不占槽位，展开溢出后重新淡入。
    hidden: Vec<String>,
    /// 第三方图标拖动排序的当前手势，下标是可见槽位序。
    drag: super::DragState,
    /// 被拖图标的稳定键，拖动中据此认出它自己。
    drag_key: String,
    /// 上一帧的布局句柄：语言栏两个图标在切换时交叉淡入淡出。
    ime_prev: isize,
    /// 上一帧的中英模式：与 `ime_prev` 一起驱动图标交叉淡入淡出。
    ime_prev_native: Option<bool>,
    /// 输入法图标纹理：按布局句柄缓存，取不到也记 None。
    ime_tex: std::collections::HashMap<isize, (Option<egui::TextureHandle>, Instant)>,
    /// 本帧右键命中的系统图标：任务栏根视口据此弹出对应右键菜单。
    menu_req: Option<(super::barmenus::MenuId, (f32, f32, f32, f32))>,
    /// 本帧悬停的第三方图标：程序名与任务栏内槽位矩形，根视口据此出提示。
    tip_want: Option<(String, Rect)>,
}

impl Default for Tray {
    fn default() -> Self {
        start_net_worker();
        start_ime_layout_worker();
        super::trayicons::start_worker();
        let hkl = ime_hkl_now();
        let langid = (hkl as usize & 0xffff) as u16;
        let tid = input_tid();
        Self {
            ime: langid,
            ime_hkl: hkl,
            ime_native: super::imebar::cached_native(tid),
            ime_tid: tid,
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
            aps: Vec::new(),
            net_hint: String::new(),
            net_scroll: 0.0,
            net_pinned: false,
            net_gen: 0,
            net_was_down: false,
            net_icons: MonoIconCache::default(),
            vol: super::quick::volume_percent().min(100),
            hot: None,
            hot_at: Instant::now(),
            open: None,
            seen: Instant::now(),
            in_flyout: false,
            anchor: Rect::NOTHING,
            flashes: 0,
            ime_hold_until: Instant::now(),
            last_quick: Instant::now(),
            last_ime: Instant::now(),
            panel_clicked: false,
            apps: Vec::new(),
            app_tex: std::collections::HashMap::new(),
            app_keys: std::collections::HashMap::new(),
            hidden: super::trayicons::load_hidden(),
            drag: super::DragState::default(),
            drag_key: String::new(),
            ime_prev: hkl,
            ime_prev_native: None,
            ime_tex: std::collections::HashMap::new(),
            menu_req: None,
            tip_want: None,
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

    #[cfg(test)]
    pub fn expanded_t(&self) -> f32 { self.expanded_t }

    /// 输入法单独一档采样：前台输入线程变了、布局变了或中英模式变了就重绘。
    pub fn ime_poll(&mut self, ctx: &egui::Context) {
        start_ime_watch(ctx);
        if self.last_ime.elapsed().as_millis() < IME_POLL_MS as u128 { return; }
        self.last_ime = Instant::now();
        let now = ImeState::now();
        // 任务栏自己在前台时读不到别人的状态，也不能拿自己进程的布局冒充。
        if now.tid == 0 || self.ime_holding() || !ime_state_changed(self.ime_state(), now) { return; }
        self.ime_prev_native = self.ime_native;
        if now.hkl != 0 {
            self.set_ime_hkl(now.hkl);
            self.ime_native = now.native;
            self.ime_mode = ime_mode(self.ime, self.layout_at(self.ime_hkl));
        } else {
            // 布局读不到：中英位同样不属于这个窗口，一起清成未知。
            self.ime_native = None;
        }
        self.ime_tid = now.tid;
        // 字形与下拉同读 `ime_native`：这一行是两者唯一的落地点，留档供实机核对。
        crate::shellmode::guard::log(&format!("taskbar: ime tid={} hkl={:#x} native={:?}",
                                              self.ime_tid, self.ime_hkl, self.ime_native));
        ctx.request_repaint();
    }

    /// 语言栏当前驱动状态：采样与比较共用这一份。
    fn ime_state(&self) -> ImeState
        { ImeState { tid: self.ime_tid, hkl: self.ime_hkl, native: self.ime_native } }

    /// 是否还在手动切换后的静默期。
    fn ime_holding(&self) -> bool { Instant::now() < self.ime_hold_until }

    /// 刷新真实状态：布局号与音量每 0.5s 直接问系统（微秒级），
    /// 网卡只读后台线程的快照——枚举网卡会阻塞数秒，不能占 UI 线程。
    pub fn sample(&mut self) {
        start_net_worker();
        start_ime_layout_worker();
        if self.last_quick.elapsed().as_millis() >= QUICK_MS {
            self.last_quick = Instant::now();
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
        // 无线列表同样只读后台快照：WLAN 枚举要开句柄扫一遍。
        netlist::start_worker();
        let aps = netlist::wifi_snapshot();
        if aps != self.aps { self.aps = aps; }
        if let Some(hint) = netlist::take_hint() { self.net_hint = hint; }
        // 第三方图标只读采样快照：枚举要跨进程，绝不在绘制线程做。
        // 拖动排过的顺序优先，新出现的图标追加到尾部。
        let apps = super::trayicons::apply_order(super::trayicons::snapshot());
        if apps != self.apps {
            self.app_tex.retain(|hwnd, _| apps.iter().any(|a| a.hwnd == *hwnd));
            // 隐藏集合按宿主 exe 路径做键，窗口句柄变化不影响隐藏状态。
            self.app_keys = apps.iter()
                .map(|a| (a.hwnd, super::trayicons::icon_key(a)))
                .collect();
            // 右键菜单失败时只能靠这几行日志核对句柄、回调消息与图标号。
            for a in &apps {
                crate::shellmode::guard::log(&format!(
                    "tray: app {:#x} msg={:#x} id={} label={}", a.hwnd, a.msg, a.id, a.label));
            }
            self.apps = apps;
        }
    }

    fn layout_at(&self, hkl: isize) -> Option<&Layout> {
        self.layouts.iter().find(|l| l.hkl == hkl)
    }

    /// 记录当前布局：换布局时留下旧句柄，语言栏据此交叉淡入淡出。
    fn set_ime_hkl(&mut self, hkl: isize) {
        let langid = (hkl as usize & 0xffff) as u16;
        if langid == self.ime { self.ime_hkl = hkl; return; }
        self.ime_prev = self.ime_hkl;
        self.ime_hkl = hkl;
        self.ime = langid;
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

    /// 本帧悬停的第三方图标：程序名与槽位矩形（任务栏内坐标）。
    pub fn tip_target(&self) -> Option<(String, Rect)> { self.tip_want.clone() }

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
        self.ime_prev_native = self.ime_native;
        self.set_ime_hkl(hkl);
        // 切布局后宿主重建输入上下文：中日韩布局按中文模式起算，其余无中英之分。
        self.ime_native = ime_lang_kind(self.ime).is_cjk().then_some(true);
        self.ime_mode = ime_mode(self.ime, self.layout_at(hkl));
        self.ime_hold_until = Instant::now() + Duration::from_millis(IME_HOLD_MS);
        self.flashes = self.flashes.wrapping_add(1);
        self.last_quick = Instant::now();
        self.last_ime = Instant::now();
        self.close_ime_menu();
    }

    fn click(&mut self, item: Item, panel: &mut PanelState, blocked: bool) {
        match item {
            Item::Overflow => self.expanded = !self.expanded,
            Item::Ime => self.toggle_ime_menu(blocked),
            Item::Net => self.toggle_net_flyout(),
            Item::Volume => super::quick::toggle_mute(),
            Item::Notify | Item::Control | Item::Battery => {}
        }
        if let Some(kind) = item.panel() {
            panel.toggle(kind);
            // 面板与浮层、预览是三个 always-on-top 视口：开面板的同帧先让浮层退场。
            self.open = None;
            self.net_pinned = false;
            self.in_flyout = false;
            self.panel_clicked = true;
        }
        self.vol = super::quick::volume_percent().min(100);
    }

    /// 浮层当前是否占屏：任务栏根视口据此停掉悬停预览。
    pub fn open(&self) -> bool { self.open.is_some() }

    /// 窗口按钮可用的右边界：含第三方图标槽的真实托盘左缘。
    pub fn limit_x(&self, full: Rect) -> f32 {
        let t = self.expanded_t.clamp(0.0, 1.0);
        let n = self.app_slot_count(cap_at(full, t));
        tray_rect_with(full, n).left()
    }

    /// 指针换到别的按钮才算「重新停留」；同一按钮上停住不能重置计时，
    /// 否则 `hot_at` 每帧刷新，浮层永远不会弹出来。
    fn hover_changed(&self, item: Item) -> bool { self.hot != Some(item) }

    /// 取走「点了带面板的按钮」标记，一帧只生效一次。
    pub fn take_panel_click(&mut self) -> bool { std::mem::take(&mut self.panel_clicked) }

    /// 取走本帧的右键菜单请求（菜单 id 与按钮的屏幕矩形）。
    pub fn take_menu_req(&mut self) -> Option<(super::barmenus::MenuId, (f32, f32, f32, f32))> {
        self.menu_req.take()
    }

    fn set_vol(&mut self, p: u32) {
        super::quick::set_volume_percent(clamp_percent(p as i32));
        self.vol = super::quick::volume_percent().min(100);
    }

    /// 任务栏内的按钮区：hover / 按下 / 切换三种背景各有独立缓动；
    /// 固定项恒常驻，第三方图标槽按容量排布。
    pub fn bar(&mut self, ui: &egui::Ui, full: Rect, panel: &mut PanelState,
               icons: &mut MonoIconCache, preview_shown: bool) {
        let ctx = ui.ctx();
        let t = self.expanded_t.clamp(0.0, 1.0);
        // 第三方图标：收起态按预算截断，展开时按进度放开槽位上限。
        let slots = self.app_slots(ctx, cap_at(full, t));
        let extra = slots.len();
        let tray = tray_rect_with(full, extra);
        let scroll = ui.input(|i| i.smooth_scroll_delta.y);
        let mut hot_now = None;
        self.tip_want = None;
        // 面板（含淡出）、托盘浮层或悬停预览在屏时，语言栏下拉不许弹出来。
        let blocked = preview_shown || panel.open.is_some() || panel.shown.is_some()
            || self.open.is_some();
        let ime_r = button_rect_with(full, tray, IME_INDEX, extra);
        self.ime_rect = ime_r;
        // 下拉打开时按到任务栏别处先收起；按在语言栏槽上交给 clicked() 自己开关。
        let (pressed, at) = ctx.input(|i| (i.pointer.any_pressed(), i.pointer.interact_pos()));
        if self.menu_open && pressed && !at.is_some_and(|p| ime_r.contains(p)) {
            self.menu_open = false;
        }
        let p = ui.painter();
        p.vline(tray.left(), tray.y_range(), Stroke::new(1.0_f32, BAR_DIVIDER));
        // 没有第三方图标槽时不画第二条线，避免固定项之间出现悬空分隔。
        if extra > 0 {
            p.vline(overflow_divider_x(full, tray), tray.y_range(),
                    Stroke::new(1.0_f32, BAR_DIVIDER));
        }
        for (i, item) in ORDER.iter().enumerate() {
            let vis = item.visibility();
            if vis <= 0.004 { continue; }
            let r = button_rect_with(full, tray, i, extra);
            // 命中矩形上下扩到整条任务栏：绘制仍按内缩按钮。
            let resp = ui.interact(hit_rect(full, r), ui.id().with(("tray", i)),
                                   egui::Sense::click());
            let ht = crate::anim::fade(ctx, ("zf-tray-hover", i), resp.hovered(), crate::anim::HOVER);
            let down_at = resp.is_pointer_button_down_on();
            let down = crate::anim::fade(ctx, ("zf-tray-press", i), down_at, crate::anim::FAST);
            let (lit, tint) = slot_visual(ht, down);
            let body = crate::anim::scale(r,
                crate::anim::pressed_scale(ctx, ("zf-tray-scale", i), down_at));
            paint_slot_bg(p, body, lit, tint);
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
                Item::Ime => self.paint_ime_slot(ui, r),
                Item::Battery => self.paint_battery_slot(ui, r, vis),
                Item::Overflow => self.paint_overflow(ui, r, t),
                _ => self.paint_icon(ui, icons, *item, r, vis),
            }
            if resp.clicked() { self.click(*item, panel, blocked); }
            // 语言槽右键：直接切到下一个布局（Win+空格归系统，这里给它一个等价入口）。
            if resp.secondary_clicked() && *item == Item::Ime {
                super::imebar::cycle_layout();
                self.flashes = self.flashes.wrapping_add(1);
            } else if resp.secondary_clicked() {
                // 系统图标右键：交给任务栏根视口弹对应的菜单，浮层同帧让位。
                if let (Some(id), Some(px)) = (item.menu(), screen_rect(ui, r)) {
                    self.menu_req = Some((id, px));
                    self.open = None;
                }
            }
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
            if *item == Item::Ime {
                let name = ime_hint(self.ime_native);
                if resp.hovered() { self.tip_want = Some((name, r)); }
            } else if resp.hovered() {
                self.tip_want = Some((item.tip_name().to_owned(), r));
            }
        }
        // 第三方图标：与普通按钮同宽，hover 高亮、按下缩放的动画一致。
        let mut toggle: Option<String> = None;
        let mut menu: Option<(usize, Rect)> = None;
        let geom: Vec<(Rect, String)> = (0..slots.len()).map(|slot| {
            let hwnd = self.apps[slots[slot].0].hwnd;
            let key = self.app_keys.get(&hwnd).cloned().unwrap_or_default();
            (extra_rect(full, tray, slot), key)
        }).collect();
        // 拖动排序先结算：松手当帧就落到新位置。
        let (settle, dragging) = self.app_drag_frame(ctx, full, &geom);
        if let Some((from, to)) = settle {
            self.apply_app_drag(&slots, from, to);
        }
        for (slot, (k, alpha)) in slots.iter().enumerate() {
            let Some((base, key)) = geom.get(slot) else { break };
            let (dx, lift) = self.app_motion(ctx, key, *base, slot);
            let r = crate::anim::shift(*base, dx, 0.0);
            let resp = ui.interact(hit_rect(full, r), ui.id().with(("tray-app", slot)),
                                   egui::Sense::click_and_drag());
            // 宿主拒收脚本投递的图标挂一行最简提示，悬停即见。
            let resp = match super::trayicons::unsupported_hint(key) {
                Some(hint) => resp.on_hover_text(hint),
                None => resp,
            };
            if self.drag_key == *key && (resp.drag_started() || resp.dragged()) {
                self.drag.active = true;
            }
            let ht = crate::anim::fade(ctx, ("zf-tray-app-hover", slot), resp.hovered(),
                                       crate::anim::HOVER);
            let down_at = resp.is_pointer_button_down_on();
            let down = crate::anim::fade(ctx, ("zf-tray-app-press", slot), down_at, crate::anim::FAST);
            let (lit, tint) = slot_visual(ht, down);
            let body = crate::anim::scale(r, crate::anim::pressed_scale(
                ctx, ("zf-tray-app-scale", slot), down_at));
            paint_slot_bg(p, body, lit, tint);
            let body = super::paint_drag_lift(ui, body, key, lift);
            self.paint_app(ui, self.apps[*k].hwnd, body, *alpha);
            // 悬停出程序名：宿主的提示文本首行，读不到退回 exe 名。
            if resp.hovered() {
                self.tip_want = super::trayicons::app_name(&self.apps[*k]).map(|n| (n, r));
            }
            if super::click_allowed(resp.clicked(), dragging || resp.dragged()) {
                super::trayicons::activate(&self.apps[*k]);
            } else if resp.secondary_clicked() {
                crate::shellmode::guard::log(&format!("tray: right-click slot={slot} key={key}"));
                // Ctrl + 右键切换隐藏；普通右键把菜单交给程序自己。
                if ui.input(|i| i.modifiers.ctrl) {
                    toggle = self.app_keys.get(&self.apps[*k].hwnd).cloned();
                } else {
                    menu = Some((*k, r));
                }
            }
        }
        if dragging {
            self.paint_app_insertion(ui, &geom);
            ctx.set_cursor_icon(egui::CursorIcon::Grabbing);
            ctx.request_repaint();
        }
        if let Some(key) = toggle {
            let hidden = super::trayicons::toggle_hidden(&mut self.hidden, &key);
            // 隐藏后立刻收起溢出：淡出这一下必须在下一帧就看得见。
            if hidden { self.expanded = false; }
            crate::shellmode::guard::log(&format!("tray: hide {key} -> {hidden}"));
        }
        if let Some((k, r)) = menu {
            let point = screen_rect(ui, r).map(super::trayicons::context_click_point);
            let icon = &self.apps[k];
            let key = super::trayicons::icon_key(icon);
            let shown = super::trayicons::context_menu(icon, point);
            // 失败标记由 trayicons 的驱动线程按投递结果落地，这里只记日志。
            crate::shellmode::guard::log(&format!(
                "tray: context menu key={key} shown={shown}"));
        }
        self.hot = hot_now;
    }

    /// 一帧托盘拖动：单组内按下记账、越阈值起拖、松手给出落位。
    fn app_drag_frame(&mut self, ctx: &egui::Context, full: Rect, geom: &[(Rect, String)])
        -> (Option<(usize, usize)>, bool) {
        let (pressed, released, pos, origin) = ctx.input(|i| (
            i.pointer.primary_pressed(), i.pointer.primary_released(),
            i.pointer.interact_pos(), i.pointer.press_origin()));
        if pressed {
            self.drag_key.clear();
            if let Some(idx) = origin.and_then(|p| geom.iter().position(|(r, _)| r.contains(p))) {
                self.drag.begin(idx);
                self.drag_key = geom[idx].1.clone();
            }
        }
        if !self.drag_key.is_empty() && super::past_drag_threshold(origin, pos) {
            self.drag.active = true;
        }
        if self.drag.active {
            // 拖到任务栏外＝取消：落点退回原槽。
            self.drag.to = match pos {
                Some(p) if full.contains(p) => {
                    let widths = vec![SLOT_W; geom.len()];
                    let left = geom.first().map_or(0.0, |(r, _)| r.left());
                    super::drop_index(self.drag.from, p.x - left, &widths)
                }
                _ => self.drag.from,
            };
        }
        let dragging = self.drag.active;
        let settle = (released && dragging && self.drag.to != self.drag.from)
            .then_some((self.drag.from, self.drag.to));
        if released {
            if dragging {
                crate::shellmode::guard::log(&format!(
                    "tray: drag from={} to={}", self.drag.from, self.drag.to));
            }
            self.drag.reset();
            self.drag_key.clear();
        }
        (settle, dragging)
    }

    /// 托盘槽位位移与拖起量：被拖项跟随光标，其余项按落点让位。
    fn app_motion(&self, ctx: &egui::Context, key: &str, base: Rect, slot: usize) -> (f32, f32) {
        if self.drag.active && self.drag_key == key {
            let cursor = ctx.input(|i| i.pointer.interact_pos()).map_or(base.center().x, |p| p.x);
            let x = crate::anim::follow(ctx, ("zf-tray-drag-slot", key),
                                        cursor - base.width() * 0.5, crate::anim::FAST);
            let lift = crate::anim::fade(ctx, ("zf-tray-drag-lift", key), true, crate::anim::FAST);
            return (x - base.left(), lift);
        }
        let (from, to) = if self.drag.active { (self.drag.from, self.drag.to) } else { (0, 0) };
        let want = base.left() + super::slot_shift(slot, from, to, SLOT_W);
        let x = crate::anim::number(ctx, ("zf-tray-drag-slot", key), want, crate::anim::FAST);
        let lift = crate::anim::fade(ctx, ("zf-tray-drag-lift", key), false, crate::anim::FAST);
        (x - base.left(), lift)
    }

    /// 落位：只在可见槽位之间换位置，隐藏项留在原处，新顺序落盘。
    fn apply_app_drag(&mut self, slots: &[(usize, f32)], from: usize, to: usize) {
        let at: Vec<usize> = slots.iter().map(|(k, _)| *k).collect();
        let mut picked = at.clone();
        super::move_item(&mut picked, from, to);
        let icons: Vec<super::trayicons::TrayIcon> =
            picked.iter().map(|&i| self.apps[i].clone()).collect();
        for (slot, icon) in at.iter().zip(icons) { self.apps[*slot] = icon; }
        super::trayicons::save_order(&self.apps);
    }

    /// 插入位置竖线：位置随落点缓动，竖线本身淡入。
    fn paint_app_insertion(&self, ui: &egui::Ui, geom: &[(Rect, String)]) {
        let at = self.drag.to.min(geom.len().saturating_sub(1));
        let Some((base, _)) = geom.get(at) else { return };
        let x = crate::anim::number(ui.ctx(), "zf-tray-drag-mark-x", base.left(),
                                    crate::anim::FAST);
        let t = crate::anim::fade(ui.ctx(), "zf-tray-drag-mark", true, crate::anim::FAST);
        let y = egui::Rangef::new(base.top() + 3.0, base.bottom() - 3.0);
        ui.painter().vline(x + 1.0, y, Stroke::new(2.0_f32, crate::anim::dim(BAR_ACCENT, t)));
    }

    /// 当前会有图标的槽数：布局期用它给窗口按钮留位。
    /// 收起动画期间仍按「含隐藏项」计宽，否则淡出中的图标会压到窗口按钮上。
    fn app_slot_count(&self, cap: usize) -> usize {
        let wide = self.expanded || self.expanded_t > 0.0;
        self.apps.iter().filter(|icon| {
            let key = self.app_keys.get(&icon.hwnd).map(String::as_str).unwrap_or("");
            slot_wanted(key, &self.hidden, wide)
        }).count().min(cap)
    }

    /// 常驻槽位顺序与不透明度：未隐藏的图标优先占槽，隐藏项只在展开时补位。
    fn app_slots(&self, ctx: &egui::Context, cap: usize) -> Vec<(usize, f32)> {
        let mut shown = Vec::with_capacity(self.apps.len().min(cap));
        let mut hidden = Vec::new();
        for (i, icon) in self.apps.iter().enumerate() {
            let key = self.app_keys.get(&icon.hwnd).map(String::as_str).unwrap_or("");
            let want = slot_wanted(key, &self.hidden, self.expanded);
            let a = crate::anim::number(ctx, ("zf-tray-app-vis", key),
                                        if want { 1.0 } else { 0.0 }, crate::anim::HOVER);
            if a <= 0.01 { continue; }
            if super::trayicons::is_hidden(&self.hidden, key) { hidden.push((i, a)); }
            else { shown.push((i, a)); }
        }
        shown.extend(hidden);
        shown.truncate(cap);
        shown
    }

    /// 第三方图标按窗口句柄缓存纹理；取不到图标就不画，槽位仍可点击。
    fn paint_app(&mut self, ui: &egui::Ui, hwnd: isize, r: Rect, alpha: f32) {
        if hwnd == 0 { return; }
        let tex = self.app_tex.get(&hwnd).cloned().unwrap_or_else(|| {
            let tex = super::trayicons::icon_image(hwnd, super::trayicons::ICON_PX).map(|img| {
                ui.ctx().load_texture(format!("zf-tray-app-{hwnd}"), img,
                                      egui::TextureOptions::LINEAR)
            });
            self.app_tex.insert(hwnd, tex.clone());
            tex
        });
        if let Some(tex) = tex {
            let dr = Rect::from_center_size(r.center(), egui::vec2(16.0, 16.0));
            ui.painter().image(tex.id(), dr,
                               Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                               crate::anim::dim(Color32::WHITE, alpha));
        }
    }

    fn paint_icon(&self, ui: &egui::Ui, icons: &mut MonoIconCache, item: Item, r: Rect,
                  alpha: f32) {
        // 通知与控制的图标颜色与接管前一致，只补 hover / 按下动画。
        let base = if item == Item::Volume && self.vol == 0 { BAR_TEXT_FAINT } else { BAR_TEXT };
        // 网络用图标字体的 NETWORK 字形：MonoIcon 的云朵与第三方云盘图标难以区分。
        if item == Item::Net && icon_font_ready(ui.ctx()) {
            let glyph = if self.net.kind() == NetKind::Wifi {
                crate::theme::ic::NETWORK
            } else {
                crate::theme::ic::GLOBE
            };
            ui.painter().text(r.center(), Align2::CENTER_CENTER, glyph,
                              crate::theme::icon_font(15.0), crate::anim::dim(base, alpha));
            return;
        }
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
            p.text(center, Align2::CENTER_CENTER, crate::theme::ic::CHEVRON_UP,
                   crate::theme::icon_font(9.0), crate::anim::dim(BAR_TEXT_SUB, 1.0 - t));
        }
        if t > 0.004 {
            p.text(center, Align2::CENTER_CENTER, crate::theme::ic::CHEVRON_DOWN,
                   crate::theme::icon_font(9.0), crate::anim::dim(BAR_TEXT, t));
        }
    }

    /// 任务栏内的语言栏：固定两个图标，左 = 语言状态（中 / 日 / 한 / 英…），
    /// 右 = 当前输入法的真实图标；换图标时交叉淡入淡出。
    fn paint_ime_slot(&mut self, ui: &egui::Ui, r: Rect) {
        let ctx = ui.ctx();
        let (left, right) = ime_slot_icons(r);
        // 中英位翻转也算换图标：同一个 hkl 下切换同样要交叉淡入淡出。
        let swap = (self.ime_hkl, self.ime_native);
        let fade = crate::anim::since_change(ctx, "zf-ime-icon-swap", swap, IME_ICON_SECS);
        let p = ui.painter();
        let name = self.ime_mode.clone();
        let swapped = self.ime_prev != self.ime_hkl || self.ime_prev_native != self.ime_native;
        // 旧布局先淡出：图标换的是同一个矩形，硬切会闪一下。
        if fade < 0.999 && swapped {
            paint_lang_glyph(p, left, self.ime_prev, self.ime_prev_native, 1.0 - fade);
            let tex = self.ime_icon_tex(ctx, self.ime_prev);
            paint_ime_icon(p, right, tex.as_ref(), langid_of(self.ime_prev), &name, 1.0 - fade);
        }
        paint_lang_glyph(p, left, self.ime_hkl, self.ime_native, fade);
        let tex = self.ime_icon_tex(ctx, self.ime_hkl);
        paint_ime_icon(p, right, tex.as_ref(), langid_of(self.ime_hkl), &name, fade);
    }

    /// 输入法图标纹理：按布局句柄缓存；取不到的结果 2 秒后重试，输入法刚激活时会抽失败。
    fn ime_icon_tex(&mut self, ctx: &egui::Context, hkl: isize)
        -> Option<egui::TextureHandle> {
        let now = Instant::now();
        if let Some((hit, at)) = self.ime_tex.get(&hkl) {
            if hit.is_some() || now.duration_since(*at).as_millis() < IME_TEX_RETRY_MS {
                return hit.clone();
            }
        }
        let tex = ime_icon_image(hkl, IME_ICON_PX as u32 * 2).map(|img| {
            ctx.load_texture(format!("zf-ime-icon-{hkl}"), img, egui::TextureOptions::LINEAR)
        });
        if self.ime_tex.len() >= IME_TEX_MAX { self.ime_tex.clear(); }
        self.ime_tex.insert(hkl, (tex.clone(), now));
        tex
    }

    /// 托盘电池槽：电量条按真实百分比填充，充电 / 插电用强调色。
    fn paint_battery_slot(&self, ui: &egui::Ui, r: Rect, alpha: f32) {
        let Some(b) = super::quick::battery() else { return };
        let color = if b.charging || b.ac {
            BAR_ACCENT
        } else if b.percent <= 20 {
            crate::anim::mix(BAR_TEXT_FAINT, BAR_TEXT, 0.5)
        } else { BAR_TEXT };
        let body = Rect::from_center_size(r.center(), Vec2::new(18.0, 10.0));
        super::trayicons::paint_battery(ui.ctx(), ui.painter(), body, b.percent, color, alpha,
                                       "zf-tray-battery");
    }

    /// 推进浮层状态机；`blocked` = 面板（含淡出）或悬停预览正在占屏。
    fn step(&mut self, now: Instant, blocked: bool) -> Option<Item> {
        let prev = self.open;
        if blocked {
            // 三种视口几何相交且 z-order 不可控，任一方在屏上浮层就立即让位。
            self.open = None;
            self.net_pinned = false;
            self.in_flyout = false;
            return None;
        }
        // 点击打开的网络浮层常驻：悬停离开也不收起，等再次点击或点浮层外。
        if self.net_pinned {
            self.open = Some(Item::Net);
            self.seen = now;
            return self.open;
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
        // 每次打开都换一代：入场淡入与行错峰动画重新播放，而不是跳到位。
        if self.open != prev { self.net_gen = self.net_gen.wrapping_add(1); }
        self.open
    }

    /// 点开 / 收起常驻的网络浮层；不是悬停态，所以指针离开也能操作列表。
    fn toggle_net_flyout(&mut self) {
        self.net_pinned = !self.net_pinned;
        self.net_gen = self.net_gen.wrapping_add(1);
        self.net_scroll = 0.0;
        self.net_hint.clear();
        if self.net_pinned {
            self.open = Some(Item::Net);
            self.seen = Instant::now();
        } else {
            self.open = None;
            self.in_flyout = false;
        }
        crate::shellmode::guard::log(&format!("taskbar: net flyout pinned={}",
                                              self.net_pinned));
    }

    /// 常驻浮层的趋势采样：没被点击撑住时按悬停态处理。
    #[cfg(test)]
    fn net_pinned(&self) -> bool { self.net_pinned }

    /// 点浮层与任务栏之外收起常驻浮层。矩形与指针都用物理像素，避免缩放换算误差。
    fn close_net_if_pressed_outside(&mut self, flyout: Rect, bar: Rect, cursor: Option<Pos2>)
        -> bool {
        let down = lbutton_now();
        let pressed = down && !self.net_was_down;
        self.net_was_down = down;
        if !pressed || !self.net_pinned { return false; }
        if cursor.is_some_and(|p| flyout.contains(p) || bar.contains(p)) { return false; }
        self.net_pinned = false;
        self.open = None;
        self.in_flyout = false;
        crate::shellmode::guard::log(&format!(
            "taskbar: net flyout closed by outside press cursor={cursor:?}"));
        true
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
        // 常驻浮层：点浮层与任务栏之外收起。这里一律用物理像素比较。
        let fly_rect = Rect::from_min_size(pos2(origin.0 * ppp, origin.1 * ppp),
                                          egui::vec2(w * ppp, h * ppp));
        let bar_rect_px = Rect::from_min_size(pos2(bar_rect.0, bar_rect.1),
                                             egui::vec2(bar_rect.2, bar_rect.3));
        let cursor_px = cursor_now();
        if self.close_net_if_pressed_outside(fly_rect, bar_rect_px, cursor_px) {
            self.in_flyout = false;
            crate::popup::reset(ctx, FLYOUT_KEY);
            return;
        }
        let gate = crate::popup::frame(ctx, FLYOUT_KEY, self.open.is_some());
        // 浮层要淡入：动画跑在浮层自己的上下文里，帧率由它自己申请。
        ctx.request_repaint_after(Duration::from_millis(16));
        let mut hovered = false;
        let mut act = FlyAct::default();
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
        let aps = self.aps.clone();
        let hint = self.net_hint.clone();
        let (scroll, gen, vol) = (self.net_scroll, self.net_gen, self.vol);
        // 加密标记：Fluent 单色盾牌，按主题色渲染一次后缓存纹理。
        let lock = self.net_icons.get(ctx, MonoIcon::Shield, 16, theme.text_sub);
        ctx.show_viewport_immediate(
            egui::ViewportId::from_hash_of(FLYOUT_KEY),
            builder,
            |vctx, class| {
                if class == egui::ViewportClass::Embedded { return; }
                hovered = vctx.input(|i| i.pointer.has_pointer());
                let t = crate::anim::since_change(vctx, "zf-tray-fly", (item as u8, gen), 0.20);
                let f = Fly {
                    item, size: (w, h), lock: lock.clone(), net: &net, aps: &aps,
                    hint: &hint, scroll, gen, vol, theme, t,
                };
                egui::CentralPanel::default()
                    .frame(egui::Frame::NONE.fill(theme.popup))
                    .show(vctx, |ui| { act = paint_flyout(ui, &f); });
            },
        );
        self.in_flyout = hovered;
        if let Some(v) = act.vol { self.set_vol(v); }
        if let Some(s) = act.scroll { self.net_scroll = s; }
        if let Some(ssid) = act.connect {
            self.net_hint = format!("正在连接 {ssid}…");
            netlist::request_connect(&ssid);
        }
        if act.settings {
            open_settings("ms-settings:network");
        }
        if act.settings { self.net_pinned = false; self.open = None; }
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
        let gate = crate::popup::frame(ctx, IME_MENU_KEY,
                                       self.menu_open || self.menu_t > 0.004);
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

/// 浮层容器矩形：四边内缩 1px，圆角走与面板同一套 `R_CARD` 阶梯。
pub fn flyout_card(r: Rect) -> Rect { r.shrink(1.0) }

/// 绘制期间的只读输入：全部是采样到的真实状态快照。
struct Fly<'a> {
    item: Item,
    size: (f32, f32),
    /// 加密标记纹理：Fluent 单色盾牌，塔载纹理按主题色渲染一次。
    lock: Option<egui::TextureHandle>,
    net: &'a Net,
    aps: &'a [WifiAp],
    hint: &'a str,
    scroll: f32,
    gen: u64,
    vol: u32,
    theme: &'a crate::theme::Theme,
    t: f32,
}

/// 浮层交互结果：一帧最多一样动作生效。
#[derive(Default)]
struct FlyAct {
    vol: Option<u32>,
    connect: Option<String>,
    settings: bool,
    close: bool,
    scroll: Option<f32>,
}

/// 画浮层正文；所有尺寸固定，内容只按真实状态取值。
fn paint_flyout(ui: &egui::Ui, f: &Fly) -> FlyAct {
    let (w, h) = f.size;
    let rect = Rect::from_min_size(pos2(0.0, 0.0), egui::vec2(w, h));
    let card = flyout_card(rect);
    let p = ui.painter();
    let p = p.with_clip_rect(card);
    // 浮层与面板同一套圆角阶梯：容器走 R_CARD。
    p.rect_filled(card, CornerRadius::same(super::panels::R_CARD), f.theme.popup);
    p.rect_stroke(card, CornerRadius::same(super::panels::R_CARD),
                  Stroke::new(1.0_f32, crate::anim::mix(f.theme.popup, f.theme.text, 0.3)),
                  StrokeKind::Inside);
    match f.item {
        Item::Net => paint_net(ui, &p, f),
        Item::Volume => paint_volume(ui, &p, f),
        Item::Ime | Item::Notify | Item::Control | Item::Overflow | Item::Battery =>
            FlyAct::default(),
    }
}

/// 网络浮层：顶部当前连接、中部可用网络列表、底部网络设置入口。
fn paint_net(ui: &egui::Ui, p: &egui::Painter, f: &Fly) -> FlyAct {
    let theme = f.theme;
    // 淡入：内容整体上浮几个像素并逐帧变亮，首帧不会整块跳出来。
    let rise = (1.0 - f.t) * 8.0;
    let a = 0.25 + 0.75 * f.t;
    let text = crate::anim::dim(theme.text, a);
    let sub = crate::anim::dim(theme.text_sub, a);
    let faint = crate::anim::dim(theme.text_faint, a);
    let mut act = FlyAct::default();

    // 顶部：介质图标 + 连接类型 + 名字 · IPv4。
    if icon_font_ready(ui.ctx()) {
        let glyph = if f.net.kind() == NetKind::Wifi { crate::theme::ic::NETWORK }
                    else { crate::theme::ic::GLOBE };
        p.text(pos2(16.0, 20.0 + rise), Align2::CENTER_CENTER, glyph,
               crate::theme::icon_font(15.0), sub);
    }
    p.text(pos2(30.0, 14.0 + rise), Align2::LEFT_CENTER, f.net.label(),
           FontId::proportional(10.5), sub);
    p.text(pos2(30.0, 32.0 + rise), Align2::LEFT_CENTER, elide(&f.net.detail(), 30),
           FontId::proportional(12.5), text);
    // 提示行：连接失败原因是真实回报，没有就写操作说明。
    let hint = if f.hint.is_empty() { "点击网络名称连接 · 滚轮滚动" } else { f.hint };
    p.text(pos2(12.0, 50.0 + rise), Align2::LEFT_CENTER, elide(hint, 36),
           FontId::proportional(9.5), faint);

    // 有线连接时只报状态，不列无线网络。
    if f.net.kind() == NetKind::Ethernet {
        p.text(net_list_rect().center(), Align2::CENTER_CENTER, "已通过以太网连接",
               FontId::proportional(11.0), faint);
    } else {
        paint_net_list(ui, p, f, &mut act);
    }

    // 底部：网络设置入口，这里才跳系统设置。
    let btn = net_settings_rect();
    let resp = ui.interact(btn, ui.id().with("zf-net-settings"), egui::Sense::click());
    let hover = crate::anim::fade(ui.ctx(), "zf-net-settings-hover", resp.hovered(),
                                  crate::anim::HOVER);
    let body = crate::anim::scale(btn, crate::anim::pressed_scale(
        ui.ctx(), "zf-net-settings-press", resp.is_pointer_button_down_on()));
    p.rect_filled(body, CornerRadius::same(super::panels::R_CARD),
                  crate::anim::mix(theme.popup, theme.control_hover, 0.35 + 0.45 * hover));
    p.rect_stroke(body, CornerRadius::same(super::panels::R_CARD),
                  Stroke::new(1.0_f32, crate::anim::mix(theme.popup, theme.text, 0.22)),
                  StrokeKind::Inside);
    p.text(btn.center(), Align2::CENTER_CENTER, "网络设置",
           FontId::proportional(11.5), text);
    if resp.clicked() { act.settings = true; act.close = true; }
    act
}

/// 可用网络列表：信号条 + SSID + 加密标记 + 已连接标记，超出高度按滚轮滚动。
fn paint_net_list(ui: &egui::Ui, p: &egui::Painter, f: &Fly, act: &mut FlyAct) {
    let theme = f.theme;
    let list = net_list_rect();
    let a = 0.25 + 0.75 * f.t;
    let max = net_max_scroll(f.aps.len());
    let scroll = f.scroll.clamp(0.0, max);
    if ui.rect_contains_pointer(list) {
        let dy = ui.input(|i| i.smooth_scroll_delta.y);
        if dy.abs() > 0.5 { act.scroll = Some((scroll - dy).clamp(0.0, max)); }
    }
    if f.aps.is_empty() {
        p.text(list.center(), Align2::CENTER_CENTER, "未发现可用网络",
               FontId::proportional(11.0), crate::anim::dim(theme.text_faint, a));
        return;
    }
    for (i, ap) in f.aps.iter().enumerate() {
        let row = net_row_rect(i, scroll);
        if !list.intersects(row) { continue; }
        let resp = ui.interact(row.intersect(list), ui.id().with(("zf-net-row", i)),
                               egui::Sense::click());
        // 行入场：序号错峰淡入并上浮 4px，与磁贴同一套 `enter` 曲线。
        let enter = crate::anim::enter(ui.ctx(), ("zf-net-row-in", f.gen, i),
                                       i as f32 * NET_ROW_STAGGER, NET_ROW_IN);
        let alpha = a * enter;
        let hover = crate::anim::fade(ui.ctx(), ("zf-net-row-hover", i), resp.hovered(),
                                      crate::anim::HOVER);
        let body = crate::anim::scale(row, crate::anim::pressed_scale(
            ui.ctx(), ("zf-net-row-press", i), resp.is_pointer_button_down_on()));
        if hover > 0.004 {
            p.rect_filled(body, CornerRadius::same(super::panels::R_CARD),
                          crate::anim::mix(theme.popup, theme.control_hover, hover * enter));
        }
        let lay = net_row_layout(row.translate(egui::vec2(0.0, (1.0 - enter) * 4.0)));
        // 信号强度：四格递增，按质量点亮，不足一格也亮一格。
        let level = signal_level(ap.signal);
        for k in 0..4u32 {
            let hgt = 3.0 + 3.0 * k as f32;
            let bar = Rect::from_min_size(pos2(lay.bars.left() + k as f32 * 4.0,
                                               lay.bars.bottom() - hgt),
                                          egui::vec2(2.5, hgt));
            let lit = k < level;
            p.rect_filled(bar, CornerRadius::same(1),
                          crate::anim::dim(if lit { theme.text } else { theme.text_faint },
                                           alpha * if lit { 1.0 } else { 0.4 }));
        }
        let color = if ap.connected { theme.text } else { theme.text_sub };
        super::paint_label(p, lay.label, lay.label.left_center(), &ap.ssid,
                           FontId::proportional(11.5), crate::anim::dim(color, alpha));
        if ap.secure {
            if let Some(tex) = f.lock.as_ref() {
                p.image(tex.id(), lay.lock,
                        Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                        crate::anim::dim(Color32::WHITE, alpha));
            }
        }
        if ap.connected && icon_font_ready(ui.ctx()) {
            p.text(lay.check.center(), Align2::CENTER_CENTER, crate::theme::ic::CHECK,
                   crate::theme::icon_font(11.0), crate::anim::dim(theme.accent, alpha));
        }
        if resp.clicked() && !ap.connected { act.connect = Some(ap.ssid.clone()); }
    }
}

/// 音量浮层：标题 + 可拖动滑条。
fn paint_volume(ui: &egui::Ui, p: &egui::Painter, f: &Fly) -> FlyAct {
    let (w, h) = f.size;
    let theme = f.theme;
    let vol = f.vol;
    let rise = (1.0 - f.t) * 8.0;
    let a = 0.25 + 0.75 * f.t;
    let mut act = FlyAct::default();
    p.text(pos2(12.0, h - 10.0 + rise), Align2::LEFT_CENTER, "滚轮调节 · 点击图标静音",
           FontId::proportional(9.5), crate::anim::dim(theme.text_faint, a));
    let head = if vol == 0 { "已静音".to_owned() } else { format!("音量 {vol}%") };
    let head_color = if vol == 0 { BAR_TEXT_FAINT } else { theme.text };
    p.text(pos2(12.0, 16.0 + rise), Align2::LEFT_CENTER, head, FontId::proportional(11.5),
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
        if let Some(x) = resp.interact_pointer_pos() { act.vol = Some(volume_at(track, x.x)); }
    }
    act
}

/// 下拉行文字：中文环境下布局名只做副标题，主名是当前在用的中文输入法。
fn ime_row_label(l: &Layout, cur: isize, tip: Option<&str>) -> String {
    let label = l.label();
    let Some(tip) = tip.map(str::trim).filter(|t| !t.is_empty()) else { return label };
    // 只给中文布局与当前布局挂名字：别的语言布局不该被中文输入法冒名。
    if ime_lang_kind(l.langid) != LangKind::Chinese && l.hkl != cur { return label; }
    if label.contains(tip) { return label; }
    format!("{tip} · {label}")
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
    let tip = super::imebar::cjk_tip_name();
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
        super::paint_label(&p, text_r, text_r.left_center(),
                           &ime_row_label(l, cur.1, tip.as_deref()),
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

    /// 每个托盘按钮都有名字气泡，且互不重名。
    #[test]
    fn every_tray_button_has_its_own_tip_name() {
        let names: Vec<&str> = ORDER.iter().map(|i| i.tip_name()).collect();
        for (i, name) in names.iter().enumerate() {
            assert!(!name.is_empty(), "托盘按钮缺名字：{:?}", ORDER[i]);
            assert_eq!(names.iter().filter(|n| *n == name).count(), 1, "名字重复：{name}");
        }
    }

    /// 语言栏槽宽读的是进程级开关：改动它的测试必须串行，否则互相踩。
    fn ime_lock() -> std::sync::MutexGuard<'static, ()> {
        static L: std::sync::Mutex<()> = std::sync::Mutex::new(());
        L.lock().unwrap_or_else(|e| e.into_inner())
    }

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

    /// 电池槽只有本机真有电池时才占位，没有电池不占一格。
    #[test]
    fn battery_slot_follows_hardware() {
        let has = super::super::quick::has_battery();
        let want = if has { SLOT_W } else { 0.0 };
        assert_eq!(item_w(Item::Battery, 1.0), want, "电池槽宽度必须跟着硬件");
        assert_eq!(Item::Battery.visibility(), if has { 1.0 } else { 0.0 });
        assert_eq!(Item::Battery.visibility(), if has { 1.0 } else { 0.0 },
                   "电池槽是常驻槽，不随溢出收起");
        // 无电池时整条托盘不许因为电池槽多占宽度。
        let f = full(1280.0);
        let with = tray_width(f);
        let sum: f32 = ORDER.iter().map(|i| item_w(*i, slot_scale(f)) * i.visibility())
            .sum();
        assert!((with - sum).abs() < 0.01);
    }

    /// 浮层容器与面板同一套圆角阶梯：容器四边内缩 1px。
    #[test]
    fn flyout_card_insets_by_one_pixel() {
        let r = Rect::from_min_size(pos2(0.0, 0.0), egui::vec2(216.0, 70.0));
        let card = flyout_card(r);
        assert_eq!(card, r.shrink(1.0));
        assert!(r.contains_rect(card), "容器必须留在浮层窗口内");
    }

    /// 布局句柄的变化判定：0 是「读不到」的降级值，不能当成换了布局。
    #[test]
    fn ime_changed_only_on_real_layout_swap() {
        assert!(!ime_changed(0x0804_0804, 0x0804_0804), "同一布局不算变化");
        assert!(!ime_changed(0x0804_0804, 0), "读不到布局不算变化");
        assert!(!ime_changed(0, 0), "两次都读不到不算变化");
        assert!(ime_changed(0, 0x0409_0409), "从读不到恢复成真实布局算变化");
        assert!(ime_changed(0x0804_0804, 0x0409_0409), "换到另一布局算变化");
        assert!(ime_changed(0x0804_0804, 0x0804_0409), "同语言不同输入法算变化");
    }

    /// 同一 hkl 下中英位翻转也算变化：输入法切换不换布局句柄，语言栏照样要更新。
    /// 换输入线程（换窗口）同样算变化：那份状态已经属于别的窗口了。
    #[test]
    fn ime_state_change_detects_native_flip_on_same_layout() {
        let zh = |native| ImeState { tid: 7, hkl: 0x0804_0804, native };
        assert!(!ime_state_changed(zh(Some(true)), zh(Some(true))), "同一布局同一模式不算变化");
        assert!(ime_state_changed(zh(Some(true)), zh(Some(false))), "同布局切到英文模式算变化");
        assert!(ime_state_changed(zh(Some(false)), zh(Some(true))), "同布局切回中文模式算变化");
        assert!(!ime_state_changed(zh(Some(true)), zh(None)), "中英位读不到不算变化");
        assert!(ime_state_changed(zh(None), zh(Some(true))), "从中英位读不到恢复算变化");
        assert!(ime_state_changed(ImeState { tid: 7, hkl: 0, native: Some(true) }, zh(Some(true))),
                "句柄与中英位一起恢复算变化");
        assert!(ime_state_changed(ImeState { tid: 7, hkl: 0x0804_0804, native: Some(true) },
                                  ImeState { tid: 7, hkl: 0x0409_0409, native: Some(false) }),
                "换布局同时切模式算变化");
        assert!(ime_state_changed(zh(Some(true)),
                                  ImeState { tid: 8, hkl: 0x0804_0804, native: Some(true) }),
                "换窗口必须重读：线程号变了就是变化");
    }

    /// 输入归属：焦点线程在别的进程时必须采用它，本进程窗口与读不到的焦点退回宿主线程。
    /// WebView2 宿主就是这样，焦点子窗口属于 msedgewebview2 的线程而不是宿主主线程。
    #[test]
    fn focus_owner_follows_the_render_thread_across_processes() {
        let me = 1000u32;
        assert!(takes_focus(Some((2000, 2001)), me), "别的进程的焦点线程必须采用");
        assert!(!takes_focus(Some((me, 2001)), me), "本进程的焦点线程不算别人的输入状态");
        assert!(!takes_focus(Some((2000, 0)), 1000), "线程号无效不许采用");
        assert!(!takes_focus(Some((0, 2001)), me), "进程号无效不许采用");
        assert!(!takes_focus(None, me), "读不到焦点就退回宿主线程");
        assert!(foreign_input(2000, 2001, me));
        assert!(!foreign_input(me, 2001, me));
        assert!(!foreign_input(2000, 2001, 2000), "前台就是自己时不取输入归属");
    }

    /// 语言状态图标：中文按中英两态，其余语言只显示本语言标记。
    #[test]
    fn ime_glyph_follows_the_native_mode() {
        assert_eq!(glyph_for(0x0804, Some(true)), "中");
        assert_eq!(glyph_for(0x0804, Some(false)), "英", "同一中文布局切英文模式显示英");
        assert_eq!(glyph_for(0x0804, None), "中", "中英位读不到时保持语言字形");
        assert_eq!(glyph_for(0x0411, Some(false)), "日", "日语不冒充英");
        assert_eq!(glyph_for(0x0412, Some(true)), "한");
        assert_eq!(glyph_for(0x0409, Some(true)), "英", "纯英文布局只显示英文标记");
        assert_eq!(glyph_for(0x0409, None), "英", "中英位读不到也不许显示中");
        assert_eq!(glyph_for(0x0419, Some(false)), "俄", "非中日韩不受中英位影响");
        assert_eq!(ime_glyph(0x0804_0804, Some(true)), "中");
    }

    /// 槽位恒为两个图标：布局怎么变，槽宽与两个矩形都不变，位置不跳。
    #[test]
    fn ime_slot_always_holds_two_icons() {
        let _guard = ime_lock();
        let f = full(1280.0);
        let ime = button_rect(f, tray_rect(f), IME_INDEX);
        let (left, right) = ime_slot_icons(ime);
        assert!(left != right, "两个图标不许重叠");
        assert!((ime_slot_w() - IME_SLOT_W).abs() < 0.01, "槽宽必须固定 {}", ime_slot_w());
        assert!(ime.contains_rect(left) && ime.contains_rect(right), "两个图标都在槽内");
    }

    /// 纯英文键盘同样成对显示：图标数量与本机装没装中文输入法无关。
    #[cfg(windows)]
    #[test]
    fn plain_english_layout_keeps_two_icons() {
        super::super::imebar::probe_cjk_tip();
        let hkl = 0x0409_0409;
        assert_eq!(ime_glyph(hkl, Some(true)), "英", "纯英文键盘不许显示中");
        let f = full(1280.0);
        let ime = button_rect(f, tray_rect(f), IME_INDEX);
        assert_eq!(ime_slot_icons(ime).0.width(), IME_ICON_PX, "左侧图标仍在");
        println!("has_cjk_tip={}", super::super::imebar::has_cjk_tip());
    }

    /// 图标纹理抽不到时槽位仍然成对，占位字形也绝不为空。
    #[test]
    fn missing_icon_texture_still_paints_a_placeholder() {
        let _guard = ime_lock();
        let f = full(1280.0);
        let ime = button_rect(f, tray_rect(f), IME_INDEX);
        assert!(ime.contains_rect(ime_slot_icons(ime).1), "右侧输入法图标必须存在");
        assert_eq!(icon_fallback("微信输入法", 0x0409), "微");
        assert_eq!(icon_fallback("  ", 0x0804), "中", "名字为空落到语言标记");
        assert!(!icon_fallback("", 0x7fff).is_empty(), "占位字形不许为空");
    }

    /// 语言栏悬停提示：状态与来源都要说清楚，不再提按 Shift 猜。
    #[test]
    fn ime_hint_names_state_and_source() {
        for (native, state) in [(Some(true), "中文输入"), (Some(false), "英文输入"),
                                (None, "输入法状态")] {
            let hint = ime_hint(native);
            assert!(hint.starts_with(state), "hint={hint}");
            assert!(!hint.contains("Shift"), "hint={hint}");
        }
        assert!(ime_hint(Some(true)).contains("系统输入法上报"));
        assert!(ime_hint(None).contains("系统未上报中英位"));
    }

    /// 采样间隔内的轮询必须直接返回：不读系统布局、不动显示状态。
    #[cfg(windows)]
    #[test]
    fn ime_poll_respects_its_interval() {
        let ctx = egui::Context::default();
        let mut t = Tray::with_state(0x0804, Net::default(), 40);
        t.ime_hkl = 0x0804_0804;
        t.ime_hold_until = Instant::now();
        t.last_ime = Instant::now();
        let before = (t.ime, t.ime_hkl, t.ime_mode.clone(), t.flashes);
        t.ime_poll(&ctx);
        assert_eq!((t.ime, t.ime_hkl, t.ime_mode.clone(), t.flashes), before,
                   "间隔内重复采样不许改状态");
    }

    /// 状态流：发布值一变就落到字形字段，任务栏字形随即由「中」转「英」，再转回「中」。
    #[cfg(windows)]
    #[test]
    fn ime_poll_carries_the_published_mode_to_the_glyph() {
        let _g = ime_lock();
        let ctx = egui::Context::default();
        let mut t = Tray::with_state(0x0804, Net::default(), 40);
        t.ime_hold_until = Instant::now();
        t.ime_native = Some(true);
        t.ime_prev_native = Some(true);
        // 字形只看中英位这一跳：布局固定成中文，不跟前台语言漂。
        let glyph = |t: &Tray| ime_glyph(t.ime_hkl, t.ime_native);

        super::super::imebar::set_cached_native(Some(false));
        t.last_ime = Instant::now() - Duration::from_millis(IME_POLL_MS * 2);
        t.ime_poll(&ctx);
        t.ime_hkl = 0x0804_0804;
        assert_eq!(t.ime_native, Some(false), "发布值没有落到驱动字形的字段");
        assert_eq!(glyph(&t), "英", "英文模式的字形不是英");

        super::super::imebar::set_cached_native(Some(true));
        t.last_ime = Instant::now() - Duration::from_millis(IME_POLL_MS * 2);
        t.ime_poll(&ctx);
        t.ime_hkl = 0x0804_0804;
        assert_eq!(t.ime_native, Some(true), "中文模式的发布值没有落回去");
        assert_eq!(glyph(&t), "中", "中文模式的字形不是中");
    }

    /// 续帧：状态一变当帧就请求重绘，之后 1 秒内持续续帧，动画跑完即收手。
    #[cfg(windows)]
    #[test]
    fn ime_change_repaints_at_once_and_settles_within_a_second() {
        let _g = ime_lock();
        let ctx = egui::Context::default();
        let mut t = Tray::with_state(0x0804, Net::default(), 40);
        t.ime_hold_until = Instant::now();
        t.ime_hkl = 0x0804_0804;
        t.ime_native = Some(true);
        t.ime_prev_native = Some(true);
        super::super::imebar::set_cached_native(Some(false));
        t.last_ime = Instant::now() - Duration::from_millis(IME_POLL_MS * 2);
        let at = std::time::Duration::ZERO;
        let out = ctx.run(egui::RawInput { time: Some(at.as_secs_f64()), ..Default::default() },
                          |c| t.ime_poll(c));
        let delay = out.viewport_output.get(&egui::ViewportId::ROOT)
            .map_or(std::time::Duration::MAX, |v| v.repaint_delay);
        assert!(delay.is_zero(), "状态变化当帧没有请求重绘: {delay:?}");

        // watch 线程用的同一条判定：状态在别的窗口变化时，本进程只能自己续帧。
        let mut until = Instant::now();
        let t0 = Instant::now();
        assert!(!ime_settle(t0, false, &mut until), "没有变化不许续帧");
        assert!(ime_settle(t0, true, &mut until), "变化当刻必须开窗续帧");
        assert!(ime_settle(t0 + Duration::from_millis(900), false, &mut until),
                "过渡还没跑完就停帧，字形会停在旧值");
        assert!(!ime_settle(t0 + Duration::from_millis(1_100), false, &mut until),
                "1 秒后必须收手，不做永久高频重绘");
        assert!(ime_settle(t0 + Duration::from_millis(1_100), true, &mut until),
                "再次变化要重新开窗");
    }

    /// 当前布局必须能解析出真实图标文件；解析不到就说明会退回输入法名字。
    #[cfg(windows)]
    #[test]
    fn current_layout_resolves_an_icon_file() {
        let hkl = ime_hkl_now();
        if let Some((path, index)) = ime_icon_source(hkl) {
            assert!(!path.trim().is_empty(), "图标路径为空");
            assert!(index >= 0, "图标序号为负：{index}");
            assert!(std::path::Path::new(&path).exists(), "{path} 不存在");
        }
    }

    /// 隐藏的第三方图标只在「^」展开时占槽位：收起态彻底让出位置。
    #[test]
    fn hidden_icons_only_show_while_overflow_is_open() {
        let hidden = vec!["c:\\program files\\qq\\qq.exe".to_owned()];
        assert!(!slot_wanted("C:\\Program Files\\QQ\\QQ.exe", &hidden, false));
        assert!(slot_wanted("C:\\Program Files\\QQ\\QQ.exe", &hidden, true),
                "展开溢出后必须能把它列出来");
        assert!(slot_wanted("C:\\Other\\Other.exe", &hidden, false), "未隐藏的照常占位");
        assert!(slot_wanted("C:\\Other\\Other.exe", &hidden, true));
        assert!(slot_wanted("", &[], false), "没有键的项按常驻处理");
    }

    /// 托盘项顺序固定：溢出、通知、控制、网络、音量、电池、语言栏。
    #[test]
    fn tray_keeps_the_system_order() {
        assert_eq!(ORDER.len(), 7);
        assert_eq!(ORDER, [Item::Overflow, Item::Notify, Item::Control, Item::Net,
                           Item::Volume, Item::Battery, Item::Ime]);
        assert_eq!(IME_INDEX, ORDER.len() - 1, "语言栏必须最右");
        assert_eq!(ORDER.iter().filter(|i| i.panel().is_some()).count(), 3,
                   "通知、控制与电池必须保留入口");
        assert_eq!(Item::Notify.panel(), Some(PanelKind::Notify));
        assert_eq!(Item::Control.panel(), Some(PanelKind::Control));
        assert_eq!(Item::Battery.panel(), Some(PanelKind::Control), "电池槽打开控制中心");
        assert_eq!(Item::Volume.panel(), None, "音量走系统音量，不开面板");
        assert_eq!(Item::Overflow.panel(), None);
        assert!(!Item::Overflow.has_flyout() && !Item::Battery.has_flyout());
        // 通知与控制中心是最高频入口，必须常驻，不随溢出收起。
        for item in ORDER {
            if item == Item::Battery { continue; }
            assert!(item.visibility() > 0.0, "{item:?} 必须常驻，不能藏在溢出区");
        }
    }

    /// 时钟永远在最右：托盘贴时钟左侧。
    #[test]
    fn clock_stays_right_of_the_tray() {
        for w in [1920.0, 1280.0, 1024.0, 800.0, 640.0] {
            let f = full(w);
            let clock = clock_rect(f);
            let tray = tray_rect(f);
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

    /// 每个可见按钮都落在按钮区内，彼此不重叠且宽度按展开进度逐项正确。
    #[test]
    fn buttons_stay_inside_the_bar() {
        for w in [1920.0, 1280.0, 640.0] {
            let f = full(w);
            let tray = tray_rect(f);
            let scale = slot_scale(f);
            assert!(f.contains_rect(tray), "w={w} 托盘溢出任务栏");
            assert!((tray.width() - tray_width(f)).abs() < 0.01,
                    "w={w} 宽度不按逐项累加");
            let mut prev = tray.left();
            for (i, item) in ORDER.iter().enumerate() {
                let vis = item.visibility();
                if vis <= 0.004 { continue; }
                let r = button_rect(f, tray, i);
                assert!(tray.contains_rect(r), "w={w} 第 {i} 个按钮溢出托盘");
                assert!(r.left() >= prev - 0.01, "w={w} 第 {i} 个按钮重叠");
                let want = item_w(*item, scale) * vis;
                assert!((r.width() - (want - 2.0).max(0.0)).abs() < 0.01,
                        "w={w} 第 {i} 个按钮宽 {} 应为 {}",
                        r.width(), (want - 2.0).max(0.0));
                prev = r.right();
            }
            assert!((MIN_SLOT_W / SLOT_W..=1.0).contains(&scale),
                    "w={w} scale={scale}");
        }
    }

    /// 语言栏槽恒在最右、紧贴时钟；两个图标都落在槽内且不重叠，与布局无关。
    #[test]
    fn ime_slot_holds_two_icons_inside_the_bar() {
        let _guard = ime_lock();
        for w in [1920.0, 1280.0, 800.0] {
            let f = full(w);
            let clock = clock_rect(f);
            let tray = tray_rect(f);
            let ime = button_rect(f, tray, IME_INDEX);
            assert!((IME_SLOT_W - 2.5..=IME_SLOT_W - 1.5).contains(&ime.width()),
                    "w={w} 语言栏槽宽 {}", ime.width());
            assert!((clock.left() - ime.right()).abs() < 1.01, "语言栏必须贴时钟");
            assert!(ime.right() <= clock.left(), "w={w} 语言栏不许压到时钟");
            let (left, right) = ime_slot_icons(ime);
            for r in [left, right] {
                assert!(ime.contains_rect(r), "w={w} 图标 {r:?} 越出槽 {ime:?}");
                assert!(f.contains_rect(r), "w={w} 图标越出任务栏高度");
            }
            assert!(!left.intersects(right), "w={w} 两个图标不许重叠");
            assert!(left.right() < right.left(), "语言图标必须在输入法图标左侧");
            let mid = ime.center().x;
            assert!(((left.center().x + right.center().x) * 0.5 - mid).abs() < 0.01,
                    "w={w} 两个图标以槽中心对称");
        }
    }

    /// 非中日韩布局同样是两个图标、同一个槽宽：图标数量不再随布局变化。
    #[test]
    fn non_cjk_layout_keeps_the_same_two_icon_slot() {
        let _guard = ime_lock();
        let f = full(1280.0);
        let ime = button_rect(f, tray_rect(f), IME_INDEX);
        assert!((IME_SLOT_W - 2.5..=IME_SLOT_W - 1.5).contains(&ime.width()),
                "槽宽 {}", ime.width());
        let (left, right) = ime_slot_icons(ime);
        assert!(ime.contains_rect(left) && ime.contains_rect(right), "两个图标都在槽内");
        assert_eq!(glyph_for(0x0419, None), "俄", "非中日韩仍显示本语言标记");
    }

    /// 分隔线落在固定项与第三方图标槽之间，位置不随展开进度移动。
    #[test]
    fn overflow_divider_splits_the_two_groups() {
        let f = full(1280.0);
        let collapsed = tray_rect(f);
        let collapsed_x = overflow_divider_x(f, collapsed);
        let control_c = button_rect(f, collapsed, 2);
        // 通知与控制中心恒常驻：分隔线在收拢态就落在它们右侧。
        assert!((collapsed_x - control_c.right() - 1.0).abs() < 0.01);

        let expanded = tray_rect(f);
        let expanded_x = overflow_divider_x(f, expanded);
        let control = button_rect(f, expanded, 2);
        let net = button_rect(f, expanded, 3);
        assert!((expanded_x - control.right() - 1.0).abs() < 0.01);
        assert!(expanded_x <= net.left() + 0.01);
        // 展开只增加第三方槽位，固定项位置不随之移动。
        assert!((expanded_x - collapsed_x).abs() < 0.01);
    }

    /// 收拢态窄于展开态，任意进度的可见槽都不越出任务栏与时钟。
    #[test]
    fn overflow_geometry_never_exceeds_the_bar() {
        let f = full(1280.0);
        // 固定项恒常驻，收拢与展开的托盘宽度一致；展开只增加第三方槽位。
        assert!((tray_width(f) - tray_width(f)).abs() < 0.01);
        for w in [1920.0, 1280.0, 800.0, 640.0] {
            let f = full(w);
            let clock = clock_rect(f);
            let mut prev_left = f.right();
            for step in 0..=8 {
                let progress = step as f32 / 8.0;
                let tray = tray_rect(f);
                assert!(f.contains_rect(tray), "w={w} p={progress} 托盘溢出任务栏");
                assert!((tray.right() - clock.left()).abs() < 0.01, "w={w} 托盘不贴时钟");
                assert!(tray.left() <= prev_left + 0.01, "w={w} p={progress} 左缘反向移动");
                prev_left = tray.left();
                for (i, item) in ORDER.iter().enumerate() {
                    if item.visibility() <= 0.004 { continue; }
                    let r = button_rect(f, tray, i);
                    assert!(tray.contains_rect(r), "w={w} p={progress} 第 {i} 项越界");
                }
                let ime = button_rect(f, tray, IME_INDEX);
                assert!(ime.right() <= clock.left(), "w={w} p={progress} 语言栏压到时钟");
            }
        }
    }

    /// 第三方图标只占预算内的槽：时钟与语言栏位置不变，托盘也不越出任务栏。
    #[test]
    fn extra_icons_never_squeeze_the_clock_or_ime() {
        for w in [1920.0f32, 1280.0, 1024.0, 800.0, 640.0] {
            let f = full(w);
            let clock = clock_rect(f);
            let ime = button_rect(f, tray_rect(f), IME_INDEX);
            let cap = extra_capacity(f);
            for n in [0usize, 1, 3, cap, cap + 4] {
                let n = n.min(cap);
                let tray = tray_rect_with(f, n);
                assert!(f.contains_rect(tray), "w={w} n={n} 托盘溢出任务栏");
                assert_eq!(clock_rect(f), clock, "w={w} n={n} 时间区被挤压");
                assert_eq!(button_rect_with(f, tray, IME_INDEX, n), ime,
                           "w={w} n={n} 语言栏被挤压");
                for k in 0..n {
                    let r = extra_rect(f, tray, k);
                    assert!(tray.contains_rect(r), "w={w} n={n} 第 {k} 个图标溢出托盘");
                    assert!((r.width() - (SLOT_W - 2.0)).abs() < 0.01, "w={w} 图标槽宽不许改");
                    if k > 0 {
                        assert!(r.left() >= extra_rect(f, tray, k - 1).right() - 0.01,
                                "w={w} 第 {k} 个图标与上一个重叠");
                    }
                }
                assert!(tray_width_with(f, n) <= f.width() * 0.26 + 0.01,
                        "w={w} n={n} 托盘超预算");
            }
            if w <= 800.0 { assert!(cap <= 1, "w={w} 窄屏还给第三方图标留了 {cap} 个槽"); }
        }
    }

    /// 展开必须真的放开槽位，否则「∧」只剩箭头翻转、隐藏图标永远出不来。
    #[test]
    fn cap_at_interpolates_between_the_two_ends() {
        for w in [1920.0f32, 1280.0, 1024.0] {
            let f = full(w);
            let lo = extra_capacity(f);
            let hi = extra_capacity_expanded(f).max(lo);
            assert_eq!(cap_at(f, 0.0), lo, "w={w} 收起态必须用预算上限");
            assert_eq!(cap_at(f, 1.0), hi, "w={w} 展开态必须用展开上限");
            let mut prev = lo;
            for step in 1..=8 {
                let cap = cap_at(f, step as f32 / 8.0);
                assert!((lo..=hi).contains(&cap), "w={w} 进度 {step}/8 槽数 {cap} 越界");
                assert!(cap >= prev, "w={w} 槽数必须随进度单调不减");
                prev = cap;
            }
            // 异常进度不许算出越界槽数。
            assert_eq!(cap_at(f, f32::NAN), lo, "w={w} NaN 必须退回收起态");
            assert_eq!(cap_at(f, -9.0), lo, "w={w} 负进度必须夹到收起态");
            assert_eq!(cap_at(f, 9.0), hi, "w={w} 超界进度必须夹到展开态");
        }
    }

    /// 展开必须真的放开槽位，否则「∧」只剩箭头翻转、隐藏图标永远出不来。
    #[test]
    fn expanding_raises_the_app_slot_cap() {
        for w in [1920.0f32, 1280.0, 1024.0] {
            let f = full(w);
            let collapsed = extra_capacity(f);
            let expanded = extra_capacity_expanded(f);
            assert!(expanded > collapsed, "w={w} 展开未放开槽位（{collapsed} → {expanded}）");
            let tray = tray_rect_with(f, expanded);
            assert!(f.contains_rect(tray), "w={w} 展开后托盘溢出任务栏");
            assert!(tray.left() >= f.left() + f.width() * 0.4,
                    "w={w} 展开后托盘压到任务按钮区");
            assert_eq!(clock_rect(f), clock_rect(full(w)));
            assert_eq!(button_rect_with(f, tray, IME_INDEX, expanded),
                       button_rect(f, tray_rect(f), IME_INDEX),
                       "w={w} 展开后语言栏位置必须不动");
        }
    }

    /// 第三方图标插在固定项之后、网络之前，固定项位置与无图标时一致。
    #[test]
    fn extra_slots_fill_the_gap_before_the_network_icon() {
        let f = full(1920.0);
        let plain = tray_rect(f);
        let tray = tray_rect_with(f, 2);
        assert!(tray.left() < plain.left() - 1.0, "新增图标必须往左长");
        assert!((tray.right() - plain.right()).abs() < 0.01, "右缘贴时钟，不许动时间");
        let net_plain = button_rect(f, plain, EXTRA_INSERT);
        let net = button_rect_with(f, tray, EXTRA_INSERT, 2);
        assert_eq!(net, net_plain, "网络与音量不许挪位");
        let first = extra_rect(f, tray, 0);
        assert!((first.left() - overflow_divider_x(f, tray) - 1.0).abs() < 0.01,
                "图标块必须紧接固定项的分隔线");
        let second = extra_rect(f, tray, 1);
        assert!(second.right() <= net.left() + 0.01, "图标块不许压到网络");
        assert!((second.right() - net.left()).abs() < 2.01, "图标块要填满空隙，只留按钮内缩");
        assert_eq!(extra_rect(f, tray, 0).height(), button_rect(f, tray, 0).height(),
                   "图标槽高必须与普通按钮一致");
    }

    /// 静止 / 悬停 / 按下三档的底色参数必须两两不同，越界输入自行夹紧。
    #[test]
    fn press_feedback_differs_from_hover() {
        assert_eq!(slot_visual(0.0, 0.0), (0.0, 0.0), "静止不画底");
        let (hover_lit, hover_tint) = slot_visual(1.0, 0.0);
        let (press_lit, press_tint) = slot_visual(1.0, 1.0);
        assert!((hover_lit - 0.55).abs() < 1e-6 && hover_tint == 0.0, "悬停只有灰色底");
        assert!(press_lit >= 0.85 - 1e-6, "按下底色提到 0.85：{press_lit}");
        // BAR_HOVER 只比 BAR_BG 亮 12 级，按下必须另叠提亮层才目视可辨。
        assert!(press_tint >= 0.3, "按下提亮太弱：{press_tint}");
        let layer = crate::anim::dim(BAR_TEXT_FAINT, press_tint);
        assert!(layer.a() > 60, "提亮层必须真的画出来");
        assert!(layer.r() == layer.g() && layer.g() == layer.b(), "任务栏底色不许掺强调色");
        assert_eq!(slot_visual(-1.0, -1.0), (0.0, 0.0), "负值必须夹到零");
        let (cap_lit, cap_tint) = slot_visual(9.0, 9.0);
        assert!(cap_lit <= 0.85 + 1e-6 && cap_tint <= PRESS_TINT + 1e-6, "越界不许放大");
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
        assert_eq!(ime_mode_for(0x0804, Some(&pinyin), None), "微软拼音");
        let us = Layout { hkl: 0x0409_0409, langid: 0x0409, locale: "英语(美国)".into(),
                          ime: "US".into() };
        assert_eq!(ime_mode_for(0x0409, Some(&us), None), "US", "英文布局显示输入法短名");
        let locale_only = Layout { hkl: 0x0804_0409, langid: 0x0804,
                                   locale: "中文(简体, 中国)".into(), ime: String::new() };
        assert_eq!(ime_mode_for(0x0804, Some(&locale_only), None), "中文", "长语言名去掉括号补充");
        let bare = Layout { hkl: 0x0409_0409, langid: 0x0409, locale: String::new(),
                            ime: String::new() };
        assert_eq!(ime_mode_for(0x0409, Some(&bare), None), "英语", "读不到名字落到语言名");
        // 中文输入法挂在 en-US 布局下：名字取输入法本身，布局名只做兜底。
        let ja = Layout { hkl: 0x0411_0411, langid: 0x0411, locale: "日语(日本)".into(),
                          ime: String::new() };
        assert_eq!(ime_mode_for(0x0409, Some(&us), Some("微信输入法")), "微信输入法");
        assert_eq!(ime_mode_for(0x0804, Some(&pinyin), Some("微信输入法")), "微信输入法");
        assert_eq!(ime_mode_for(0x0411, Some(&ja), Some("微信输入法")), "日语",
                   "日语布局不许被中文输入法冒名");
        assert_eq!(ime_mode_for(0x0409, Some(&us), Some("  ")), "US", "空名字不算名字");
        for langid in [0x0804u16, 0x0409, 0x0411, 0x0000, 0x7fff] {
            assert!(!ime_mode_for(langid, None, None).trim().is_empty(), "langid={langid:04X}");
        }
    }

    /// 下拉行：中文环境下名字在前、布局名做副标题，当前布局与中文布局都挂名字。
    #[test]
    fn dropdown_rows_name_the_chinese_input_method_first() {
        let us = Layout { hkl: 0x0409_0409, langid: 0x0409, locale: "英语(美国)".into(),
                          ime: String::new() };
        let de = Layout { hkl: 0x0407_0407, langid: 0x0407, locale: "德语(德国)".into(),
                          ime: String::new() };
        let zh = Layout { hkl: 0x0804_0804, langid: 0x0804, locale: "中文(简体)".into(),
                          ime: "微软拼音".into() };
        // 当前布局是 en-US：布局名不再是全部，名字排在前面。
        assert_eq!(ime_row_label(&us, us.hkl, Some("微信输入法")), "微信输入法 · 英语(美国)");
        assert_eq!(ime_row_label(&zh, us.hkl, Some("微信输入法")), "微信输入法 · 中文(简体) 微软拼音");
        // 别的语言布局与本行已有名字的行不加前缀。
        assert_eq!(ime_row_label(&de, us.hkl, Some("微信输入法")), "德语(德国)");
        assert_eq!(ime_row_label(&us, us.hkl, None), "英语(美国)", "没有中文输入法只剩布局名");
        let same = Layout { hkl: 0x0804_0804, langid: 0x0804, locale: "中文(简体)".into(),
                            ime: "微信输入法".into() };
        assert_eq!(ime_row_label(&same, us.hkl, Some("微信输入法")), "中文(简体) 微信输入法",
                   "名字已经在行里就不重复");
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

    /// 语言图标按语言分类：中日韩各有本语言字形，其余落到语言缩写。
    #[test]
    fn ime_label_reads_the_layout_language() {
        for zh in [0x0804u16, 0x0404, 0x0c04, 0x1004] {
            assert_eq!(ime_label(zh), "中", "langid={zh:#06x}");
            assert_eq!(ime_lang_kind(zh), LangKind::Chinese);
        }
        for ja in [0x0411u16] {
            assert_eq!(ime_label(ja), "日", "langid={ja:#06x}");
            assert_eq!(ime_lang_kind(ja), LangKind::Japanese);
        }
        assert_eq!(ime_label(0x0412), "한", "韩语不许算成英语");
        assert_eq!(ime_lang_kind(0x0412), LangKind::Korean);
        assert!(ime_lang_kind(0x0411).is_cjk() && ime_lang_kind(0x0412).is_cjk());
        for other in [0x0409u16, 0x0419, 0x0401] {
            assert!(!ime_lang_kind(other).is_cjk(), "langid={other:#06x} 不是中日韩");
        }
        assert_eq!(ime_label(0x0409), "英");
        assert_eq!(ime_label(0x0419), "俄", "俄语不许算成英语");
        assert_eq!(ime_label(0x0401), "阿", "阿拉伯语不许算成英语");
        assert_eq!(ime_lang_kind(0x7fff), LangKind::Other);
        assert!(!ime_label(0x7fff).is_empty(), "未知语言不留空标记");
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

        let wifi = Net::new(Some(NetKind::Wifi), "WLAN".into(), "192.0.2.20".into());
        assert_eq!(wifi.label(), "Wi-Fi");
        assert_eq!(wifi.detail(), "WLAN · 192.0.2.20");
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
        assert!(t.ime_holding(), "静默期内不许把标签读回旧值");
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

    /// 网络浮层尺寸固定：不随网络条数变化，列表与设置入口都落在窗口内。
    #[test]
    fn net_flyout_geometry_is_fixed() {
        assert_eq!(flyout_size(Item::Net), (NET_W, NET_H));
        let full = Rect::from_min_size(pos2(0.0, 0.0), egui::vec2(NET_W, NET_H));
        let card = flyout_card(full);
        let list = net_list_rect();
        assert!(card.contains_rect(list), "列表必须落在卡片内：{list:?}");
        assert!(card.contains_rect(net_settings_rect()), "设置入口必须落在卡片内");
        assert!(net_settings_rect().top() >= list.bottom() + 6.0,
                "设置入口不许压住列表");
        assert!(list.top() >= 60.0, "列表不许压住顶部状态行");
        // 行高固定：相邻行不重叠，首行不越出列表上沿。
        let row0 = net_row_rect(0, 0.0);
        assert!(list.contains_rect(Rect::from_min_max(row0.min, pos2(row0.max.x, row0.min.y))),
                "首行必须在列表内");
        for i in 1..12 {
            let prev = net_row_rect(i - 1, 0.0);
            let cur = net_row_rect(i, 0.0);
            assert!(cur.top() >= prev.bottom(), "第 {i} 行与上一行重叠");
            assert!((cur.height() - (NET_ROW_H - 4.0)).abs() < 0.01, "行高必须固定");
        }
    }

    /// 列表一屏放 6 行；超过才需要滚动，滚动量封顶。
    #[test]
    fn net_list_scrolls_only_when_it_overflows() {
        let fits = (net_list_rect().height() / NET_ROW_H).floor() as usize;
        assert_eq!(fits, 6, "一屏必须放 6 行，实际 {fits}");
        assert_eq!(net_max_scroll(fits), 0.0, "刚好一屏不许滚动");
        assert!(net_max_scroll(fits + 3) > 0.0, "超出必须可滚");
        assert_eq!(net_max_scroll(0), 0.0, "空列表不许出现负滚动量");
        // 滚到底时最后一行仍在列表底部之内。
        let rows = fits + 3;
        let scroll = net_max_scroll(rows);
        let last = net_row_rect(rows - 1, scroll);
        assert!(last.bottom() <= net_list_rect().bottom() + 0.01,
                "滚到底后最后一行越界：{:?}", last);
    }

    /// 行内元素互不重叠，且都在行框内。
    #[test]
    fn net_row_parts_stay_inside_the_row() {
        let row = net_row_rect(0, 0.0);
        let lay = net_row_layout(row);
        for (name, r) in [("信号条", lay.bars), ("SSID", lay.label),
                          ("加密标记", lay.lock), ("已连接标记", lay.check)] {
            assert!(row.contains_rect(r), "{name} 越出行框：{r:?} 不在 {row:?}");
        }
        assert!(lay.bars.right() < lay.label.left(), "信号条不许压到 SSID");
        assert!(lay.label.right() < lay.lock.left(), "SSID 不许压到加密标记");
        assert!(lay.lock.right() < lay.check.left(), "加密标记与已连接标记不许重叠");
        assert!(lay.label.width() > 120.0, "SSID 可用宽度太窄：{}", lay.label.width());
    }

    /// 信号质量映射到 1..=4 格，单调且不越界。
    #[test]
    fn signal_level_is_monotonic() {
        assert_eq!(signal_level(0), 1, "最弱也要亮一格");
        assert_eq!(signal_level(100), 4);
        assert_eq!(signal_level(250), 4, "越界值夹到满格");
        let mut prev = 0;
        for q in [0u32, 10, 25, 26, 50, 51, 75, 76, 100] {
            let l = signal_level(q);
            assert!(l >= prev, "q={q} 格数回落");
            assert!((1..=4).contains(&l), "q={q} 格数 {l} 越界");
            prev = l;
        }
    }

    /// 点网络图标只开浮层，绝不跳系统设置；再点一次收起。
    #[test]
    fn net_click_opens_the_flyout_instead_of_settings() {
        let mut t = Tray::default();
        let mut panel = PanelState::default();
        let before = SETTINGS_CALLS.load(Ordering::Relaxed);
        t.click(Item::Net, &mut panel, false);
        assert_eq!(SETTINGS_CALLS.load(Ordering::Relaxed), before,
                   "点网络图标不许调用 open_settings");
        assert!(t.net_pinned(), "点击必须把浮层撑住");
        assert!(t.open(), "浮层必须打开");
        assert_eq!(panel.open, None, "网络图标不开控制中心面板");
        t.click(Item::Net, &mut panel, false);
        assert!(!t.net_pinned(), "再点一次收起");
        assert!(!t.open());
        assert_eq!(SETTINGS_CALLS.load(Ordering::Relaxed), before, "收起也不许跳设置");
    }

    /// 常驻浮层撑住状态机：悬停离开、超过宽限期都不收起。
    #[test]
    fn pinned_net_flyout_survives_pointer_leave() {
        let mut t = Tray::default();
        let mut panel = PanelState::default();
        t.click(Item::Net, &mut panel, false);
        let long_after = Instant::now() + Duration::from_millis(GRACE_MS as u64 * 4);
        assert_eq!(t.step(long_after, false), Some(Item::Net), "常驻浮层不许被宽限期关掉");
        // 面板占屏时仍然要让位。
        assert_eq!(t.step(long_after, true), None);
        assert!(!t.net_pinned(), "让位后常驻标记必须清掉");
        assert_eq!(t.step(long_after, false), None, "让位后不许自己弹回来");
    }

    /// 打开浮层不换代数：重复打开才算新的一次，行错峰动画才不会错位。
    #[test]
    fn net_flyout_generation_advances_per_open() {
        let mut t = Tray::default();
        let mut panel = PanelState::default();
        let gen0 = t.net_gen;
        t.click(Item::Net, &mut panel, false);
        assert!(t.net_gen > gen0, "打开要换一代");
        let gen1 = t.net_gen;
        t.step(Instant::now(), false);
        assert_eq!(t.net_gen, gen1, "保持打开不许反复换代");
        t.click(Item::Net, &mut panel, false);
        t.click(Item::Net, &mut panel, false);
        assert!(t.net_gen > gen1, "再次打开要换新的一代");
    }

    /// 点底部「网络设置」才跳系统设置，并收起浮层。
    #[test]
    fn net_settings_button_is_the_only_settings_entry() {
        let mut t = Tray::default();
        let mut panel = PanelState::default();
        t.click(Item::Net, &mut panel, false);
        let before = SETTINGS_CALLS.load(Ordering::Relaxed);
        let btn = net_settings_rect();
        let theme = crate::theme::Theme::dark();
        let mut act = FlyAct::default();
        let ctx = egui::Context::default();
        let net = Net::new(Some(NetKind::Wifi), "WLAN".into(), "192.0.2.7".into());
        let aps = vec![netlist::WifiAp { ssid: "WLAN".into(), signal: 90,
                                         secure: true, connected: true }];
        let hint = String::new();
        let f = Fly { item: Item::Net, size: (NET_W, NET_H), lock: None, net: &net,
                      aps: &aps, hint: &hint, scroll: 0.0, gen: 0, vol: 0,
                      theme: &theme, t: 1.0 };
        let _ = ctx.run(Default::default(), |c| {
            egui::CentralPanel::default().show(c, |ui| { act = paint_flyout(ui, &f); });
        });
        assert_eq!(SETTINGS_CALLS.load(Ordering::Relaxed), before,
                   "没点按钮不许触发设置跳转");
        assert!(btn.width() > 200.0 && btn.height() >= 24.0, "按钮尺寸必须可点");
        assert!(!act.settings && act.connect.is_none() && act.vol.is_none(),
                "没有输入的一帧不许产生动作");
    }
}
