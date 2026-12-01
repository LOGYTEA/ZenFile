//! DWM 悬停预览：延迟、几何、降级与绘制。

use egui::{Align2, Color32, FontId, Rect};

use super::layout::Density;
use super::pinned::Pin;
use crate::shellmode::thumb::{self, PreviewMode, ThumbCache};
use crate::shellmode::winlist::Button;

pub const PREVIEW_TITLE_H: f32 = 24.0;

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

#[cfg(windows)]
fn to_client(hwnd: isize, r: Rect) -> (i32, i32, i32, i32) {
    use windows_sys::Win32::Foundation::{HWND, POINT};
    use windows_sys::Win32::Graphics::Gdi::ClientToScreen;
    let mut origin = POINT { x: 0, y: 0 };
    unsafe { ClientToScreen(hwnd as HWND, &mut origin); }
    let (ox, oy) = (origin.x as f32, origin.y as f32);
    ((r.left() - ox) as i32, (r.top() - oy) as i32,
     (r.right() - ox) as i32, (r.bottom() - oy) as i32)
}

#[cfg(not(windows))]
fn to_client(_hwnd: isize, r: Rect) -> (i32, i32, i32, i32) {
    (r.left() as i32, r.top() as i32, r.right() as i32, r.bottom() as i32)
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
    let hwnd = match target {
        Target::Pin(i) => {
            let Some(pin) = pins.get(i) else { return false };
            let Some(h) = pin_window(&pin.path) else { return false };
            h
        }
        Target::Window(i) => {
            let Some(btn) = buttons.get(i) else { return false };
            let Some(&h) = btn.windows.first() else { return false };
            h
        }
    };
    let Some(src) = thumb::source_size(hwnd) else {
        hover.mode = hover.mode.degrade();
        return false;
    };
    let Some((w, h)) = thumb::fit_into(src, (thumb::PREVIEW_MAX_W, thumb::PREVIEW_MAX_H)) else {
        hover.mode = hover.mode.degrade();
        return false;
    };
    let box_h = h + PREVIEW_TITLE_H;
    let origin = thumb::preview_origin(
        (rect.left(), rect.top(), rect.width(), rect.height()), bar_rect, (w, box_h), work_area());
    hover.rect = Some((origin.0, origin.1, w, box_h));
    ctx.request_repaint();
    false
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
    d: Density,
) {
    let (x, y, w, h) = r;
    let rect = Rect::from_min_size(egui::pos2(x, y), egui::vec2(w, h));
    let p = ui.painter();
    p.rect_filled(rect, egui::CornerRadius::same(8), bg);
    p.rect_stroke(rect, egui::CornerRadius::same(8),
        egui::Stroke::new(1.0_f32, Color32::from_white_alpha(40)), egui::StrokeKind::Inside);
    let title_h = PREVIEW_TITLE_H.min(h);
    p.text(egui::pos2(rect.left() + 8.0, rect.top() + title_h / 2.0),
        Align2::LEFT_CENTER, elide(title, 26), FontId::proportional(10.5), fg);
    let thumb_rect = Rect::from_min_max(
        egui::pos2(rect.left(), rect.top() + title_h), rect.max);
    let source = match hover.selected {
        Some(Target::Pin(i)) => pins.get(i).and_then(|pin| pin_window(&pin.path)),
        Some(Target::Window(i)) => buttons.get(i).and_then(|b| b.windows.first().copied()),
        None => None,
    };
    let Some(source) = source else { return };
    match hover.mode {
        PreviewMode::Thumbnail => {
            let Some(id) = thumbs.ensure(hwnd, source) else { return };
            let dest = to_client(hwnd, thumb_rect);
            thumb::paint(id, dest, true);
        }
        PreviewMode::IconAndTitle | PreviewMode::TitleOnly => {
            p.text(thumb_rect.center(), Align2::CENTER_CENTER, "预览不可用",
                FontId::proportional(10.0), Color32::from_rgba_unmultiplied(fg.r(), fg.g(), fg.b(), 110));
        }
    }
    let _ = d;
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
    fn elides_long_titles() {
        assert!(elide(&"长".repeat(30), 10).ends_with('…'));
    }
}
