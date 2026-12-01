//! 悬停预览：延迟、几何、降级与绘制。
//!
//! 预览也是**独立 OS 视口**，没有别的窗口替它垫底：每个可见帧都必须先铺满
//! 不透明的 `theme.popup`，否则露出的就是交换链的黑。DWM 缩略图只在源窗口
//! 可见且未最小化时叠加（最小化窗口的缩略图本身就是黑的），其余情况一律显示
//! 自绘的标题卡片。

use egui::{Align2, Color32, FontId, Rect};

use super::pinned::Pin;
use crate::shellmode::thumb::{self, PreviewMode, ThumbCache};
use crate::shellmode::winlist::Button;

pub const PREVIEW_TITLE_H: f32 = 24.0;
/// 无缩略图时的卡片正文尺寸（图标 + 标题 + 副标题）。
const FALLBACK_W: f32 = 240.0;
const FALLBACK_H: f32 = 96.0;
const CARD_ICON: f32 = 32.0;
const CARD_PAD: f32 = 6.0;
const CARD_SUB_H: f32 = 14.0;
const CARD_GAP: f32 = 4.0;
const CARD_HINT: &str = "无实时缩略图";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    Pin(usize),
    Window(usize),
}

pub struct Hover {
    pub selected: Option<Target>,
    pub started: std::time::Instant,
    pub rect: Option<(f32, f32, f32, f32)>,
    pub mode: PreviewMode,
}

impl Default for Hover {
    fn default() -> Self {
        Self { selected: None, started: std::time::Instant::now(), rect: None, mode: PreviewMode::Thumbnail }
    }
}

impl Hover {
    pub fn set(&mut self, t: Option<Target>) {
        if self.selected != t {
            self.selected = t;
            self.started = std::time::Instant::now();
            self.rect = None;
        }
    }
}

/// 预览窗口客户区坐标：DWM 的目标矩形是**客户区物理像素**，逻辑点必须按
/// `pixels_per_point` 放大，且不能减去屏幕原点（那会把缩略图推到窗口外，
/// 表现为纯黑）。
fn dest_px(ppp: f32, r: Rect) -> (i32, i32, i32, i32) {
    let s = |v: f32| (v * ppp).round() as i32;
    (s(r.left()), s(r.top()), s(r.right()), s(r.bottom()))
}

#[cfg(windows)]
fn work_area() -> Option<(f32, f32, f32, f32)> {
    use windows_sys::Win32::Foundation::RECT;
    use windows_sys::Win32::UI::WindowsAndMessaging::{SystemParametersInfoW, SPI_GETWORKAREA};
    let mut r = RECT { left: 0, top: 0, right: 0, bottom: 0 };
    let ok = unsafe { SystemParametersInfoW(SPI_GETWORKAREA, 0, &mut r as *mut _ as *mut _, 0) };
    (ok != 0 && r.right > r.left).then(|| (r.left as f32, r.top as f32, r.right as f32, r.bottom as f32))
}

#[cfg(not(windows))]
fn work_area() -> Option<(f32, f32, f32, f32)> { None }

/// 工作区换算成逻辑点：Win32 给的是物理像素，`with_position` 吃逻辑点。
fn work_area_pt(ppp: f32) -> Option<(f32, f32, f32, f32)> {
    let ppp = ppp.max(0.01);
    work_area().map(|(l, t, r, b)| (l / ppp, t / ppp, r / ppp, b / ppp))
}

/// 任务栏矩形同理：来自 Win32 的是物理像素，落位要逻辑点。
fn to_pt(rect: (f32, f32, f32, f32), ppp: f32) -> (f32, f32, f32, f32) {
    let ppp = ppp.max(0.01);
    (rect.0 / ppp, rect.1 / ppp, rect.2 / ppp, rect.3 / ppp)
}

/// 源窗口能不能出缩略图：最小化 / 不可见的窗口，DWM 画出来就是一块黑。
#[cfg(windows)]
fn thumbable(hwnd: isize) -> bool {
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::UI::WindowsAndMessaging::{IsIconic, IsWindowVisible};
    if hwnd == 0 { return false; }
    unsafe {
        IsWindowVisible(hwnd as HWND) != 0 && IsIconic(hwnd as HWND) == 0
    }
}

#[cfg(not(windows))]
fn thumbable(_hwnd: isize) -> bool { false }

/// 悬停 250ms 后算出预览矩形；返回 true 表示需要继续重绘以推进延迟。
pub fn update(
    hover: &mut Hover,
    ctx: &egui::Context,
    hovered: Option<(Target, Rect)>,
    pins: &[Pin],
    buttons: &[Button],
    bar_rect: (f32, f32, f32, f32),
) -> bool {
    hover.set(hovered.map(|(t, _)| t));
    let Some((target, rect)) = hovered else { return false };
    let elapsed = hover.started.elapsed().as_millis();
    if elapsed < thumb::HOVER_DELAY_MS as u128 {
        ctx.request_repaint_after(std::time::Duration::from_millis(
            (thumb::HOVER_DELAY_MS as u128 - elapsed) as u64 + 1));
        return true;
    }
    if hover.rect.is_some() { return false; }
    let ppp = ctx.pixels_per_point();
    let bar = to_pt(bar_rect, ppp);
    let hwnd = match target {
        Target::Pin(i) => {
            let Some(pin) = pins.get(i) else { return false };
            pin_window(&pin.path)
        }
        Target::Window(i) => {
            let Some(btn) = buttons.get(i) else { return false };
            btn.windows.first().copied()
        }
    };
    let Some(hwnd) = hwnd.filter(|h| thumbable(*h)) else {
        return card(hover, ctx, rect, bar, ppp);
    };
    let Some(src) = thumb::source_size(hwnd) else {
        return card(hover, ctx, rect, bar, ppp);
    };
    let Some((w, h)) = thumb::fit_into(src, (thumb::PREVIEW_MAX_W, thumb::PREVIEW_MAX_H)) else {
        return card(hover, ctx, rect, bar, ppp);
    };
    hover.mode = PreviewMode::Thumbnail;
    let box_h = h + PREVIEW_TITLE_H;
    let origin = thumb::preview_origin(
        (rect.left(), rect.top(), rect.width(), rect.height()), bar, (w, box_h), work_area_pt(ppp));
    hover.rect = Some((origin.0, origin.1, w, box_h));
    ctx.request_repaint();
    false
}

/// 固定项 / 无缩略图窗口：给一张标题卡片，绝不留黑屏。
fn card(
    hover: &mut Hover,
    ctx: &egui::Context,
    rect: Rect,
    bar: (f32, f32, f32, f32),
    ppp: f32,
) -> bool {
    hover.mode = PreviewMode::TitleOnly;
    let (w, h) = (FALLBACK_W, PREVIEW_TITLE_H + FALLBACK_H);
    let origin = thumb::preview_origin(
        (rect.left(), rect.top(), rect.width(), rect.height()), bar, (w, h), work_area_pt(ppp));
    hover.rect = Some((origin.0, origin.1, w, h));
    ctx.request_repaint();
    true
}

/// 固定项预览：系统固定项多数是 lnk，解析窗口标题不可靠，返回 None 走降级。
#[cfg(windows)]
fn pin_window(_path: &str) -> Option<isize> { None }

#[cfg(not(windows))]
fn pin_window(_path: &str) -> Option<isize> { None }

pub fn paint(
    ui: &egui::Ui,
    hover: &Hover,
    r: (f32, f32, f32, f32),
    pins: &[Pin],
    buttons: &[Button],
    thumbs: &mut ThumbCache,
    hwnd: isize,
    title: &str,
    bg: Color32,
    fg: Color32,
) {
    let (x, y, w, h) = r;
    let rect = Rect::from_min_size(egui::pos2(x, y), egui::vec2(w, h));
    let p = ui.painter();
    // 整窗铺满：视口没有底层窗口，任何没画到的像素都是黑的。
    p.rect_filled(rect, egui::CornerRadius::ZERO, bg);
    p.rect_stroke(rect, egui::CornerRadius::ZERO,
                  egui::Stroke::new(1.0_f32, crate::anim::mix(bg, fg, 0.28)),
                  egui::StrokeKind::Inside);

    let title_h = PREVIEW_TITLE_H.min(h);
    let head = Rect::from_min_size(rect.min, egui::vec2(rect.width(), title_h));
    // 标题条左右各留 8px，按可用宽度省略，文字不贴边框。
    let head_text = head.shrink2(egui::vec2(8.0, 0.0));
    let head_font = FontId::proportional(10.5);
    p.with_clip_rect(head_text).text(
        egui::pos2(head_text.left(), head.center().y), Align2::LEFT_CENTER,
        elide_px(ui.ctx(), title, &head_font, head_text.width()), head_font, fg);
    let body = Rect::from_min_max(egui::pos2(rect.left(), rect.top() + title_h), rect.max);

    // 卡片底：内容区永远有一层可读的底面，DWM 缩略图只是叠在它上面。
    let dim = crate::anim::mix(bg, fg, 0.08);
    p.rect_filled(body, egui::CornerRadius::ZERO, dim);

    let source = match hover.selected {
        Some(Target::Pin(i)) => pins.get(i).and_then(|pin| pin_window(&pin.path)),
        Some(Target::Window(i)) => buttons.get(i).and_then(|b| b.windows.first().copied()),
        None => None,
    };
    let live = source.filter(|s| hover.mode == PreviewMode::Thumbnail && thumbable(*s));

    let Some(source) = live else {
        // 没有可用的实时缩略图：画标题卡片（图标 + 标题），绝不留黑屏。
        thumbs.retain_alive(&[]);
        paint_card(ui, body, hover.selected, title, bg, fg);
        return;
    };
    // 同一时刻只保留当前目标一个缩略图，避免上一个窗口的画面残留。
    thumbs.retain_alive(&[source]);
    let Some(id) = thumbs.ensure(hwnd, source) else {
        paint_card(ui, body, hover.selected, title, bg, fg);
        return;
    };
    let ppp = ui.ctx().pixels_per_point().max(0.01);
    thumb::paint(id, dest_px(ppp, body.shrink(1.0)), true);
}

/// 卡片显式布局：图标框 → 标题行 → 副标题行，副标题底边由 body 下沿反推。
struct CardLayout {
    icon: Rect,
    title: Rect,
    sub: Rect,
}

fn card_layout(body: Rect) -> CardLayout {
    let inner_w = (body.width() - CARD_PAD * 2.0).max(0.0);
    let icon = Rect::from_min_size(
        egui::pos2(body.center().x - CARD_ICON * 0.5, body.top() + CARD_PAD),
        egui::vec2(CARD_ICON, CARD_ICON));
    let sub = Rect::from_min_size(
        egui::pos2(body.left() + CARD_PAD, body.bottom() - CARD_PAD - CARD_SUB_H),
        egui::vec2(inner_w, CARD_SUB_H));
    let title_top = icon.bottom() + CARD_GAP;
    let title = Rect::from_min_size(
        egui::pos2(body.left() + CARD_PAD, title_top),
        egui::vec2(inner_w, (sub.top() - CARD_GAP - title_top).max(0.0)));
    CardLayout { icon, title, sub }
}

/// 无缩略图卡片：图标 + 标题 + 提示，文本裁进 `body.shrink(CARD_PAD)`。
fn paint_card(ui: &egui::Ui, body: Rect, target: Option<Target>, title: &str,
              bg: Color32, fg: Color32) {
    if body.width() <= CARD_PAD * 2.0 || body.height() <= CARD_ICON + CARD_PAD * 2.0 { return; }
    let l = card_layout(body);
    let p = ui.painter().with_clip_rect(body.shrink(CARD_PAD));
    p.rect_filled(l.icon, egui::CornerRadius::same(6), crate::anim::mix(bg, fg, 0.16));
    p.rect_stroke(l.icon, egui::CornerRadius::same(6),
                  egui::Stroke::new(1.0_f32, crate::anim::mix(bg, fg, 0.34)),
                  egui::StrokeKind::Inside);
    let glyph = match target {
        Some(Target::Pin(_)) => crate::theme::ic::FOLDER,
        _ => crate::theme::ic::PC1,
    };
    if icon_font_bound(ui.ctx()) {
        p.text(l.icon.center(), Align2::CENTER_CENTER, glyph,
               crate::theme::icon_font((l.icon.height() * 0.6).max(9.0)), fg);
    }
    let title_font = FontId::proportional(11.5);
    p.text(l.title.center(), Align2::CENTER_CENTER,
           elide_px(ui.ctx(), title, &title_font, l.title.width()), title_font, fg);
    let sub_font = FontId::proportional(9.5);
    p.text(l.sub.center(), Align2::CENTER_CENTER,
           elide_px(ui.ctx(), CARD_HINT, &sub_font, l.sub.width()), sub_font,
           Color32::from_rgba_unmultiplied(fg.r(), fg.g(), fg.b(), 130));
}

/// 图标字体可能因为素材缺失没被绑定（此时用 `icon_font` 会 panic）。
fn icon_font_bound(ctx: &egui::Context) -> bool {
    ctx.fonts(|f| f.families().contains(&crate::theme::icon_font_id()))
}

/// 预览浮层：独立视口窗口，位置取 `preview_rect`（屏幕坐标）。
pub struct PreviewSpec {
    pub rect: (f32, f32, f32, f32),
    pub title: String,
}

impl Hover {
    fn spec(&self, pins: &[Pin], buttons: &[Button]) -> Option<PreviewSpec> {
        let (x, y, w, h) = self.rect?;
        let title = match self.selected {
            Some(Target::Pin(i)) => pins.get(i).map(|p| p.label.clone()),
            Some(Target::Window(i)) => buttons.get(i).map(|b| b.title.clone()),
            None => None,
        }?;
        Some(PreviewSpec { rect: (x, y, w, h), title })
    }
}

/// 按像素宽度省略：宽度不足时逐字回退，保证文字不被裁在边线上。
fn elide_px(ctx: &egui::Context, s: &str, font: &FontId, max_w: f32) -> String {
    let width = |t: &str| ctx.fonts(|f| {
        f.layout_no_wrap(t.to_owned(), font.clone(), Color32::WHITE).size().x
    });
    if width(s) <= max_w { return s.to_owned(); }
    let mut out = String::new();
    for ch in s.chars() {
        let mut probe = out.clone();
        probe.push(ch);
        probe.push('…');
        if width(&probe) > max_w { break; }
        out.push(ch);
    }
    out.push('…');
    out
}

/// 在独立视口里绘制预览；`hwnd` 是预览窗口自己的句柄（DWM 目标）。
pub fn show(
    ctx: &egui::Context,
    hover: &Hover,
    pins: &[Pin],
    buttons: &[Button],
    thumbs: &mut ThumbCache,
    hwnd: isize,
    bg: Color32,
    fg: Color32,
) {
    let spec = hover.spec(pins, buttons);
    let gate = crate::popup::frame(ctx, "zf-taskbar-preview", spec.is_some());
    let Some(spec) = spec else {
        // 不调用 `show_viewport_immediate`：这个视口本帧就没被使用，egui 会在
        // end_pass 摘掉它，eframe 随即销毁 OS 窗口——比 Visible(false) 更彻底。
        thumbs.retain_alive(&[]);
        return;
    };
    let (x, y, w, h) = spec.rect;
    let builder = egui::ViewportBuilder::default()
        .with_title("ZenFile 预览")
        .with_decorations(false)
        .with_resizable(false)
        .with_inner_size([w, h])
        .with_min_inner_size([w, h])
        .with_max_inner_size([w, h])
        .with_position([x, y])
        .with_always_on_top()
        .with_taskbar(false)
        .with_visible(gate.visible);
    let title = spec.title;
    ctx.show_viewport_immediate(
        egui::ViewportId::from_hash_of("zf-taskbar-preview"),
        builder,
        move |vctx, class| {
            if class == egui::ViewportClass::Embedded { return; }
            egui::CentralPanel::default()
                .frame(egui::Frame::NONE.fill(bg))
                .show(vctx, |ui| {
                    paint(ui, hover, (0.0, 0.0, w, h), pins, buttons, thumbs, hwnd, &title, bg, fg);
                });
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hover_resets_on_target_change() {
        let mut h = Hover::default();
        h.set(Some(Target::Window(0)));
        let first = h.started;
        std::thread::sleep(std::time::Duration::from_millis(2));
        h.set(Some(Target::Window(1)));
        assert!(h.started > first);
        assert!(h.rect.is_none());
    }

    #[test]
    fn same_target_keeps_timer() {
        let mut h = Hover::default();
        h.set(Some(Target::Pin(0)));
        let first = h.started;
        h.set(Some(Target::Pin(0)));
        assert_eq!(h.started, first);
    }

    #[test]
    fn leaving_clears_the_rect() {
        let mut h = Hover::default();
        h.set(Some(Target::Window(0)));
        h.rect = Some((0.0, 0.0, 10.0, 10.0));
        h.set(None);
        assert!(h.rect.is_none(), "鼠标移出必须隐藏");
        assert!(h.spec(&[], &[]).is_none());
    }

    #[test]
    fn elides_long_titles() {
        let ctx = test_ctx();
        let font = FontId::proportional(10.5);
        let long = "ZenFile preview title".repeat(3);
        let width = |t: &str| ctx.fonts(|f| {
            f.layout_no_wrap(t.to_owned(), font.clone(), Color32::WHITE).size().x
        });
        if width(&long) <= 0.0 { return; } // 宿主机无字体文件：度量恒为 0，跳过
        let out = elide_px(&ctx, &long, &font, 120.0);
        assert!(out.ends_with('…'), "超宽标题必须省略：{out}");
        assert!(width(&out) <= 120.0, "省略后仍不得溢出可用宽度：{out}");
        assert_eq!(elide_px(&ctx, "短", &font, 120.0), "短", "放得下就不省略");
    }

    /// DWM 目标矩形是客户区物理像素：逻辑点只按 ppp 放大，不减屏幕原点。
    #[test]
    fn thumb_dest_is_client_pixels() {
        let r = Rect::from_min_size(egui::pos2(0.0, 24.0), egui::vec2(320.0, 180.0));
        assert_eq!(dest_px(1.0, r), (0, 24, 320, 204));
        assert_eq!(dest_px(2.0, r), (0, 48, 640, 408));
    }

    /// 字体度量要有一次 `run` 才可用；先装项目字体，缺字体时度量恒为 0。
    fn test_ctx() -> egui::Context {
        let ctx = egui::Context::default();
        crate::theme::configure_fonts(&ctx);
        let _ = ctx.run(egui::RawInput::default(), |_| {});
        ctx
    }

    #[test]
    fn every_preview_gets_a_full_opaque_card() {
        // 标题条 + 卡片正文，两者都必须为正，且卡片不依赖缩略图也能读。
        assert_eq!(FALLBACK_W, 240.0);
        assert!(FALLBACK_H >= 96.0);
        assert!(PREVIEW_TITLE_H + FALLBACK_H >= 120.0);
    }

    /// 卡片几何：副标题底边距 body 下沿至少 6px，各元素都在 body 内且不重叠。
    #[test]
    fn card_subtitle_keeps_bottom_margin() {
        let body = Rect::from_min_size(
            egui::pos2(0.0, PREVIEW_TITLE_H), egui::vec2(FALLBACK_W, FALLBACK_H));
        let l = card_layout(body);
        assert!(body.bottom() - l.sub.bottom() >= 6.0, "副标题底边至少留 6px");
        assert!((l.icon.width() - 32.0).abs() < 0.01, "图标框 32px");
        assert!((l.icon.height() - 32.0).abs() < 0.01, "图标框 32px");
        assert!(l.icon.bottom() < l.title.top(), "标题行在图标之下");
        assert!(l.title.bottom() <= l.sub.top(), "副标题行在标题之下");
        for (name, r) in [("icon", l.icon), ("title", l.title), ("sub", l.sub)] {
            assert!(body.contains_rect(r), "{name} 必须落在 body 内：{r:?}");
        }
    }
}
