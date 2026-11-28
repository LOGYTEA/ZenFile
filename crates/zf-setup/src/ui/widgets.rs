//! 按钮、勾选框、开关、小徽标。

use egui::{Color32, CornerRadius, Id, Painter, Pos2, Rect, Sense, Stroke,
           StrokeKind, Ui};

use super::{dim, galley_w, mix, smooth};
use crate::theme::Pal;

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Glyph { ArrowLeft, ArrowRight, Check, Folder }

pub(super) fn draw_glyph(p: &Painter, r: Rect, g: Glyph, col: Color32) {
    let c = r.center();
    let s = r.height().min(r.width()) * 0.5;
    let st = Stroke::new(1.7_f32, col);
    match g {
        Glyph::ArrowLeft | Glyph::ArrowRight => {
            let d = if matches!(g, Glyph::ArrowLeft) { -1.0 } else { 1.0 };
            let tip = Pos2::new(c.x + d * s * 0.55, c.y);
            p.line_segment([Pos2::new(c.x - d * s * 0.45, c.y), tip], st);
            p.line_segment([tip, Pos2::new(tip.x - d * s * 0.42, c.y - s * 0.42)], st);
            p.line_segment([tip, Pos2::new(tip.x - d * s * 0.42, c.y + s * 0.42)], st);
        }
        Glyph::Check => {
            p.line_segment([c + egui::vec2(-s * 0.50, 0.0),
                            c + egui::vec2(-s * 0.12, s * 0.40)], st);
            p.line_segment([c + egui::vec2(-s * 0.12, s * 0.40),
                            c + egui::vec2(s * 0.52, -s * 0.42)], st);
        }
        Glyph::Folder => {
            let b = r.shrink(s * 0.12);
            let tab = Rect::from_min_size(Pos2::new(b.left(), b.top()),
                egui::vec2(b.width() * 0.44, b.height() * 0.30));
            p.rect_stroke(tab, CornerRadius::same(1), st, StrokeKind::Inside);
            let main = Rect::from_min_max(
                Pos2::new(b.left(), b.top() + b.height() * 0.20),
                Pos2::new(b.right(), b.bottom()));
            p.rect_stroke(main, CornerRadius::same(1), st, StrokeKind::Inside);
        }
    }
}

fn content(p: &Painter, r: Rect, g: Option<Glyph>, label: &str,
           col: Color32, size: f32) {
    let gal = p.layout_no_wrap(label.to_owned(),
        egui::FontId::new(size, egui::FontFamily::Proportional), col);
    let gs = if g.is_some() { 13.0 } else { 0.0 };
    let gap = if g.is_some() { 6.0 } else { 0.0 };
    let x = r.center().x - (gs + gap + gal.size().x) * 0.5;
    if let Some(g) = g {
        draw_glyph(p, Rect::from_center_size(
            Pos2::new(x + gs * 0.5, r.center().y), egui::vec2(gs, gs)), g, col);
    }
    p.galley(Pos2::new(x + gs + gap, r.center().y - gal.size().y * 0.5), gal, col);
}

fn width_of(ui: &Ui, label: &str, g: Option<Glyph>, min: f32) -> f32 {
    (galley_w(ui.ctx(), label, 12.0) + 22.0
        + if g.is_some() { 19.0 } else { 0.0 }).max(min)
}

pub(super) fn primary_btn(ui: &mut Ui, t: &Pal, g: Option<Glyph>, label: &str,
                          enabled: bool) -> bool {
    let w = width_of(ui, label, g, 104.0);
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(w, 34.0),
        if enabled { Sense::click() } else { Sense::hover() });
    let key = Id::new(("zf-pri", label));
    let hov = smooth(ui.ctx(), key.with(0),
                     if resp.hovered() && enabled { 1.0 } else { 0.0 }, 20.0);
    let press = smooth(ui.ctx(), key.with(1),
                       if resp.is_pointer_button_down_on() { 1.0 } else { 0.0 }, 30.0);
    let r = rect.shrink2(egui::vec2(0.0, press));
    let p = ui.painter();
    let base = if enabled { t.accent } else { mix(t.surface2, t.border_strong, 0.55) };
    let fill = mix(base, mix(base, Color32::WHITE, 0.16), hov);
    p.rect_filled(r.translate(egui::vec2(0.0, 1.5)), CornerRadius::same(7),
                  Color32::from_black_alpha(38));
    p.rect_filled(r, CornerRadius::same(7), fill);
    content(p, r, g, label,
            if enabled { Color32::WHITE } else { t.text_faint }, 12.0);
    resp.clicked() && enabled
}

pub(super) fn ghost_btn(ui: &mut Ui, t: &Pal, g: Option<Glyph>, label: &str) -> bool {
    let w = width_of(ui, label, g, 92.0);
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(w, 34.0), Sense::click());
    let hov = smooth(ui.ctx(), Id::new(("zf-ghost", label)),
                     if resp.hovered() { 1.0 } else { 0.0 }, 20.0);
    let p = ui.painter();
    p.rect_filled(rect, CornerRadius::same(7),
                  mix(Color32::TRANSPARENT, t.hover, hov));
    p.rect_stroke(rect, CornerRadius::same(7),
                  Stroke::new(1.0_f32, mix(t.border_strong, t.text_sub, hov)),
                  StrokeKind::Inside);
    content(p, rect, g, label, mix(t.text, Color32::WHITE, hov * 0.25), 12.0);
    resp.clicked()
}

/// 方形勾选框（组件卡 / 接管项共用）。
pub(super) fn draw_check(p: &Painter, boxr: Rect, sel: f32, t: &Pal) {
    p.rect_filled(boxr, CornerRadius::same(4), mix(t.surface, t.accent, sel));
    p.rect_stroke(boxr, CornerRadius::same(4),
                  Stroke::new(1.0_f32, mix(t.border_strong, t.accent, sel)),
                  StrokeKind::Inside);
    if sel > 0.02 {
        let c = boxr.center();
        let k = boxr.width() / 16.0;
        p.line_segment([Pos2::new(c.x - 3.4 * k, c.y),
                        Pos2::new(c.x - 0.9 * k, c.y + 2.6 * k)],
                       Stroke::new(1.8_f32, dim(Color32::WHITE, sel)));
        p.line_segment([Pos2::new(c.x - 0.9 * k, c.y + 2.6 * k),
                        Pos2::new(c.x + 3.8 * k, c.y - 3.0 * k)],
                       Stroke::new(1.8_f32, dim(Color32::WHITE, sel)));
    }
}

/// 开关（开始菜单 / 桌面 / 完成后启动）。
pub(super) fn toggle(ui: &mut Ui, t: &Pal, on: &mut bool, label: &str) {
    let w = 24.0 + 8.0 + galley_w(ui.ctx(), label, 10.5);
    let (r, resp) = ui.allocate_exact_size(egui::vec2(w, 20.0), Sense::click());
    let k = smooth(ui.ctx(), Id::new(("zf-tog", label)),
                   if *on { 1.0 } else { 0.0 }, 20.0);
    let p = ui.painter();
    let track = Rect::from_center_size(
        Pos2::new(r.left() + 11.0, r.center().y), egui::vec2(22.0, 12.0));
    p.rect_filled(track, CornerRadius::same(6), mix(t.track, t.accent, k));
    p.rect_stroke(track, CornerRadius::same(6),
                  Stroke::new(1.0_f32, mix(t.border_strong, t.accent, k)),
                  StrokeKind::Inside);
    let x = track.left() + 6.0 + (track.width() - 12.0) * k;
    p.circle_filled(Pos2::new(x, track.center().y), 4.2,
                    mix(t.text_faint, Color32::WHITE, k));
    let tc = mix(t.text_sub, t.text, k);
    let gal = p.layout_no_wrap(label.to_owned(),
        egui::FontId::new(10.5, egui::FontFamily::Proportional), tc);
    p.galley(Pos2::new(track.right() + 8.0, r.center().y - gal.size().y * 0.5),
             gal, tc);
    if resp.clicked() { *on = !*on; }
}

/// 小标签胶囊（必需 / 推荐 / 可选），右端对齐到 `right_center`。
pub(super) fn badge(p: &Painter, right_center: Pos2, col: Color32, text: &str) {
    let gal = p.layout_no_wrap(text.to_owned(),
        egui::FontId::new(9.0, egui::FontFamily::Proportional), col);
    let w = gal.size().x + 14.0;
    let r = Rect::from_center_size(
        Pos2::new(right_center.x - w * 0.5, right_center.y), egui::vec2(w, 16.0));
    p.rect_filled(r, CornerRadius::same(8), dim(col, 0.14));
    p.rect_stroke(r, CornerRadius::same(8),
                  Stroke::new(1.0_f32, dim(col, 0.32)), StrokeKind::Inside);
    p.galley(r.center() - gal.size() * 0.5, gal, col);
}
