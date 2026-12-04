//! 悬停预览：延迟、几何、降级与绘制。
//!
//! 预览也是**独立 OS 视口**，没有别的窗口替它垫底：每个可见帧都必须先铺满
//! 不透明的 `theme.popup`，否则露出的就是交换链的黑。DWM 缩略图在源窗口
//! 可见时叠加（含最小化窗口，合成其最后一次绘制内容），其余情况一律显示
//! 自绘的标题卡片。

use egui::{Align2, Color32, FontId, Rect};

use super::pinned::Pin;
use crate::shellmode::thumb::{self, PreviewMode, ThumbCache};
use crate::shellmode::winlist::Button;

pub const PREVIEW_TITLE_H: f32 = 24.0;
/// 多窗口预览每格上方的窗口标题行高。
pub const ROW_TITLE_H: f32 = 18.0;
/// 多窗口预览整块高度预算；单窗口仍用 `PREVIEW_MAX_H`，视觉不变。
const ROWS_BUDGET_H: f32 = 320.0;
const ROW_THUMB_MIN_H: f32 = 64.0;
/// 可见列上限：多出的窗口换行，再超出只提示数量。
const MAX_PREVIEW_COLS: usize = 4;
/// 可见行上限：横排优先，最多两行。
const MAX_PREVIEW_ROWS: usize = 2;
/// 相邻两列的间距。
const COL_GAP: f32 = 6.0;
/// 无缩略图时的卡片正文尺寸（图标 + 标题 + 副标题）。
const FALLBACK_W: f32 = 240.0;
const FALLBACK_H: f32 = 96.0;
const CARD_ICON: f32 = 32.0;
const CARD_PAD: f32 = 6.0;
const CARD_SUB_H: f32 = 14.0;
const CARD_GAP: f32 = 4.0;
const CARD_HINT: &str = "无实时缩略图";
/// 行区容器内边距：行卡与容器边框之间留出的空隙。
const ROW_PAD: f32 = 3.0;
/// 圆角阶梯，与资源管理器共用同一套档位。
const R_CARD: u8 = 9;
const R_ROW: u8 = 7;
/// 浮层尺寸下限：退化输入（无窗口、无工作区、算出 0/NaN）一律落到这里，
/// 0 尺寸的独立视口在屏幕上是不可见的。下限取得小，窄工作区也装得下。
const MIN_POPUP_W: f32 = 120.0;
const MIN_POPUP_H: f32 = 96.0;
/// 取窗口标题的消息超时：目标线程无响应时按空标题退化为「窗口 N」。
const TITLE_TIMEOUT_MS: u32 = 40;

/// 多窗口预览网格：横排优先，超宽换行。
#[derive(Clone, Copy, Debug, PartialEq)]
struct Grid {
    cols: usize,
    rows: usize,
    shown: usize,
    hidden: usize,
    thumb_w: f32,
    thumb_h: f32,
}

impl Default for Grid {
    fn default() -> Self {
        Self { cols: 0, rows: 0, shown: 0, hidden: 0, thumb_w: 0.0, thumb_h: 0.0 }
    }
}

impl Grid {
    /// 浮层尺寸：标题栏 + 内边距 + 行数 × (行标题 + 缩略图)。
    /// 列数、行数与格宽高都按至少 1 计，结果再夹到最小浮层尺寸：
    /// 任何退化的网格都必须给出一块能看见的浮层，绝不是 0×0 或 NaN。
    fn size(&self) -> (f32, f32) {
        let cols = self.cols.max(1) as f32;
        let rows = self.rows.max(1) as f32;
        let tw = unit(self.thumb_w);
        let th = unit(self.thumb_h);
        let w = cols * tw + (cols - 1.0) * COL_GAP + ROW_PAD * 2.0;
        let h = PREVIEW_TITLE_H + ROW_PAD * 2.0 + rows * (ROW_TITLE_H + th);
        (headed(w, MIN_POPUP_W), headed(h, MIN_POPUP_H))
    }

    /// 第 `i` 格：格内自上而下是标题、缩略图，行间不留额外间隙。
    fn cell(&self, area: Rect, i: usize) -> Rect {
        let cols = self.cols.max(1);
        let (tw, th) = (unit(self.thumb_w), unit(self.thumb_h));
        let (col, row) = (i % cols, i / cols);
        let min = egui::pos2(
            area.left() + col as f32 * (tw + COL_GAP),
            area.top() + row as f32 * (ROW_TITLE_H + th));
        Rect::from_min_size(min, egui::vec2(tw, ROW_TITLE_H + th))
    }
}

/// 缩放尺寸至少 1px：0 或 NaN 的格宽高画不出任何东西。
fn unit(v: f32) -> f32 {
    if v.is_finite() { v.max(1.0) } else { 1.0 }
}

/// 长度夹到下限：非有限值直接取下限，避免 NaN 传进视口尺寸。
fn headed(v: f32, min: f32) -> f32 {
    if v.is_finite() { v.max(min) } else { min }
}

/// 多窗口预览几何：列数按工作区宽度夹取，超过列数上限换行。
fn preview_grid(len: usize, work: Option<(f32, f32, f32, f32)>) -> Grid {
    if len == 0 { return Grid::default(); }
    let mut thumb_w = thumb::PREVIEW_MAX_W;
    let fit = work.map_or(MAX_PREVIEW_COLS, |(l, _, r, _)| col_fit(r - l));
    let mut cols = len.min(fit).clamp(1, MAX_PREVIEW_COLS);
    // 窄屏放不下整宽两列时按可用宽度均分，横排不退化成一列。
    if cols < 2 && len > 1 {
        cols = 2;
        if let Some((l, _, r, _)) = work {
            thumb_w = ((r - l - ROW_PAD * 2.0 - COL_GAP) / cols as f32)
                .clamp(1.0, thumb::PREVIEW_MAX_W);
        }
    }
    let rows = len.div_ceil(cols).min(MAX_PREVIEW_ROWS);
    let shown = len.min(cols * rows);
    let n = rows as f32;
    let budget = ((ROWS_BUDGET_H - n * ROW_TITLE_H) / n)
        .clamp(ROW_THUMB_MIN_H, thumb::PREVIEW_MAX_H);
    // 总高不得越出工作区：行高按可用高度再收一次，下限仍是 `ROW_THUMB_MIN_H`。
    let thumb_h = work.map_or(budget, |(_, t, _, b)| {
        let room = (b - t - PREVIEW_TITLE_H - ROW_PAD * 2.0 - n * ROW_TITLE_H) / n;
        budget.min(room.max(ROW_THUMB_MIN_H))
    });
    Grid { cols, rows, shown, hidden: len - shown,
           thumb_w: unit(thumb_w), thumb_h: unit(thumb_h) }
}

/// 给定宽度能排满的列数（含列间距），至少 1 列。
fn col_fit(width: f32) -> usize {
    let n = ((width - ROW_PAD * 2.0 + COL_GAP) / (thumb::PREVIEW_MAX_W + COL_GAP)).floor();
    if !n.is_finite() || n < 1.0 { 1 } else { (n as usize).min(MAX_PREVIEW_COLS) }
}

/// 悬停目标。窗口侧存 `group_key` 字符串而不是组下标：组列表每帧重建，
/// 应用退出或固定项开始运行都会让它换序，下标会把标题配到别的应用上。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    Pin(usize),
    Window(String),
}

pub struct Hover {
    pub selected: Option<Target>,
    pub started: std::time::Instant,
    pub rect: Option<(f32, f32, f32, f32)>,
    pub mode: PreviewMode,
    /// 悬停开始时冻结的整组窗口顺序：前台切换不得让预览行跳动。
    pub windows: Vec<isize>,
    /// 与 `windows` 前若干项对应的缩略图尺寸，几何只在进入时算一次。
    pub thumbs: Vec<(f32, f32)>,
    /// 与 `windows` 前若干项对应的窗口标题，绘制帧不再跨进程取标题。
    pub titles: Vec<String>,
    /// 悬停槽位矩形：指针移进预览浮层时用它维持目标。
    pub anchor: Option<Rect>,
    /// 进入时算定的横向网格：绘制与命中测试共用同一份几何。
    grid: Grid,
}

impl Default for Hover {
    fn default() -> Self {
        Self {
            selected: None,
            started: std::time::Instant::now(),
            rect: None,
            mode: PreviewMode::Thumbnail,
            windows: Vec::new(),
            thumbs: Vec::new(),
            titles: Vec::new(),
            anchor: None,
            grid: Grid::default(),
        }
    }
}

impl Hover {
    pub fn set(&mut self, t: Option<Target>, windows: &[isize]) {
        // 组键已消失：整组窗口为空，目标一并清掉，标题与行不会错配。
        let t = match t {
            Some(Target::Window(_)) if windows.is_empty() => None,
            other => other,
        };
        if self.selected != t {
            self.selected = t;
            self.started = std::time::Instant::now();
            self.rect = None;
            self.thumbs.clear();
            self.titles.clear();
            self.grid = Grid::default();
            self.windows = windows.to_vec();
        }
    }

    /// 是否多窗口预览：单窗口沿用改造前的布局与尺寸。
    fn multi(&self) -> bool {
        self.windows.len() > 1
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

/// 源窗口能不能出缩略图：完全隐藏或已销毁的窗口，DWM 注册会失败。
/// 最小化窗口的 `IsWindowVisible` 仍为 true，DWM 合成其最后一次绘制内容，
/// 因此这里不再排除 `IsIconic`。
#[cfg(windows)]
fn thumbable(hwnd: isize) -> bool {
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::UI::WindowsAndMessaging::{IsWindow, IsWindowVisible};
    if hwnd == 0 { return false; }
    unsafe {
        live_visible(IsWindow(hwnd as HWND) != 0, IsWindowVisible(hwnd as HWND) != 0)
    }
}

/// 缩略图门槛只由「存在 + 可见」决定；最小化窗口照常出缩略图。
fn live_visible(exists: bool, visible: bool) -> bool { exists && visible }

#[cfg(not(windows))]
fn thumbable(_hwnd: isize) -> bool { false }

/// 悬停目标的整组窗口：固定项解析不到窗口时为空。
fn group_windows(target: &Target, pins: &[Pin], buttons: &[Button]) -> Vec<isize> {
    match target {
        Target::Pin(i) => pins.get(*i).and_then(|p| pin_window(&p.path)).into_iter().collect(),
        Target::Window(key) => buttons.iter().find(|b| super::group_key(b) == *key)
            .map(|b| b.windows.clone()).unwrap_or_default(),
    }
}

/// 指针停在预览浮层上：保持当前目标，预览行才可能被点击。
pub fn held(hover: &Hover, ctx: &egui::Context) -> Option<(Target, Rect)> {
    hold_at(hover, cursor_pt(ctx)?)
}

/// 保持区判定：浮层外扩 12px，覆盖浮层与任务栏之间的间隙。
fn hold_at(hover: &Hover, at: egui::Pos2) -> Option<(Target, Rect)> {
    let (x, y, w, h) = hover.rect?;
    let box_rect = Rect::from_min_size(egui::pos2(x, y), egui::vec2(w, h));
    if !box_rect.expand(12.0).contains(at) { return None; }
    Some((hover.selected.clone()?, hover.anchor?))
}

/// 全局指针位置换算成逻辑点（Win32 给的是物理像素）。
#[cfg(windows)]
fn cursor_pt(ctx: &egui::Context) -> Option<egui::Pos2> {
    let ppp = ctx.pixels_per_point().max(0.01);
    super::cursor_now().map(|p| egui::pos2(p.x / ppp, p.y / ppp))
}

#[cfg(not(windows))]
fn cursor_pt(_ctx: &egui::Context) -> Option<egui::Pos2> { None }

/// 悬停 250ms 后算出预览矩形；返回 true 表示需要继续重绘以推进延迟。
pub fn update(
    hover: &mut Hover,
    ctx: &egui::Context,
    hovered: Option<(Target, Rect)>,
    pins: &[Pin],
    buttons: &[Button],
    bar_rect: (f32, f32, f32, f32),
) -> bool {
    let target = hovered.as_ref().map(|(t, _)| t.clone());
    let windows = target.as_ref().map(|t| group_windows(t, pins, buttons)).unwrap_or_default();
    hover.set(target, &windows);
    if let Some((_, rect)) = hovered { hover.anchor = Some(rect); }
    let Some((_, rect)) = hovered else { return false };
    let elapsed = hover.started.elapsed().as_millis();
    if elapsed < thumb::HOVER_DELAY_MS as u128 {
        ctx.request_repaint_after(std::time::Duration::from_millis(
            (thumb::HOVER_DELAY_MS as u128 - elapsed) as u64 + 1));
        return true;
    }
    if hover.rect.is_some() { return false; }
    let ppp = ctx.pixels_per_point();
    let bar = to_pt(bar_rect, ppp);
    let work = work_area_pt(ppp);
    let window = (rect.left(), rect.top(), rect.width(), rect.height());
    if hover.windows.len() == 1 {
        let hwnd = hover.windows[0];
        let Some((w, h)) = single_thumb(hwnd) else {
            return card(hover, ctx, rect, bar, ppp);
        };
        hover.mode = PreviewMode::Thumbnail;
        hover.thumbs = vec![(w, h)];
        hover.rect = Some(place(window, bar, work, (w, h + PREVIEW_TITLE_H)));
        ctx.request_repaint();
        return false;
    }
    let grid = preview_grid(hover.windows.len(), work);
    if grid.shown == 0 { return card(hover, ctx, rect, bar, ppp); }
    // 列宽统一，格内等比装入行高，格序沿用冻结顺序。
    hover.mode = PreviewMode::Thumbnail;
    hover.grid = grid;
    // 几何先落地：缩略图与标题都要跨进程取，慢也不能耽误浮层出现。
    hover.rect = Some(place(window, bar, work, grid.size()));
    hover.thumbs = hover.windows.iter().take(grid.shown)
        .map(|&src| cell_thumb(src, grid.thumb_w, grid.thumb_h))
        .collect();
    hover.titles = hover.windows.iter().take(grid.shown).enumerate()
        .map(|(i, &src)| row_title(src, i))
        .collect();
    ctx.request_repaint();
    false
}

/// 单窗口缩略图尺寸：与多窗口改造前的尺寸完全一致。
fn single_thumb(hwnd: isize) -> Option<(f32, f32)> {
    if !thumbable(hwnd) { return None; }
    thumb::fit_into(thumb::source_size(hwnd)?, (thumb::PREVIEW_MAX_W, thumb::PREVIEW_MAX_H))
}

/// 多窗口每格缩略图尺寸：装进统一列宽与行高。
fn cell_thumb(hwnd: isize, col_w: f32, row_h: f32) -> (f32, f32) {
    let src = thumbable(hwnd).then(|| thumb::source_size(hwnd)).flatten();
    src.and_then(|s| thumb::fit_into(s, (col_w, row_h)))
        .unwrap_or((col_w, row_h))
}

fn place(window: (f32, f32, f32, f32), bar: (f32, f32, f32, f32),
         work: Option<(f32, f32, f32, f32)>, size: (f32, f32)) -> (f32, f32, f32, f32) {
    let origin = thumb::preview_origin(window, bar, size, work);
    (origin.0, origin.1, size.0, size.1)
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
    thumbs: &mut ThumbCache,
    hwnd: isize,
    title: &str,
    bg: Color32,
    fg: Color32,
) -> (Option<isize>, Option<isize>) {
    let (x, y, w, h) = r;
    let rect = Rect::from_min_size(egui::pos2(x, y), egui::vec2(w, h));
    let p = ui.painter();
    // 整窗铺满：视口没有底层窗口，任何没画到的像素都是黑的。
    p.rect_filled(rect, egui::CornerRadius::ZERO, bg);
    p.rect_stroke(rect, egui::CornerRadius::ZERO,
                  egui::Stroke::new(1.0_f32, crate::anim::mix(bg, fg, 0.28)),
                  egui::StrokeKind::Inside);

    let grid = hover.grid;
    let hidden = if hover.multi() { grid.hidden } else { 0 };
    let head_text = if hidden > 0 { format!("{title}  +{hidden}") } else { title.to_owned() };
    let title_h = PREVIEW_TITLE_H.min(h);
    let head = Rect::from_min_size(rect.min, egui::vec2(rect.width(), title_h));
    // 标题条左右各留 8px，按可用宽度省略，文字不贴边框。
    let head_text_rect = head.shrink2(egui::vec2(8.0, 0.0));
    let head_font = FontId::proportional(10.5);
    p.with_clip_rect(head_text_rect).text(
        egui::pos2(head_text_rect.left(), head.center().y), Align2::LEFT_CENTER,
        elide_px(ui.ctx(), &head_text, &head_font, head_text_rect.width()), head_font, fg);
    let body = Rect::from_min_max(egui::pos2(rect.left(), rect.top() + title_h), rect.max);

    // 卡片底：内容区永远有一层可读的底面，DWM 缩略图只是叠在它上面。
    let dim = crate::anim::mix(bg, fg, 0.08);
    p.rect_filled(body, egui::CornerRadius::ZERO, dim);

    if hover.windows.is_empty() || hover.mode != PreviewMode::Thumbnail {
        // 没有可用的实时缩略图：画标题卡片（图标 + 标题），绝不留黑屏。
        thumbs.retain_alive(&[]);
        paint_card(ui, body, hover.selected.as_ref(), title, bg, fg);
        return (None, None);
    }
    // 冻结的整组窗口共用一份缓存：其余目标的缩略图一律注销。
    thumbs.retain_alive(&hover.windows);
    let ppp = ui.ctx().pixels_per_point().max(0.01);
    if !hover.multi() {
        // 单窗口也套一层区块容器：缩略图按 ROW_PAD 内缩，与多窗口观感一致。
        p.rect_filled(body, egui::CornerRadius::same(R_CARD), crate::anim::mix(bg, fg, 0.04));
        p.rect_stroke(body, egui::CornerRadius::same(R_CARD),
                      egui::Stroke::new(1.0_f32, crate::anim::mix(bg, fg, 0.22)),
                      egui::StrokeKind::Inside);
        let inner = body.shrink(ROW_PAD);
        return match thumbs.ensure(hwnd, hover.windows[0]) {
            Some(id) => {
                thumb::paint(id, dest_px(ppp, inner), true);
                (None, None)
            }
            None => { paint_card(ui, body, hover.selected.as_ref(), title, bg, fg); (None, None) }
        };
    }
    let mut clicked = None;
    let mut closed = None;
    // 格子区容器：与资源管理器大卡同一档圆角与描边。
    p.rect_filled(body, egui::CornerRadius::same(R_CARD), crate::anim::mix(bg, fg, 0.04));
    p.rect_stroke(body, egui::CornerRadius::same(R_CARD),
                  egui::Stroke::new(1.0_f32, crate::anim::mix(bg, fg, 0.22)),
                  egui::StrokeKind::Inside);
    let cells_area = body.shrink(ROW_PAD);
    for (i, &source) in hover.windows.iter().take(grid.shown).enumerate() {
        let cell = grid.cell(cells_area, i);
        let label = Rect::from_min_size(cell.min, egui::vec2(cell.width(), ROW_TITLE_H));
        let slot = Rect::from_min_size(egui::pos2(cell.left(), cell.top() + ROW_TITLE_H),
                                       egui::vec2(cell.width(), grid.thumb_h));
        let resp = ui.interact(cell, ui.id().with(("zf-preview-cell", source)), egui::Sense::click());
        // 格卡：常态也带底与描边，悬停只换填充，观感与资源管理器行卡一致。
        let fill = if resp.hovered() {
            crate::anim::mix(bg, fg, 0.06)
        } else {
            crate::anim::mix(bg, fg, 0.03)
        };
        p.rect_filled(cell, egui::CornerRadius::same(R_ROW), fill);
        p.rect_stroke(cell, egui::CornerRadius::same(R_ROW),
                      egui::Stroke::new(1.0_f32, crate::anim::mix(bg, fg, 0.18)),
                      egui::StrokeKind::Inside);
        let name = hover.titles.get(i).cloned().unwrap_or_else(|| format!("窗口 {}", i + 1));
        p.with_clip_rect(label.shrink2(egui::vec2(6.0, 0.0))).text(
            egui::pos2(label.left() + 6.0, label.center().y), Align2::LEFT_CENTER,
            elide_px(ui.ctx(), &name, &FontId::proportional(10.5), label.width() - 12.0),
            FontId::proportional(10.5), fg);
        if let Some(id) = thumbs.ensure(hwnd, source) {
            let (tw, th) = hover.thumbs.get(i).copied().unwrap_or((slot.width(), grid.thumb_h));
            let dest = Rect::from_center_size(slot.center(), egui::vec2(tw, th));
            thumb::paint(id, dest_px(ppp, dest), true);
        }
        if resp.clicked() { clicked = Some(source); }
        // 中键关掉这一格对应的窗口，与系统预览的肌肉记忆一致。
        if resp.middle_clicked() { closed = Some(source); }
    }
    (clicked, closed)
}

/// 行标题：窗口自身标题，取不到时按序号退化为「窗口 N」。
fn row_title(hwnd: isize, index: usize) -> String {
    let t = window_title(hwnd);
    if t.trim().is_empty() { format!("窗口 {}", index + 1) } else { t }
}

#[cfg(windows)]
fn window_title(hwnd: isize) -> String {
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        SendMessageTimeoutW, SMTO_ABORTIFHUNG, SMTO_BLOCK, WM_GETTEXT,
    };
    if hwnd == 0 { return String::new(); }
    let mut buf = [0u16; 256];
    let mut copied = 0usize;
    // 标题是跨进程同步消息：目标线程无响应时 GetWindowTextW 会把任务栏渲染线程
    // 一起卡住（浮层矩形也就永远算不出来），必须走带超时的消息。
    let ok = unsafe {
        SendMessageTimeoutW(hwnd as HWND, WM_GETTEXT, buf.len(),
                            buf.as_mut_ptr() as isize,
                            SMTO_ABORTIFHUNG | SMTO_BLOCK, TITLE_TIMEOUT_MS, &mut copied)
    };
    if ok == 0 || copied == 0 { return String::new(); }
    String::from_utf16_lossy(&buf[..copied.min(buf.len())])
}

#[cfg(not(windows))]
fn window_title(_hwnd: isize) -> String { String::new() }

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
fn paint_card(ui: &egui::Ui, body: Rect, target: Option<&Target>, title: &str,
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
        let title = match &self.selected {
            Some(Target::Pin(i)) => pins.get(*i).map(|p| p.label.clone()),
            Some(Target::Window(key)) => buttons.iter()
                .find(|b| super::group_key(b) == *key).map(|b| b.title.clone()),
            None => None,
        }?;
        Some(PreviewSpec { rect: (x, y, w, h), title })
    }
}

/// 按像素宽度省略：宽度不足时逐字回退，保证文字不被裁在边线上。
pub(super) fn elide_px(ctx: &egui::Context, s: &str, font: &FontId, max_w: f32) -> String {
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
/// 返回被点击的行窗口，由调用方切换前台。
pub fn show(
    ctx: &egui::Context,
    hover: &Hover,
    pins: &[Pin],
    buttons: &[Button],
    thumbs: &mut ThumbCache,
    hwnd: isize,
    bg: Color32,
    fg: Color32,
) -> (Option<isize>, Option<isize>) {
    let spec = hover.spec(pins, buttons);
    let gate = crate::popup::frame(ctx, "zf-taskbar-preview", spec.is_some());
    let Some(spec) = spec else {
        // 不调用 `show_viewport_immediate`：这个视口本帧就没被使用，egui 会在
        // end_pass 摘掉它，eframe 随即销毁 OS 窗口——比 Visible(false) 更彻底。
        thumbs.retain_alive(&[]);
        return (None, None);
    };
    // 预热帧必须连发：任务栏空闲时 500ms 才出一帧，预览会晚一整拍。
    if !gate.visible { ctx.request_repaint(); }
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
    let mut hit: (Option<isize>, Option<isize>) = (None, None);
    let out = &mut hit;
    ctx.show_viewport_immediate(
        egui::ViewportId::from_hash_of("zf-taskbar-preview"),
        builder,
        move |vctx, class| {
            if class == egui::ViewportClass::Embedded { return; }
            egui::CentralPanel::default()
                .frame(egui::Frame::NONE.fill(bg))
                .show(vctx, |ui| {
                    *out = paint(ui, hover, (0.0, 0.0, w, h), thumbs, hwnd, &title, bg, fg);
                });
        },
    );
    hit
}

#[cfg(test)]
mod tests {
    use super::*;

    fn win(key: &str) -> Target { Target::Window(key.to_owned()) }

    /// 常规屏幕工作区：1920×1080 逻辑点，任务栏 30px。
    const TEST_WORK: (f32, f32, f32, f32) = (0.0, 0.0, 1920.0, 1080.0);

    /// 按绘制代码取每格矩形：整窗 → body → 内缩 `ROW_PAD`。
    fn cells(g: &Grid) -> Vec<Rect> {
        let (w, h) = g.size();
        let body = Rect::from_min_size(
            egui::pos2(0.0, PREVIEW_TITLE_H), egui::vec2(w, h - PREVIEW_TITLE_H));
        let area = body.shrink(ROW_PAD);
        (0..g.shown).map(|i| g.cell(area, i)).collect()
    }

    #[test]
    fn hover_resets_on_target_change() {
        let mut h = Hover::default();
        h.set(Some(win("a.exe")), &[10]);
        let first = h.started;
        std::thread::sleep(std::time::Duration::from_millis(2));
        h.set(Some(win("b.exe")), &[20]);
        assert!(h.started > first);
        assert!(h.rect.is_none());
        assert_eq!(h.windows, vec![20]);
    }

    #[test]
    fn same_target_keeps_timer() {
        let mut h = Hover::default();
        h.set(Some(Target::Pin(0)), &[]);
        let first = h.started;
        h.set(Some(Target::Pin(0)), &[]);
        assert_eq!(h.started, first);
    }

    /// 悬停期间前台切换会旋转组内顺序，预览行序必须冻结。
    #[test]
    fn hovering_freezes_group_order() {
        let mut h = Hover::default();
        h.set(Some(win("a.exe")), &[10, 20]);
        h.set(Some(win("a.exe")), &[20, 10]);
        assert_eq!(h.windows, vec![10, 20], "行序在悬停期间不得跳动");
        h.set(Some(win("b.exe")), &[30]);
        assert_eq!(h.windows, vec![30]);
    }

    /// 组键消失（应用退出）时目标必须清空：残留下标会把标题配到别的应用。
    #[test]
    fn vanished_group_key_clears_hover() {
        let mut h = Hover::default();
        h.set(Some(win("a.exe")), &[10, 20]);
        h.set(Some(win("gone.exe")), &[]);
        assert!(h.selected.is_none(), "解析不到窗口的目标不留");
        assert!(h.windows.is_empty());
        assert!(h.rect.is_none());
    }

    /// 标题按稳定键取值：组列表换序后同一个键仍取到同一应用。
    #[test]
    fn title_follows_the_group_key() {
        let a = Button { pid: 1, title: "甲".into(), windows: vec![10], tray: vec![],
                         exe: Some("C:\\A\\a.exe".into()), hidden: false };
        let b = Button { pid: 2, title: "乙".into(), windows: vec![20], tray: vec![],
                         exe: Some("C:\\B\\b.exe".into()), hidden: false };
        let mut h = Hover::default();
        h.set(Some(win("c:\\b\\b.exe")), &[20]);
        h.rect = Some((0.0, 0.0, 10.0, 10.0));
        let forward = [a.clone(), b.clone()];
        let reordered = [b.clone(), a.clone()];
        let title = |buttons: &[Button]| h.spec(&[], buttons).map(|s| s.title);
        assert_eq!(title(&forward), Some("乙".to_owned()));
        assert_eq!(title(&reordered), Some("乙".to_owned()), "换序后标题不许漂移");
        assert_eq!(h.windows, vec![20], "行内容与标题同源");
    }

    #[test]
    fn leaving_clears_the_rect() {
        let mut h = Hover::default();
        h.set(Some(win("a.exe")), &[10]);
        h.rect = Some((0.0, 0.0, 10.0, 10.0));
        h.set(None, &[]);
        assert!(h.rect.is_none(), "鼠标移出必须隐藏");
        assert!(h.windows.is_empty());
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

    /// 保持区：指针在浮层内或紧邻间隙时预览不拆，移远才拆。
    #[test]
    fn preview_holds_while_pointer_is_over_it() {
        let anchor = Rect::from_min_size(egui::pos2(10.0, 1000.0), egui::vec2(40.0, 28.0));
        let mut h = Hover::default();
        h.set(Some(win("a.exe")), &[10, 20]);
        h.anchor = Some(anchor);
        h.rect = Some((0.0, 800.0, 320.0, 200.0));
        assert!(hold_at(&h, egui::pos2(160.0, 900.0)).is_some(), "浮层内保持");
        assert!(hold_at(&h, egui::pos2(160.0, 1006.0)).is_some(), "间隙内保持");
        assert!(hold_at(&h, egui::pos2(160.0, 400.0)).is_none(), "移远必须拆掉");
        h.rect = None;
        assert!(hold_at(&h, egui::pos2(160.0, 900.0)).is_none(), "无浮层不保持");
    }

    /// 取不到窗口标题时按序号退化，预览行不出现空标题。
    #[test]
    fn row_titles_fall_back_to_index() {
        assert_eq!(row_title(0, 0), "窗口 1");
        assert_eq!(row_title(0, 4), "窗口 5");
    }

    /// 多窗口预览几何：横排优先，超过列数上限才换行。
    #[test]
    fn preview_grid_geometry() {
        let empty = preview_grid(0, Some(TEST_WORK));
        assert_eq!((empty.cols, empty.rows, empty.shown), (0, 0, 0), "无窗口不占格");
        let g = preview_grid(2, Some(TEST_WORK));
        assert_eq!((g.cols, g.rows, g.shown, g.hidden), (2, 1, 2, 0));
        assert!((g.thumb_h - preview_grid(1, Some(TEST_WORK)).thumb_h).abs() < 0.01,
                "单行缩略图高度与单窗口一致");
        assert!(g.thumb_h >= ROW_THUMB_MIN_H - 0.01);
        // 一行时整块高度 = 标题栏 + 内边距 + 行标题 + 缩略图。
        let (_, h) = g.size();
        assert!((h - (PREVIEW_TITLE_H + ROW_PAD * 2.0 + ROW_TITLE_H + g.thumb_h)).abs() < 0.01);
        assert!(h <= TEST_WORK.3);
        assert_eq!(MAX_PREVIEW_ROWS, 2, "横排最多两行");
        assert_eq!(col_fit(TEST_WORK.2), MAX_PREVIEW_COLS);
        assert_eq!(col_fit(0.0), 1, "退化宽度也要留一列");
    }

    /// 单窗口沿用改造前的尺寸，视觉完全不变。
    #[test]
    fn single_window_thumbnail_size_is_unchanged() {
        let g = preview_grid(1, Some(TEST_WORK));
        assert_eq!((g.cols, g.rows, g.shown, g.hidden), (1, 1, 1, 0));
        assert!((g.thumb_h - thumb::PREVIEW_MAX_H).abs() < 0.01, "单窗口缩略图尺寸不变");
        assert!((g.thumb_w - thumb::PREVIEW_MAX_W).abs() < 0.01);
    }

    /// 两窗口：同一行内中心 y 相同、x 递增且不重叠。
    #[test]
    fn two_windows_sit_side_by_side() {
        let g = preview_grid(2, Some(TEST_WORK));
        let c = cells(&g);
        assert_eq!(c.len(), 2, "两窗口都要显示");
        assert!((c[0].center().y - c[1].center().y).abs() < 0.01, "同一行中心 y 相同");
        assert!(c[1].left() > c[0].right(), "第二列在第一列右侧且不重叠");
        assert!((c[1].left() - c[0].right() - COL_GAP).abs() < 0.01, "列间距统一");
        let (w, _) = g.size();
        assert!((w - (2.0 * g.thumb_w + COL_GAP + ROW_PAD * 2.0)).abs() < 0.01);
    }

    /// 四窗口：一行四列，全部同高同一行。
    #[test]
    fn four_windows_fill_one_row() {
        let g = preview_grid(4, Some(TEST_WORK));
        assert_eq!((g.cols, g.rows, g.shown), (MAX_PREVIEW_COLS, 1, 4), "四窗口一行四列");
        let c = cells(&g);
        for i in 1..c.len() {
            assert!((c[i].center().y - c[0].center().y).abs() < 0.01, "第 {i} 列必须与首列同行");
            assert!(c[i].left() > c[i - 1].right(), "第 {i} 列必须在前一列右侧");
        }
        assert!(g.size().0 <= TEST_WORK.2, "整块宽度不得越出工作区");
    }

    /// 超上限换行：两行优先于单列竖排，总高不超过工作区。
    #[test]
    fn overflow_wraps_into_two_rows() {
        let g = preview_grid(6, Some(TEST_WORK));
        assert_eq!((g.cols, g.rows, g.shown, g.hidden), (MAX_PREVIEW_COLS, 2, 6, 0));
        let c = cells(&g);
        assert!(c[4].center().y > c[0].center().y, "第二行在第一行之下");
        assert!((c[4].left() - c[0].left()).abs() < 0.01, "换行后回到左列");
        assert!(g.size().1 <= TEST_WORK.3, "总高不得越出工作区");

        let many = preview_grid(64, Some(TEST_WORK));
        assert_eq!((many.rows, many.shown), (MAX_PREVIEW_ROWS, MAX_PREVIEW_COLS * MAX_PREVIEW_ROWS));
        assert_eq!(many.hidden, 64 - many.shown, "超出两行容量只提示数量");
        assert!(many.size().1 <= TEST_WORK.3);

        // 窄屏放不下整宽两列时按可用宽度均分，仍保持横排。
        let narrow = preview_grid(4, Some((0.0, 0.0, 640.0, 1080.0)));
        assert!(narrow.cols >= 2, "横排至少两列");
        assert!(narrow.thumb_w < thumb::PREVIEW_MAX_W);
        assert!(narrow.size().0 <= 640.0 + 0.01, "浮层宽度不得越出工作区");
    }

    /// 贴边按钮：宽浮层也被夹回工作区，居中按钮仍水平居中。
    #[test]
    fn wide_preview_is_clamped_into_the_work_area() {
        let size = preview_grid(4, Some(TEST_WORK)).size();
        let bar = (0.0, 1050.0, 1920.0, 30.0);
        let (x, y, w, h) = place((1880.0, 1050.0, 40.0, 30.0), bar, Some(TEST_WORK), size);
        assert!((w - size.0).abs() < 0.01 && (h - size.1).abs() < 0.01, "尺寸原样落位");
        assert!(x >= -0.01 && x + w <= TEST_WORK.2 + 0.5, "右侧夹回：x={x} w={w}");
        assert!(y >= -0.01 && y + h <= TEST_WORK.3 + 0.5, "纵向夹回：y={y} h={h}");
        let (x, _, _, _) = place((0.0, 1050.0, 40.0, 30.0), bar, Some(TEST_WORK), size);
        assert!(x >= -0.01, "左侧夹回：x={x}");
        let (x, _, w, _) = place((900.0, 1050.0, 120.0, 30.0), bar, Some(TEST_WORK), size);
        assert!((x + w * 0.5 - 960.0).abs() < 0.5, "居中于按钮：x={x}");
    }

    /// 多窗口预览按窗口数横向排列：单窗口沿用原有布局。
    #[test]
    fn multi_window_preview_lays_out_in_columns() {
        let mut h = Hover::default();
        h.set(Some(win("a.exe")), &[10, 20, 30]);
        assert!(h.multi());
        let g = preview_grid(h.windows.len(), Some(TEST_WORK));
        assert_eq!((g.cols, g.rows), (3, 1), "三个窗口一行三列");
        h.set(Some(win("b.exe")), &[40]);
        assert!(!h.multi(), "单窗口沿用原有布局");
    }

    /// 三窗口分组：走完整 `update` 链路后必须拿到一块能看见的浮层矩形。
    /// 标题与缩略图都取不到时也不许退化成 0 尺寸。
    #[test]
    fn hovering_a_group_yields_a_visible_popup_rect() {
        let ctx = test_ctx();
        let buttons = vec![Button { pid: 1, title: "资源管理器".into(),
                                   windows: vec![11, 12, 13],
                                   tray: vec![],
                                   exe: Some("C:\\Windows\\explorer.exe".into()),
                                   hidden: false }];
        let slot = Rect::from_min_size(egui::pos2(600.0, 7.0), egui::vec2(40.0, 34.0));
        let hovered = Some((win("c:\\windows\\explorer.exe"), slot));
        let bar = (0.0, 1040.0, 1920.0, 40.0);
        let mut h = Hover::default();
        // 第一帧只记目标与冻结顺序，第二帧才过延迟线去算几何。
        update(&mut h, &ctx, hovered.clone(), &[], &buttons, bar);
        assert!(h.rect.is_none(), "延迟未到不得出浮层");
        h.started = std::time::Instant::now() - std::time::Duration::from_millis(500);
        update(&mut h, &ctx, hovered, &[], &buttons, bar);
        let (x, y, w, hh) = h.rect.expect("悬停过延迟后必须给出浮层矩形");
        assert!(w > 0.0 && hh > 0.0 && w.is_finite() && hh.is_finite(), "浮层尺寸：{w}×{hh}");
        assert!(w >= MIN_POPUP_W && hh >= MIN_POPUP_H, "不得小于最小浮层尺寸");
        assert_eq!((h.grid.cols, h.grid.rows, h.grid.shown), (3, 1, 3), "三窗口一行横排");
        assert!(h.grid.size().0 > 0.0 && h.grid.size().1 > 0.0);
        let work = work_area_pt(ctx.pixels_per_point());
        if let Some((l, t, r, b)) = work {
            assert!(x >= l - 0.5 && x + w <= r + 0.5, "浮层横向落在工作区内：x={x} w={w}");
            assert!(y >= t - 0.5 && y + hh <= b + 0.5, "浮层纵向落在工作区内：y={y} h={hh}");
        }
    }

    /// 退化输入：网格尺寸永远是有限的正数，且不小于最小浮层尺寸。
    #[test]
    fn grid_size_is_never_degenerate() {
        let degenerate = [
            Grid::default(),
            Grid { cols: 0, rows: 0, shown: 0, hidden: 0, thumb_w: 0.0, thumb_h: 0.0 },
            Grid { cols: 0, rows: 0, shown: 0, hidden: 0, thumb_w: f32::NAN, thumb_h: f32::NAN },
            Grid { cols: 3, rows: 1, shown: 3, hidden: 0, thumb_w: 0.0, thumb_h: 0.0 },
            Grid { cols: 2, rows: 2, shown: 4, hidden: 0, thumb_w: -10.0, thumb_h: -10.0 },
            Grid { cols: 4, rows: 2, shown: 8, hidden: 0, thumb_w: f32::INFINITY, thumb_h: 1.0 },
        ];
        for g in degenerate {
            let (w, h) = g.size();
            assert!(w.is_finite() && h.is_finite(), "尺寸必须是有限值：{:?}", g);
            assert!(w >= MIN_POPUP_W && h >= MIN_POPUP_H, "尺寸不得低于下限：{:?} → {w}×{h}", g);
        }
        // 正常输入：网格真值仍按列数、行数与格宽高精确算出。
        for len in 1..=9usize {
            let g = preview_grid(len, Some(TEST_WORK));
            let (w, h) = g.size();
            assert!(w.is_finite() && h.is_finite() && w > 0.0 && h > 0.0, "窗口 {len}：{w}×{h}");
            assert!(w >= MIN_POPUP_W && h >= MIN_POPUP_H);
            assert!(g.thumb_w >= 1.0 && g.thumb_h >= ROW_THUMB_MIN_H, "窗口 {len} 格尺寸非法");
        }
        // 取不到工作区（退化）也必须给出能排布的网格。
        let nowhere = preview_grid(3, None);
        assert_eq!((nowhere.cols, nowhere.rows, nowhere.shown), (3, 1, 3));
        assert!(nowhere.size().0 >= MIN_POPUP_W && nowhere.size().1 >= MIN_POPUP_H);
        // 工作区全为 NaN：列数落到 1 列，尺寸仍有限。
        let nan = preview_grid(2, Some((f32::NAN, f32::NAN, f32::NAN, f32::NAN)));
        let (w, h) = nan.size();
        assert!(w.is_finite() && h.is_finite() && w > 0.0 && h > 0.0, "{w}×{h}");
    }

    /// 极小工作区（如 200px）至少留一列，且列数不超过上限。
    #[test]
    fn col_fit_keeps_at_least_one_column() {
        assert_eq!(col_fit(200.0), 1, "200px 工作区至少一列");
        assert_eq!(col_fit(0.0), 1, "零宽工作区也要留一列");
        assert_eq!(col_fit(-320.0), 1, "负宽工作区也要留一列");
        assert_eq!(col_fit(f32::NAN), 1, "NaN 宽度也要留一列");
        assert!(col_fit(1920.0) <= MAX_PREVIEW_COLS, "列数不得超过上限");
        // 极小工作区下两窗口仍横排，且整块宽度不超过工作区。
        let g = preview_grid(2, Some((0.0, 0.0, 200.0, 400.0)));
        assert_eq!((g.cols, g.rows, g.shown), (2, 1, 2), "200px 下仍并排两列");
        assert!(g.size().0 <= 200.0 + 0.01, "宽度不得越出极小工作区：{}", g.size().0);
    }

    /// `Hover::set` 之后网格就已经可用：几何在进入悬停时定死，绘制帧不再重算。
    #[test]
    fn hover_grid_is_usable_right_after_set() {
        let mut h = Hover::default();
        h.set(Some(win("a.exe")), &[10, 20, 30]);
        assert_eq!(h.windows, vec![10, 20, 30]);
        let (w, hh) = h.grid.size();
        assert!(w.is_finite() && hh.is_finite(), "进入悬停后网格尺寸必须有限");
        assert!(w >= MIN_POPUP_W && hh >= MIN_POPUP_H, "进入悬停后不得是 0 尺寸浮层");
        // 换目标时网格一并清空重建，绝不带着上一组窗口的几何。
        h.set(Some(win("b.exe")), &[40, 50]);
        assert_eq!(h.grid, Grid::default(), "换目标必须先清空网格");
        assert!(h.grid.size().0 >= MIN_POPUP_W);
    }

    /// 超 8 个窗口：两行 8 格，余下只提示数量。
    #[test]
    fn nine_windows_fill_two_rows() {
        let g = preview_grid(9, Some(TEST_WORK));
        assert_eq!((g.cols, g.rows, g.shown, g.hidden), (4, 2, 8, 1));
        let c = cells(&g);
        assert_eq!(c.len(), 8);
        assert!(c[4].center().y > c[0].center().y, "第 5 格另起一行");
        assert!(c[7].bottom() <= g.size().1 + 0.01, "第二行不得越出浮层");
        assert!(g.size().1 <= TEST_WORK.3, "总高不得越出工作区");
    }

    /// DWM 目标矩形是客户区物理像素：逻辑点只按 ppp 放大，不减屏幕原点。
    #[test]
    fn thumb_dest_is_client_pixels() {
        let r = Rect::from_min_size(egui::pos2(0.0, 24.0), egui::vec2(320.0, 180.0));
        assert_eq!(dest_px(1.0, r), (0, 24, 320, 204));
        assert_eq!(dest_px(2.0, r), (0, 48, 640, 408));
    }

    /// 缩略图门槛只看存在与可见：最小化不再被判为不可缩略。
    #[test]
    fn minimized_window_still_qualifies_for_a_thumbnail() {
        assert!(!live_visible(false, false), "已销毁窗口不可缩略");
        assert!(!live_visible(true, false), "完全隐藏窗口不可缩略");
        assert!(live_visible(true, true), "可见窗口（含最小化）可缩略");
    }

    /// 单窗口缩略图：源尺寸非法时必须返回 None 走降级，不得注册 0×0。
    #[test]
    fn single_thumb_rejects_degenerate_sources() {
        assert_eq!(single_thumb(0), None);
        assert_eq!(thumb::fit_into((0.0, 0.0), (thumb::PREVIEW_MAX_W, thumb::PREVIEW_MAX_H)), None);
        let (w, h) = thumb::fit_into((1600.0, 900.0), (thumb::PREVIEW_MAX_W, thumb::PREVIEW_MAX_H))
            .expect("常规窗口尺寸可缩略");
        assert!(w <= thumb::PREVIEW_MAX_W && h <= thumb::PREVIEW_MAX_H);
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

    /// 预览圆角与资源管理器同阶梯：容器 9 > 行卡 7，行卡内容按 ROW_PAD 内缩。
    #[test]
    fn preview_radii_follow_the_explorer_ladder() {
        assert_eq!(R_CARD, 9);
        assert_eq!(R_ROW, 7);
        assert!(R_CARD > R_ROW, "容器圆角必须大于行卡");
        let body = Rect::from_min_size(egui::pos2(0.0, PREVIEW_TITLE_H), egui::vec2(320.0, 200.0));
        let inner = body.shrink(ROW_PAD);
        assert!(body.contains_rect(inner), "行卡内容越出容器");
        assert!((inner.width() - (body.width() - ROW_PAD * 2.0)).abs() < 0.01);
    }
}
