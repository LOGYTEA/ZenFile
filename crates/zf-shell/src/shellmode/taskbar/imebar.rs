//! 任务栏上方的常驻语言栏：当前语言、布局名与真实布局下拉。
//!
//! 语言栏是独立 OS 视口：任务栏窗口只有一条的高度，容不下它上方的浮条。
//! 与三面板 / 托盘浮层 / 悬停预览互斥——任一方占屏时整窗退场，语言栏下拉打开
//! 时托盘浮层与预览都不许弹出。切换布局一律交给 `trayfly` 的后台线程与归属判定，
//! 绝不向本进程窗口投递 `WM_INPUTLANGCHANGEREQUEST`（消息回流会自锁任务栏线程）。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use egui::{pos2, Align2, CornerRadius, FontId, Rect, Stroke, StrokeKind};

use super::trayfly;
use crate::theme::Theme;

/// 语言栏尺寸与落点：宽 180–220、高 28–32，底边距任务栏顶 6px。
pub const BAR_W: f32 = 200.0;
pub const BAR_H: f32 = 30.0;
pub const BAR_GAP: f32 = 6.0;
/// 右缘离任务栏右缘的距离：语言栏压在时钟与托盘上方。
const RIGHT_INSET: f32 = 8.0;
const ROW_H: f32 = 26.0;
const DROP_PAD: f32 = 4.0;
const MAX_ROWS: usize = 12;

/// 动画时长（秒）：首次出现 180ms、下拉展开 160ms、切换高亮 120ms、收起 120ms。
pub const FADE_IN_SECS: f32 = 0.18;
pub const DROP_SECS: f32 = 0.16;
pub const PULSE_SECS: f32 = 0.12;
pub const FADE_OUT_SECS: f32 = 0.12;

/// 首次出现时从下方浮上来的距离。
const RISE_PX: f32 = 6.0;
/// 当前布局的采样间隔：读系统布局是微秒级调用，不必每帧做。
const NOW_MS: u128 = 300;
/// 布局表刷新间隔：装了新输入法后下拉要能跟上。
const LIST_MS: u128 = 3_000;

const VIEW_KEY: &str = "zf-ime-bar";
const VIEW_TITLE: &str = "ZenFile 语言栏";
const SHOW_KEY: &str = "zf-ime-bar-show";
const DROP_KEY: &str = "zf-ime-drop";

// ---------------------------------------------------------------------------
// 真实布局表
// ---------------------------------------------------------------------------

/// 一个已装键盘布局：`GetKeyboardLayoutList` 的真实表项。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Layout {
    pub hkl: isize,
    pub langid: u16,
    /// 本地化语言名，例如「中文(简体)」；读不到时为空。
    pub locale: String,
    /// 输入法 / 布局描述，例如「微软拼音」；普通键盘布局常为空。
    pub ime: String,
}

impl Layout {
    /// 下拉行文字：语言名 + 输入法描述，任何一个读不到都不会留下空白行。
    pub fn label(&self) -> String {
        let locale = if self.locale.trim().is_empty() {
            fallback_locale(self.langid)
        } else {
            self.locale.trim().to_owned()
        };
        let ime = self.ime.trim();
        if ime.is_empty() || locale.contains(ime) || ime.eq_ignore_ascii_case(&locale) {
            locale
        } else {
            format!("{locale} {ime}")
        }
    }
}

/// 读不到 locale 名时的可读兜底：按主语言给中文名，未知语言落到语言 ID。
pub fn fallback_locale(langid: u16) -> String {
    match langid & 0xff {
        0x01 => "阿拉伯语",
        0x02 => "保加利亚语",
        0x04 => "中文",
        0x05 => "捷克语",
        0x06 => "丹麦语",
        0x07 => "德语",
        0x08 => "希腊语",
        0x09 => "英语",
        0x0a => "西班牙语",
        0x0b => "芬兰语",
        0x0c => "法语",
        0x0d => "希伯来语",
        0x0e => "匈牙利语",
        0x0f => "冰岛语",
        0x10 => "意大利语",
        0x11 => "日语",
        0x12 => "韩语",
        0x13 => "荷兰语",
        0x14 => "挪威语",
        0x15 => "波兰语",
        0x16 => "葡萄牙语",
        0x19 => "俄语",
        0x1d => "瑞典语",
        0x1f => "土耳其语",
        0x22 => "乌克兰语",
        _ => return format!("键盘 {langid:04X}"),
    }
    .to_owned()
}

#[cfg(windows)]
#[link(name = "kernel32")]
extern "system" {
    fn GetLocaleInfoW(locale: u32, kind: u32, buf: *mut u16, len: i32) -> i32;
}

/// LOCALE_SLOCALIZEDDISPLAYNAME：本地化的语言名，例如「中文(简体)」。
#[cfg(windows)]
const LOCALE_SLOCALIZEDDISPLAYNAME: u32 = 0x0000_0002;

#[cfg(windows)]
fn locale_name(langid: u16) -> String {
    let mut buf = [0u16; 128];
    // LCID 的低字就是语言 ID（排序 ID 为 SORT_DEFAULT = 0）。
    let n = unsafe {
        GetLocaleInfoW(langid as u32, LOCALE_SLOCALIZEDDISPLAYNAME, buf.as_mut_ptr(),
                       buf.len() as i32)
    };
    if n <= 1 || n as usize > buf.len() { return String::new(); }
    String::from_utf16_lossy(&buf[..n as usize - 1]).trim().to_owned()
}

#[cfg(windows)]
type ImmDescriptionFn = unsafe extern "system" fn(*mut core::ffi::c_void, *mut u16, u32) -> u32;

/// `ImmGetDescriptionW` 从 imm32 动态取：Cargo 的 feature 清单里没有 IME 绑定，
/// 运行期解析既不动依赖清单，也不给不装输入法的机器加加载负担。
#[cfg(windows)]
fn imm_description_fn() -> Option<ImmDescriptionFn> {
    use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
    static F: OnceLock<Option<ImmDescriptionFn>> = OnceLock::new();
    *F.get_or_init(|| unsafe {
        let name = crate::shellmode::wide("imm32.dll");
        let lib = LoadLibraryW(name.as_ptr());
        if lib.is_null() { return None; }
        let addr = GetProcAddress(lib, c"ImmGetDescriptionW".as_ptr().cast::<u8>())? as usize;
        (addr != 0).then(|| std::mem::transmute::<usize, ImmDescriptionFn>(addr))
    })
}

#[cfg(windows)]
fn ime_description(hkl: isize) -> String {
    let Some(f) = imm_description_fn() else { return String::new() };
    let mut buf = [0u16; 128];
    let n = unsafe { f(hkl as *mut core::ffi::c_void, buf.as_mut_ptr(), buf.len() as u32) };
    let n = n as usize;
    if n == 0 || n > buf.len() { return String::new(); }
    String::from_utf16_lossy(&buf[..n]).trim().to_owned()
}

/// 系统真实布局表：当前布局排最前，HKL 去重，名字读不到也不留空。
#[cfg(windows)]
pub fn read_layouts() -> Vec<Layout> {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetKeyboardLayoutList;
    let mut out: Vec<Layout> = Vec::new();
    unsafe {
        let n = GetKeyboardLayoutList(0, std::ptr::null_mut());
        if n <= 0 { return out; }
        let mut raw = vec![std::ptr::null_mut(); n as usize];
        let got = GetKeyboardLayoutList(raw.len() as i32, raw.as_mut_ptr());
        if got <= 0 { return out; }
        for h in raw.into_iter().take(got as usize) {
            if h.is_null() { continue; }
            let hkl = h as isize;
            if out.iter().any(|l: &Layout| l.hkl == hkl) { continue; }
            let langid = (hkl as usize & 0xffff) as u16;
            out.push(Layout { hkl, langid, locale: locale_name(langid), ime: ime_description(hkl) });
        }
    }
    let now = trayfly::ime_hkl_now();
    if let Some(pos) = out.iter().position(|l| l.hkl == now) { out.rotate_left(pos); }
    out
}

#[cfg(not(windows))]
pub fn read_layouts() -> Vec<Layout> { Vec::new() }

fn list_slot() -> &'static Mutex<Vec<Layout>> {
    static S: OnceLock<Mutex<Vec<Layout>>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(Vec::new()))
}

/// 布局枚举要读注册表，交给后台线程；下拉打开时只读快照。
fn start_list_worker() {
    static STARTED: AtomicBool = AtomicBool::new(false);
    if STARTED.swap(true, Ordering::Relaxed) { return; }
    let _ = std::thread::Builder::new().name("zf-ime-list".into()).spawn(|| loop {
        let list = read_layouts();
        if let Ok(mut slot) = list_slot().lock() {
            if !list.is_empty() && *slot != list { *slot = list; }
        }
        std::thread::sleep(Duration::from_millis(LIST_MS as u64));
    });
}

fn list_snapshot() -> Vec<Layout> {
    list_slot().lock().map(|g| g.clone()).unwrap_or_default()
}

// ---------------------------------------------------------------------------
// 几何：纯计算
// ---------------------------------------------------------------------------

/// 语言栏窗口矩形（逻辑点，屏幕坐标）：底边贴任务栏上方 `BAR_GAP`，右缘靠右。
///
/// `bar_pt` 是任务栏窗口的逻辑点矩形；`win_h` 是**含下拉**的整窗高度，底边固定，
/// 高度长出来只会让窗口向上长——语言栏本体因此不会跟着移动。
pub fn bar_rect(bar_pt: (f32, f32, f32, f32), screen_w: f32, win_h: f32) -> Rect {
    let right = (bar_pt.0 + bar_pt.2 - RIGHT_INSET).min(screen_w);
    let left = (right - BAR_W).max(0.0);
    let bottom = (bar_pt.1 - BAR_GAP).max(win_h);
    Rect::from_min_size(pos2(left, bottom - win_h),
                        egui::vec2((right - left).max(1.0), win_h))
}

/// 下拉满展开所需高度：行高 × 行数 + 上下留白。
pub fn list_height(rows: usize) -> f32 {
    DROP_PAD * 2.0 + rows.clamp(1, MAX_ROWS) as f32 * ROW_H
}

// ---------------------------------------------------------------------------
// 状态
// ---------------------------------------------------------------------------

pub struct ImeBar {
    hkl: isize,
    langid: u16,
    layouts: Vec<Layout>,
    open: bool,
    /// 下拉展开进度 0..1：打开 160ms、关闭 120ms。
    drop: f32,
    /// 切换布局的次数，驱动 120ms 高亮脉冲。
    pulses: u64,
    /// 刚切过布局：接下来几轮采样沿用目标值，不让标签闪回旧布局。
    hold: u8,
    /// 打开下拉后是否真的拿到过焦点：拿到过才把失焦当成「点了别处」。
    focus_seen: bool,
    last_now: Instant,
    last_list: Instant,
}

impl Default for ImeBar {
    fn default() -> Self {
        start_list_worker();
        let hkl = trayfly::ime_hkl_now();
        Self {
            hkl,
            langid: (hkl as usize & 0xffff) as u16,
            layouts: Vec::new(),
            open: false,
            drop: 0.0,
            pulses: 0,
            hold: 0,
            focus_seen: false,
            last_now: Instant::now(),
            last_list: Instant::now() - Duration::from_millis(LIST_MS as u64),
        }
    }
}

impl ImeBar {
    /// 每帧刷新状态：当前布局直接问系统，布局表只读后台线程快照。
    fn sample(&mut self) {
        start_list_worker();
        if self.last_now.elapsed().as_millis() >= NOW_MS {
            self.last_now = Instant::now();
            if self.hold > 0 {
                self.hold -= 1;
            } else {
                self.hkl = trayfly::ime_hkl_now();
                self.langid = (self.hkl as usize & 0xffff) as u16;
            }
        }
        if self.last_list.elapsed().as_millis() >= LIST_MS {
            self.last_list = Instant::now();
            let list = list_snapshot();
            if !list.is_empty() { self.layouts = list; }
        }
    }

    /// 语言栏上显示的名字：先按 HKL 精确匹配，再退回同语言 ID，最后落到 locale 名。
    pub fn current_label(&self) -> String {
        self.layouts.iter().find(|l| l.hkl == self.hkl)
            .or_else(|| self.layouts.iter().find(|l| l.langid == self.langid))
            .map_or_else(|| fallback_locale(self.langid), |l| l.label())
    }

    /// 下拉是否在屏（含展开/收起动画）：根视口据此停掉预览与托盘浮层。
    pub fn dropdown_blocking(&self) -> bool { self.open || self.drop > 0.001 }

    /// 下拉是否处于打开状态。
    pub fn dropdown_open(&self) -> bool { self.open }

    /// 点击任务栏其它位置：下拉收起。
    pub fn close_dropdown(&mut self) {
        self.open = false;
        self.focus_seen = false;
    }

    /// 面板 / 浮层 / 预览占屏：语言栏与下拉一起收场，动画状态归零。
    fn hide(&mut self, ctx: &egui::Context) {
        self.close_dropdown();
        self.drop = 0.0;
        crate::anim::snap(ctx, DROP_KEY, 0.0);
    }

    /// 选中一个真实布局：显示立刻跟上目标，真切换在后台线程里做。
    fn switch(&mut self, hkl: isize) {
        if hkl == 0 { return; }
        self.hkl = hkl;
        self.langid = (hkl as usize & 0xffff) as u16;
        self.hold = 2;
        self.pulses = self.pulses.wrapping_add(1);
        self.close_dropdown();
        trayfly::ime_switch_to(hkl);
    }

    /// 每帧一次：推进动画并绘制语言栏视口。`blocked` = 面板 / 浮层 / 预览在屏。
    pub fn bar(&mut self, ctx: &egui::Context, bar_phys: (f32, f32, f32, f32),
               theme: &Theme, blocked: bool) {
        self.sample();
        if blocked {
            self.hide(ctx);
        } else if self.open {
            self.drop = crate::anim::number(ctx, DROP_KEY, 1.0, DROP_SECS);
        } else {
            self.drop = crate::anim::number(ctx, DROP_KEY, 0.0, FADE_OUT_SECS);
        }
        // 出现/退场都走 180ms：整窗淡出到看不见才真正撤掉视口。
        let alpha = crate::anim::fade(ctx, SHOW_KEY, !blocked, FADE_IN_SECS);
        if alpha <= 0.004 {
            crate::popup::reset(ctx, VIEW_KEY);
            return;
        }

        let ppp = ctx.pixels_per_point().max(0.01);
        let bar_pt = (bar_phys.0 / ppp, bar_phys.1 / ppp, bar_phys.2 / ppp, bar_phys.3 / ppp);
        let screen_w = ctx.screen_rect().width().max(bar_pt.0 + bar_pt.2);
        let drop_h = list_height(self.layouts.len()) * self.drop;
        let win_h = BAR_H + drop_h;
        let r = bar_rect(bar_pt, screen_w, win_h);

        let gate = crate::popup::frame(ctx, VIEW_KEY, true);
        let mut acts = Acts::default();
        let (langid, hkl) = (self.langid, self.hkl);
        let layouts = self.layouts.clone();
        let name = self.current_label();
        let (drop, open, pulses) = (self.drop, self.open, self.pulses);
        let theme = *theme;
        // 下拉的展开/收起要靠自己续帧，任务栏根视口只按秒级时钟重绘。
        if self.dropdown_blocking() { ctx.request_repaint_after(Duration::from_millis(16)); }

        let builder = egui::ViewportBuilder::default()
            .with_title(VIEW_TITLE)
            .with_decorations(false)
            .with_resizable(false)
            .with_inner_size([r.width(), win_h])
            .with_min_inner_size([r.width(), win_h])
            .with_max_inner_size([r.width(), win_h])
            .with_position([r.left(), r.top()])
            .with_always_on_top()
            .with_taskbar(false)
            .with_visible(gate.visible);
        ctx.show_viewport_immediate(egui::ViewportId::from_hash_of(VIEW_KEY), builder,
            |vctx, class| {
                if class == egui::ViewportClass::Embedded { return; }
                if vctx.input(|i| i.key_pressed(egui::Key::Escape)) { acts.close = true; }
                acts.focused = vctx.input(|i| i.focused);
                egui::CentralPanel::default()
                    .frame(egui::Frame::NONE.fill(theme.popup))
                    .show(vctx, |ui| {
                        let full = Rect::from_min_size(egui::Pos2::ZERO,
                                                       egui::vec2(r.width(), win_h));
                        // 视口没有别的窗口垫底：每个可见帧先铺满不透明底色。
                        ui.painter().rect_filled(full, CornerRadius::ZERO, theme.popup);
                        paint(ui, full, drop_h, alpha, (langid, hkl), &layouts, &name,
                              drop, open, pulses, &theme, &mut acts);
                    });
            });

        if acts.toggle {
            self.open = !self.open;
            self.focus_seen = false;
        }
        if acts.close { self.close_dropdown(); }
        if self.open && acts.focused { self.focus_seen = true; }
        // 拿到过焦点再失焦 = 用户点了别处（桌面 / 别的应用 / 任务栏）。
        if self.open && self.focus_seen && !acts.focused { self.close_dropdown(); }
        if let Some(hkl) = acts.pick { self.switch(hkl); }
    }
}

#[derive(Default)]
struct Acts {
    toggle: bool,
    close: bool,
    focused: bool,
    pick: Option<isize>,
}

// ---------------------------------------------------------------------------
// 绘制
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
fn paint(ui: &egui::Ui, full: Rect, drop_h: f32, alpha: f32, cur: (u16, isize),
         layouts: &[Layout], name: &str, drop: f32, open: bool, pulses: u64,
         theme: &Theme, acts: &mut Acts) {
    let ctx = ui.ctx();
    let radius = CornerRadius::same(6);
    let bar = Rect::from_min_size(pos2(0.0, full.bottom() - BAR_H),
                                  egui::vec2(full.width(), BAR_H));
    let p = ui.painter();
    p.rect_filled(full, radius, theme.popup);
    p.rect_stroke(full, radius,
                  Stroke::new(1.0_f32, crate::anim::mix(theme.popup, theme.text, 0.26)),
                  StrokeKind::Inside);

    if drop_h > 0.5 { paint_list(ui, full, drop_h, alpha * drop, cur, layouts, theme, acts); }

    // 语言栏本体：首次出现从下方 6px 浮上来，内容按 180ms 淡入。
    let bar_r = crate::anim::rise(bar, alpha, RISE_PX);
    let resp = ui.interact(bar, ui.id().with("zf-ime-bar"), egui::Sense::click());
    let hov = crate::anim::fade(ctx, "zf-ime-bar-hover", resp.hovered(), crate::anim::HOVER);
    let down = crate::anim::fade(ctx, "zf-ime-bar-press",
                                 resp.is_pointer_button_down_on(), crate::anim::FAST);
    let lit = (hov * 0.8).max(down * 0.9);
    let pressed = resp.is_pointer_button_down_on();
    let scale = crate::anim::pressed_scale(ctx, "zf-ime-bar-scale", pressed);
    let body = crate::anim::scale(bar_r, scale);
    let p = ui.painter();
    if lit > 0.004 {
        p.rect_filled(body, radius,
                      crate::anim::mix(theme.popup, theme.control_hover, lit * alpha));
    }
    // 切换布局后 120ms 高亮脉冲，明确告诉用户这一下切到了哪个布局。
    if pulses > 0 {
        let flash = crate::anim::pulse(ctx, "zf-ime-pulse", pulses, PULSE_SECS);
        if flash > 0.004 {
            p.rect_filled(body, radius,
                          crate::anim::mix(theme.popup, theme.accent, flash * 0.30 * alpha));
        }
    }

    let zh = trayfly::ime_is_chinese(cur.0);
    let chip = Rect::from_center_size(pos2(bar_r.left() + 18.0, bar_r.center().y),
                                      egui::vec2(22.0, 18.0));
    let chip_bg = if zh { theme.accent } else { theme.control_bg };
    p.rect_filled(chip, CornerRadius::same(4),
                  crate::anim::mix(theme.popup, chip_bg, 0.24 * alpha));
    p.text(chip.center(), Align2::CENTER_CENTER, trayfly::ime_label(cur.0),
           FontId::proportional(10.5),
           crate::anim::dim(if zh { theme.accent } else { theme.text_sub }, alpha));
    let name_r = Rect::from_min_max(pos2(chip.right() + 8.0, bar_r.top()),
                                    pos2(bar_r.right() - 22.0, bar_r.bottom()));
    super::paint_label(p, name_r, name_r.left_center(), name, FontId::proportional(10.5),
                       crate::anim::dim(theme.text, alpha));
    if trayfly::icon_font_ready(ctx) {
        let glyph = if open { crate::theme::ic::CHEVRON_UP } else { crate::theme::ic::CHEVRON_DOWN };
        p.text(pos2(bar_r.right() - 11.0, bar_r.center().y), Align2::CENTER_CENTER, glyph,
               crate::theme::icon_font(9.0), crate::anim::dim(theme.text_sub, alpha));
    }
    if resp.clicked() { acts.toggle = true; }
}

/// 下拉列表：逐行画出真实布局，当前布局带强调条，点击即切换。
fn paint_list(ui: &egui::Ui, full: Rect, drop_h: f32, a: f32, cur: (u16, isize),
              layouts: &[Layout], theme: &Theme, acts: &mut Acts) {
    let ctx = ui.ctx();
    let area = Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(full.width(), drop_h));
    let p = ui.painter().with_clip_rect(area);
    let radius = CornerRadius::same(4);
    for (i, l) in layouts.iter().take(MAX_ROWS).enumerate() {
        let row = Rect::from_min_size(pos2(0.0, DROP_PAD + i as f32 * ROW_H),
                                      egui::vec2(full.width(), ROW_H));
        // 展开过程中还没长出来的行不画也不可点，避免半空误触。
        if row.bottom() > drop_h + 0.5 { break; }
        let resp = ui.interact(row, ui.id().with(("zf-ime-row", i)), egui::Sense::click());
        let hov = crate::anim::fade(ctx, ("zf-ime-row-hover", i), resp.hovered(),
                                    crate::anim::HOVER);
        let down = crate::anim::fade(ctx, ("zf-ime-row-press", i),
                                     resp.is_pointer_button_down_on(), crate::anim::FAST);
        let lit = (hov * 0.85).max(down);
        let selected = l.hkl == cur.1 || (cur.1 == 0 && l.langid == cur.0);
        let inner = row.shrink2(egui::vec2(4.0, 2.0));
        if selected {
            p.rect_filled(inner, radius,
                          crate::anim::mix(theme.popup, theme.control_bg, 0.85 * a));
            p.rect_filled(Rect::from_min_size(pos2(6.0, row.top() + 7.0),
                                              egui::vec2(2.0, ROW_H - 14.0)),
                          CornerRadius::same(1), crate::anim::dim(theme.accent, a));
        }
        if lit > 0.004 {
            p.rect_filled(inner, radius,
                          crate::anim::mix(theme.popup, theme.control_hover, lit * a));
        }
        let text_r = Rect::from_min_max(pos2(14.0, row.top()), pos2(row.right() - 8.0, row.bottom()));
        let color = if selected { theme.text } else { theme.text_sub };
        super::paint_label(&p, text_r, text_r.left_center(), &l.label(),
                           FontId::proportional(11.0), crate::anim::dim(color, a));
        if resp.clicked() { acts.pick = Some(l.hkl); }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bar_pt(w: f32, bar_h: f32) -> (f32, f32, f32, f32) {
        (0.0, 1000.0 - bar_h, w, bar_h)
    }

    /// 语言栏落在屏幕内、尺寸在规格区间、底边距任务栏顶 6px、靠右。
    #[test]
    fn bar_geometry_stays_on_screen() {
        for w in [1920.0f32, 1366.0, 1024.0, 800.0] {
            for win_h in [BAR_H, BAR_H + list_height(4)] {
                let r = bar_rect(bar_pt(w, 36.0), w, win_h);
                assert!((BAR_W..=220.0).contains(&r.width()), "w={w} 宽度 {} 越界", r.width());
                assert!(r.left() >= 0.0 && r.right() <= w, "w={w} 横向越界 {}", r.left());
                assert!(r.bottom() <= 1000.0 - 36.0 - BAR_GAP + 0.01, "w={w} 没贴任务栏顶");
                assert!(r.top() >= 0.0, "w={w} 顶边越界 {}", r.top());
                // 语言栏本体恒在窗口底边 30px 内，窗口长高只向上长。
                assert!((r.bottom() - (1000.0 - 36.0 - BAR_GAP)).abs() < 0.01);
            }
            assert!((BAR_H..=32.0).contains(&BAR_H), "语言栏高度必须在 28–32");
            assert!((180.0..=220.0).contains(&BAR_W), "语言栏宽度必须在 180–220");
        }
    }

    /// 下拉高度随行数增长，但行数再也不能把窗口撑出屏幕可用范围。
    #[test]
    fn dropdown_height_grows_with_rows_but_is_capped() {
        assert!(list_height(2) < list_height(5));
        assert_eq!(list_height(0), list_height(1), "空表也要留一行高度");
        assert_eq!(list_height(99), list_height(MAX_ROWS), "行数必须封顶");
    }

    /// 下拉的每一项都来自 `GetKeyboardLayoutList` 的真实表项，名字不为空。
    #[cfg(windows)]
    #[test]
    fn dropdown_items_come_from_the_real_layout_list() {
        let list = read_layouts();
        assert!(!list.is_empty(), "系统至少要有一个键盘布局");
        let mut seen = std::collections::HashSet::new();
        for l in &list {
            assert!(l.hkl != 0, "布局句柄不能为空");
            assert!(seen.insert(l.hkl), "HKL {:?} 重复", l.hkl);
            let label = l.label();
            assert!(!label.trim().is_empty(), "langid={:04X} 标签为空", l.langid);
            assert!(l.locale.is_empty() || !l.locale.trim().is_empty());
        }
        // 具体布局名由系统给，读不到时必须落到可读的 locale 名。
        assert!(!fallback_locale(list[0].langid).is_empty());
    }

    /// 读不到任何名字时也不能显示空白：未知语言落到语言 ID。
    #[test]
    fn missing_names_fall_back_to_readable_text() {
        for langid in [0x0804u16, 0x0409, 0x0411, 0x0000, 0x7fff] {
            assert!(!fallback_locale(langid).trim().is_empty(), "langid={langid:04X}");
        }
        let bare = Layout { hkl: 1, langid: 0x0804, locale: String::new(), ime: String::new() };
        assert_eq!(bare.label(), "中文");
        let desc_only = Layout { hkl: 2, langid: 0x0409, locale: String::new(),
                                 ime: "微软拼音".into() };
        assert_eq!(desc_only.label(), "英语 微软拼音");
        let both = Layout { hkl: 3, langid: 0x0804, locale: "中文(简体)".into(),
                            ime: "微软拼音".into() };
        assert_eq!(both.label(), "中文(简体) 微软拼音");
    }

    /// 选择项走的是托盘那条防死锁路径：本进程窗口只落布局，绝不投递消息。
    #[test]
    fn picking_a_layout_never_posts_to_this_process() {
        let me = std::process::id();
        assert_eq!(trayfly::ime_plan(Some((0x1234, me)), me), trayfly::ImePlan::Local);
        assert_eq!(trayfly::ime_plan(Some((0x1234, me + 1)), me), trayfly::ImePlan::Post(0x1234));
        assert_eq!(trayfly::ime_plan(None, me), trayfly::ImePlan::None);
    }

    /// 面板 / 浮层占屏：语言栏与下拉一起收起，且不再报告「下拉占屏」。
    #[test]
    fn any_panel_or_flyout_hides_the_bar_and_dropdown() {
        let ctx = egui::Context::default();
        let mut b = ImeBar::default();
        b.open = true;
        b.drop = 1.0;
        assert!(b.dropdown_blocking());
        b.hide(&ctx);
        assert!(!b.dropdown_open(), "面板打开时下拉必须收起");
        assert!(!b.dropdown_blocking(), "收起后不许再挡住托盘浮层与预览");
        assert!(b.drop.abs() < f32::EPSILON);
    }

    /// 切换布局：显示立刻跟上目标，脉冲计数增加，下拉关闭。
    #[test]
    fn switching_updates_the_label_and_fires_the_pulse() {
        let mut b = ImeBar::default();
        b.layouts = vec![
            Layout { hkl: 0x04090409, langid: 0x0409, locale: "英语(美国)".into(),
                     ime: "US".into() },
            Layout { hkl: 0x08040804, langid: 0x0804, locale: "中文(简体)".into(),
                     ime: "微软拼音".into() },
        ];
        b.hkl = 0x04090409;
        b.langid = 0x0409;
        assert_eq!(b.current_label(), "英语(美国) US");
        b.open = true;
        b.switch(0x08040804);
        assert_eq!(b.hkl, 0x08040804);
        assert_eq!(b.langid, 0x0804);
        assert_eq!(b.current_label(), "中文(简体) 微软拼音");
        assert_eq!(b.pulses, 1, "切换要有高亮脉冲");
        assert_eq!(b.hold, 2, "采样要跳过两轮，标签不能闪回旧布局");
        assert!(!b.dropdown_open());
        assert!(trayfly::ime_is_chinese(b.langid));
    }

    /// 所有动画时长都必须长到看得见：少于 120ms 的动画等于闪一下。
    #[test]
    fn animation_durations_are_visible() {
        for (name, secs) in [("出现", FADE_IN_SECS), ("下拉", DROP_SECS),
                             ("脉冲", PULSE_SECS), ("收起", FADE_OUT_SECS)] {
            assert!(secs >= 0.12, "{name} 动画只有 {secs}s");
        }
        assert!(RISE_PX >= 4.0, "出现必须有可见的上浮");
    }
}
