//! 标题栏、步骤条、圆角渐变条、图标与磁盘信息。

use egui::{Color32, CornerRadius, FontFamily, Id, Painter, Pos2, Rect, Sense,
           Stroke, StrokeKind, Ui, ViewportCommand};

use super::{dim, mix, smooth, txt, STEP_TITLES};
use crate::theme::Pal;
use crate::Setup;

/// 顶部 3px 渐变条：左强调色 → 右次强调色。
pub(super) fn ribbon(p: &Painter, t: &Pal, r: Rect) {
    let mut m = egui::Mesh::default();
    m.colored_vertex(r.left_top(), t.accent);
    m.colored_vertex(r.right_top(), t.accent2);
    m.colored_vertex(r.right_bottom(), t.accent2);
    m.colored_vertex(r.left_bottom(), t.accent);
    m.add_triangle(0, 1, 2);
    m.add_triangle(0, 2, 3);
    p.add(egui::Shape::mesh(m));
}

pub(super) fn titlebar(app: &Setup, ui: &Ui, t: &Pal, r: Rect) {
    let ctx = ui.ctx().clone();
    let p = ui.painter().clone();
    p.rect_filled(r, CornerRadius::ZERO, t.surface);

    let ic = Rect::from_min_size(
        Pos2::new(r.left() + 16.0, r.center().y - 10.0), egui::vec2(20.0, 20.0));
    if let Some(tex) = &app.icon {
        p.image(tex.id(), ic, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                Color32::WHITE);
    }
    let name = txt(&p, Pos2::new(ic.right() + 8.0, r.center().y - 9.0),
                   crate::identity::PRODUCT, 12.5, t.text);
    let sep = name.right() + 12.0;
    p.line_segment([Pos2::new(sep, r.center().y - 6.0),
                    Pos2::new(sep, r.center().y + 6.0)],
                   Stroke::new(1.0_f32, t.border_strong));
    txt(&p, Pos2::new(sep + 12.0, r.center().y - 8.0), "安装程序", 10.5, t.text_faint);

    let bw = 28.0;
    let close_r = Rect::from_min_size(
        Pos2::new(r.right() - 14.0 - bw, r.center().y - bw * 0.5),
        egui::vec2(bw, bw));
    let min_r = close_r.translate(egui::vec2(-(bw + 4.0), 0.0));
    let chip = Rect::from_min_size(
        Pos2::new(min_r.left() - 10.0 - 48.0, r.center().y - 9.0),
        egui::vec2(48.0, 18.0));
    p.rect_filled(chip, CornerRadius::same(9), t.accent_soft);
    let vt = p.layout_no_wrap(format!("v{}", crate::VERSION),
        egui::FontId::new(9.0, FontFamily::Proportional), t.accent);
    p.galley(chip.center() - vt.size() * 0.5, vt, t.accent);

    let drag_r = Rect::from_min_max(
        Pos2::new(r.left(), r.top()), Pos2::new(chip.left() - 8.0, r.bottom()));
    let drag = ui.interact(drag_r, Id::new("zf-setup-drag"), Sense::click_and_drag());
    if drag.dragged() { ui.ctx().send_viewport_cmd(ViewportCommand::StartDrag); }

    let min = ui.interact(min_r, Id::new("zf-setup-min"), Sense::click());
    let mh = smooth(&ctx, Id::new("zf-setup-min-h"),
                    if min.hovered() { 1.0 } else { 0.0 }, 20.0);
    p.rect_filled(min_r, CornerRadius::same(7),
                  mix(Color32::TRANSPARENT, t.hover, mh));
    p.line_segment([Pos2::new(min_r.center().x - 4.5, min_r.center().y),
                    Pos2::new(min_r.center().x + 4.5, min_r.center().y)],
                   Stroke::new(1.3_f32, t.text_sub));
    if min.clicked() { ui.ctx().send_viewport_cmd(ViewportCommand::Minimized(true)); }

    let busy = app.step == 3 && !app.installed;
    let close = ui.interact(close_r, Id::new("zf-setup-close"), Sense::click());
    let ch = smooth(&ctx, Id::new("zf-setup-close-h"),
                    if close.hovered() && !busy { 1.0 } else { 0.0 }, 20.0);
    p.rect_filled(close_r, CornerRadius::same(7),
                  mix(Color32::TRANSPARENT, mix(t.surface2, t.danger, 0.22), ch));
    let c = close_r.center();
    let cc = mix(t.text_sub, t.danger, ch);
    p.line_segment([Pos2::new(c.x - 4.2, c.y - 4.2),
                    Pos2::new(c.x + 4.2, c.y + 4.2)], Stroke::new(1.3_f32, cc));
    p.line_segment([Pos2::new(c.x + 4.2, c.y - 4.2),
                    Pos2::new(c.x - 4.2, c.y + 4.2)], Stroke::new(1.3_f32, cc));
    if !busy && close.clicked() { ui.ctx().send_viewport_cmd(ViewportCommand::Close); }
}

/// 5 步步骤条：已完成节点打勾，当前节点实心，连接线随进度生长。
pub(super) fn stepper(app: &Setup, p: &Painter, t: &Pal, r: Rect, now: f64) {
    p.rect_filled(r, CornerRadius::ZERO, t.surface2);
    p.line_segment([Pos2::new(r.left(), r.top() + 0.5),
                    Pos2::new(r.right(), r.top() + 0.5)],
                   Stroke::new(1.0_f32, t.border));
    p.line_segment([Pos2::new(r.left(), r.bottom() - 0.5),
                    Pos2::new(r.right(), r.bottom() - 0.5)],
                   Stroke::new(1.0_f32, t.border));

    let n = STEP_TITLES.len();
    let pad_x = 112.0;
    let gap = (r.width() - pad_x * 2.0) / (n - 1) as f32;
    let cy = r.top() + 17.0;
    let rad = 10.5;
    let from = app.step_from.min(n - 1) as f32;
    let to = app.step.min(n - 1) as f32;
    let k = super::ease_out(super::clamp01((now - app.switched_at) as f32 / 0.40));
    let pos = from + (to - from) * k;

    for i in 0..n - 1 {
        let x0 = r.left() + pad_x + gap * i as f32;
        let a = Pos2::new(x0 + rad + 6.0, cy);
        let b = Pos2::new(x0 + gap - rad - 6.0, cy);
        p.line_segment([a, b], Stroke::new(1.5_f32, t.border_strong));
        let done = (pos - i as f32).clamp(0.0, 1.0);
        if done > 0.01 {
            let xe = a.x + (b.x - a.x) * done;
            p.line_segment([a, Pos2::new(xe, cy)], Stroke::new(1.5_f32, t.accent));
        }
    }
    for (i, title) in STEP_TITLES.iter().enumerate() {
        let cx = r.left() + pad_x + gap * i as f32;
        let c = Pos2::new(cx, cy);
        let done = ((pos - i as f32) + 0.02).clamp(0.0, 1.0);
        let active = (i as f32 - pos).abs() < 0.6;
        if done > 0.5 {
            p.circle_filled(c, rad, t.accent);
            super::widgets::draw_glyph(p,
                Rect::from_center_size(c, egui::vec2(11.0, 11.0)),
                super::widgets::Glyph::Check, Color32::WHITE);
        } else {
            p.circle_filled(c, rad, if active { t.surface } else { t.surface2 });
            p.circle_stroke(c, rad, Stroke::new(
                1.4_f32, if active { t.accent } else { t.border_strong }));
            let num = p.layout_no_wrap((i + 1).to_string(),
                egui::FontId::new(9.5, FontFamily::Proportional),
                if active { t.accent } else { t.text_faint });
            p.galley(c - num.size() * 0.5, num,
                     if active { t.accent } else { t.text_faint });
        }
        let tc = if done > 0.5 || active { t.text } else { t.text_faint };
        let g = p.layout_no_wrap((*title).to_owned(),
            egui::FontId::new(10.0, FontFamily::Proportional), tc);
        p.galley(Pos2::new(cx - g.size().x * 0.5, cy + rad + 5.0), g, tc);
    }
}

pub(super) fn load_icon(ctx: &egui::Context) -> Option<egui::TextureHandle> {
    let b: &'static [u8] = crate::setup_icon_bytes();
    if b.len() < 8 { return None; }
    let w = u32::from_le_bytes(b[0..4].try_into().ok()?) as usize;
    let h = u32::from_le_bytes(b[4..8].try_into().ok()?) as usize;
    let need = w.saturating_mul(h).saturating_mul(4);
    if b.len() < 8 + need { return None; }
    let img = egui::ColorImage::from_rgba_unmultiplied([w, h], &b[8..8 + need]);
    Some(ctx.load_texture("zenfile-setup-icon", img,
                          egui::TextureOptions::LINEAR))
}

/// 目标位置所在磁盘的 (可用, 总容量)，字节。
fn disk_space_of(target: &str) -> Option<(u64, u64)> {
    #[cfg(windows)]
    {
        let mut p = std::path::PathBuf::from(target);
        while !p.exists() { if !p.pop() { return None; } }
        crate::win::disk_space(&p)
    }
    #[cfg(not(windows))]
    { let _ = target; Some((64 << 30, 256 << 30)) }
}

pub(super) fn refresh_disk(app: &mut Setup) {
    match disk_space_of(&app.target) {
        Some((free, total)) => {
            app.free_space = Some(free);
            app.disk_total = Some(total);
        }
        None => {
            app.free_space = None;
            app.disk_total = None;
        }
    }
}

pub(super) fn short_path(path: &str) -> String {
    let home = std::env::var("USERPROFILE").unwrap_or_default();
    if !home.is_empty()
        && path.to_ascii_lowercase().starts_with(&home.to_ascii_lowercase())
    {
        return format!("~{}", &path[home.len()..]);
    }
    path.to_owned()
}

/// 收尾用：把 `dim`/`StrokeKind` 保留给后续页面，避免未使用告警。
#[allow(dead_code)]
pub(super) fn dashed(p: &Painter, r: Rect, col: Color32) {
    p.rect_stroke(r, CornerRadius::same(6),
                  Stroke::new(1.0_f32, dim(col, 0.5)), StrokeKind::Inside);
}
