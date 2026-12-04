use egui::{Align2, Color32, Context, CornerRadius, Id, Painter, Rect, Sense, Stroke, Ui, pos2, vec2};

use super::super::super::{Draw, MonoIcon, emit, mono_icon, released_r, text};
use crate::anim;
use crate::theme::ROW_H;
use zenfile_core::model::Action;

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum TasksTab {
    #[default]
    Processes,
    Performance,
    Services,
    Startup,
    Connections,
    History,
    Components,
    Settings,
    About,
}

impl TasksTab {
    pub const ALL: [Self; 9] = [
        Self::Processes, Self::Performance, Self::Services, Self::Startup,
        Self::Connections, Self::History, Self::Components, Self::Settings, Self::About,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Processes => "进程", Self::Performance => "性能", Self::Services => "服务",
            Self::Startup => "启动", Self::Connections => "连接", Self::History => "历史",
            Self::Components => "组件", Self::Settings => "设置", Self::About => "关于",
        }
    }

    pub fn icon(self) -> MonoIcon {
        match self {
            Self::Processes => MonoIcon::AppsList,
            Self::Performance => MonoIcon::Spark,
            Self::Services => MonoIcon::Puzzle,
            Self::Startup => MonoIcon::Clock,
            Self::Connections => MonoIcon::Link,
            Self::History => MonoIcon::Navigation,
            Self::Components => MonoIcon::Grid,
            Self::Settings => MonoIcon::Settings,
            Self::About => MonoIcon::Info,
        }
    }

    pub fn shortcut(self) -> &'static str {
        match self {
            Self::Processes => "Ctrl+1", Self::Performance => "Ctrl+2", Self::Services => "Ctrl+3",
            Self::Startup => "Ctrl+4", Self::Connections => "Ctrl+5", Self::History => "Ctrl+6",
            Self::Components => "Ctrl+7", Self::Settings => "Ctrl+8", Self::About => "Ctrl+9",
        }
    }
}

pub(super) const CHART_CPU: Color32 = Color32::from_rgb(0x4C, 0xC9, 0xD6);
pub(super) const CHART_MEM: Color32 = Color32::from_rgb(0x9B, 0x8C, 0xE8);
pub(super) const CHART_DISK: Color32 = Color32::from_rgb(0xE5, 0xA8, 0x4C);
pub(super) const CHART_NET: Color32 = Color32::from_rgb(0x5F, 0xC9, 0x8A);
pub(super) const CHART_GPU: Color32 = Color32::from_rgb(0xE8, 0x8F, 0xB5);

pub(super) fn temp<T: Clone + Send + Sync + 'static>(ctx: &Context, id: &str, default: T) -> T {
    ctx.data(|m| m.get_temp::<T>(Id::new(id)).unwrap_or(default))
}

pub(super) fn save<T: Clone + Send + Sync + 'static>(ctx: &Context, id: &str, value: T) {
    ctx.data_mut(|m| m.insert_temp(Id::new(id), value));
}

pub(super) fn fade(ctx: &Context, id: impl std::hash::Hash, on: bool, speed: f32) -> f32 {
    if !crate::taskprefs::get().animations { return if on { 1.0 } else { 0.0 }; }
    anim::fade(ctx, id, on, speed)
}

pub(super) fn fmt_bytes(b: u64) -> String {
    const U: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    if b < 1024 { return format!("{b} B"); }
    let mut v = b as f64;
    let mut i = 0usize;
    while v >= 1024.0 && i < 4 { v /= 1024.0; i += 1; }
    format!("{v:.1} {}", U[i])
}

pub(super) fn fmt_rate(b: u64) -> String {
    if b == 0 { "0 B/s".into() } else { format!("{}/s", fmt_bytes(b)) }
}

#[cfg_attr(not(test), allow(dead_code))]
pub(super) fn fmt_duration(secs: u64) -> String {
    let (d, h, m, s) = (secs / 86_400, secs / 3600 % 24, secs / 60 % 60, secs % 60);
    if d > 0 { format!("{d}天 {h:02}:{m:02}:{s:02}") }
    else { format!("{h:02}:{m:02}:{s:02}") }
}

pub(super) fn card(p: &Painter, r: Rect, t: crate::theme::Theme, accent: Option<Color32>) {
    p.rect_filled(r, CornerRadius::same(8), t.surface);
    p.rect_stroke(r, CornerRadius::same(8), Stroke::new(1.0_f32, t.control_border), egui::StrokeKind::Inside);
    if let Some(c) = accent {
        p.rect_filled(Rect::from_min_size(pos2(r.left(), r.top() + 12.0), vec2(3.0, 22.0)),
                      CornerRadius::same(2), c);
    }
}

pub(super) fn button(d: &Draw, ui: &Ui, r: Rect, label: &str, danger: bool, enabled: bool) -> egui::Response {
    let t = d.theme;
    let p = ui.painter().clone();
    let resp = ui.interact(r, ui.id().with(("task-button", label, r.min.x as u32, r.min.y as u32)), Sense::click());
    let hv = fade(d.ctx, ("task-button-hover", label, r.min.x as u32, r.min.y as u32), resp.hovered() && enabled, anim::HOVER);
    let base = if danger { anim::dim(t.danger, 0.14) } else { t.control_bg };
    p.rect_filled(r, CornerRadius::same(6), anim::mix(base, t.control_hover, hv));
    p.rect_stroke(r, CornerRadius::same(6), Stroke::new(1.0_f32,
        if danger && enabled { anim::dim(t.danger, 0.55) } else { t.control_border }), egui::StrokeKind::Inside);
    text(&p, r.center(), Align2::CENTER_CENTER, label, 11.0,
         if !enabled { t.text_faint } else if danger { t.danger } else { t.text });
    resp
}

pub(super) fn icon_button(d: &mut Draw, ui: &Ui, r: Rect, icon: MonoIcon, tip: &str, on: bool) -> bool {
    let t = d.theme;
    let p = ui.painter().clone();
    let resp = ui.interact(r, ui.id().with(("task-icon-button", tip)), Sense::click());
    let hv = fade(d.ctx, ("task-icon-hover", tip), resp.hovered(), anim::HOVER);
    let bg = if on { anim::dim(t.accent, 0.16) } else { anim::mix(t.control_bg, t.control_hover, hv) };
    p.rect_filled(r, CornerRadius::same(6), bg);
    p.rect_stroke(r, CornerRadius::same(6), Stroke::new(1.0_f32,
        if on { anim::dim(t.accent, 0.55) } else { t.control_border }), egui::StrokeKind::Inside);
    mono_icon(d, &p, icon, Rect::from_center_size(r.center(), vec2(15.0, 15.0)),
              if on { t.accent } else { t.text_sub });
    if resp.hovered() {
        egui::show_tooltip(d.ctx, egui::LayerId::background(), resp.id, |ui| { ui.label(tip); });
    }
    released_r(d, &resp)
}

pub(super) fn search_box(d: &mut Draw, ui: &mut Ui, r: Rect, id: &str, hint: &str, query: &mut String) {
    let t = d.theme;
    let p = ui.painter().clone();
    let focus = d.ctx.memory(|m| m.focused() == Some(Id::new(id)));
    let hovered = d.ctx.input(|i| i.pointer.hover_pos().map(|q| r.contains(q)).unwrap_or(false));
    let hv = fade(d.ctx, ("task-search-hover", id), hovered, anim::HOVER);
    p.rect_filled(r, CornerRadius::same(6), anim::mix(t.control_bg, t.control_hover, hv));
    p.rect_stroke(r, CornerRadius::same(6), Stroke::new(1.0_f32,
        if focus { t.accent } else { t.control_border }), egui::StrokeKind::Inside);
    let sr = Rect::from_min_size(pos2(r.left() + 9.0, r.center().y - 7.0), vec2(14.0, 14.0));
    mono_icon(d, &p, MonoIcon::Search, sr, if query.is_empty() { t.text_faint } else { t.accent });
    let field = Rect::from_min_size(pos2(r.left() + 30.0, r.top()), vec2(r.width() - 38.0, r.height()));
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(field).id_salt(id));
    let _ = child.add(egui::TextEdit::singleline(query).id(Id::new(id)).hint_text(hint)
        .font(egui::FontId::new(11.5, egui::FontFamily::Proportional))
        .text_color(t.text).frame(false).margin(egui::vec2(2.0, 6.0)));
}

pub(super) fn table_header(d: &Draw, ui: &Ui, r: Rect, columns: &[(&str, f32)], active: Option<usize>, desc: bool) -> Option<usize> {
    let t = d.theme;
    let p = ui.painter();
    p.rect_filled(r, CornerRadius::ZERO, t.list_bg);
    let mut x = r.left();
    let mut clicked = None;
    for (i, (label, w)) in columns.iter().enumerate() {
        let cell = Rect::from_min_size(pos2(x, r.top()), vec2(*w, r.height()));
        let resp = ui.interact(cell, ui.id().with(("task-table-head", i)), Sense::click());
        let hv = fade(d.ctx, ("task-table-head-hover", i), resp.hovered(), anim::HOVER);
        if hv > 0.001 { p.rect_filled(cell, CornerRadius::same(3), anim::dim(t.row_hover, hv)); }
        let arrow = if active == Some(i) { if desc { " ↓" } else { " ↑" } } else { "" };
        text(p, pos2(cell.left() + 8.0, cell.center().y), Align2::LEFT_CENTER,
             &format!("{label}{arrow}"), 11.0, if active == Some(i) { t.accent } else { t.text_sub });
        if released_r(d, &resp) { clicked = Some(i); }
        x += *w;
    }
    p.line_segment([pos2(r.left(), r.bottom() - 0.5), pos2(r.right(), r.bottom() - 0.5)],
                   Stroke::new(1.0_f32, t.border));
    clicked
}

pub(super) fn row_bg(d: &Draw, p: &Painter, r: Rect, id: impl std::hash::Hash, selected: bool) {
    let t = d.theme;
    let id = Id::new(id);
    let resp_hover = d.ctx.input(|i| i.pointer.hover_pos().map(|q| r.contains(q)).unwrap_or(false));
    let hv = fade(d.ctx, ("task-row-hover", id), resp_hover && !selected, anim::HOVER);
    let sel = fade(d.ctx, ("task-row-selected", id), selected, anim::NORMAL);
    if hv > 0.001 || sel > 0.001 {
        p.rect_filled(r, CornerRadius::same(3), anim::mix(anim::dim(t.row_hover, hv), t.row_selected, sel));
    }
}

pub(super) fn sparkline(p: &Painter, r: Rect, hist: &[f32], color: Color32, max: f32, phase: f32, fill: bool) {
    if hist.len() < 2 { return; }
    let inner = r.shrink2(vec2(3.0, 3.0));
    let dx = inner.width() / (hist.len() - 1) as f32;
    let clip = p.with_clip_rect(r);
    let max = max.max(0.001);
    let pts: Vec<egui::Pos2> = hist.iter().enumerate().map(|(i, v)| {
        pos2(inner.left() + (i as f32 - phase) * dx,
             inner.bottom() - (v.max(0.0) / max).min(1.0) * inner.height())
    }).collect();
    if fill {
        let mut shape = pts.clone();
        shape.push(pos2(pts.last().unwrap().x, inner.bottom()));
        shape.push(pos2(pts[0].x, inner.bottom()));
        clip.add(egui::Shape::convex_polygon(shape, anim::dim(color, 0.14), Stroke::NONE));
    }
    for w in pts.windows(2) { clip.line_segment([w[0], w[1]], Stroke::new(1.5_f32, color)); }
}

pub(super) fn phase(at: Option<std::time::Instant>, secs: f32) -> f32 {
    at.map(|t| (t.elapsed().as_secs_f32() / secs.max(0.01)).clamp(0.0, 1.0)).unwrap_or(0.0)
}

pub(super) fn refresh_button(d: &mut Draw, ui: &Ui, r: Rect) {
    if icon_button(d, ui, r, MonoIcon::Refresh, "立即刷新", false) {
        emit(d, Action::RefreshTaskManager);
    }
}

pub(super) fn empty(p: &Painter, r: Rect, msg: &str, t: crate::theme::Theme) {
    text(p, r.center(), Align2::CENTER_CENTER, msg, 12.0, t.text_faint);
}

pub(super) fn visible_range(height: f32, rows: usize, scroll: f32) -> (usize, usize) {
    let visible = (height / ROW_H).floor().max(1.0) as usize;
    let start = (scroll / ROW_H).floor().max(0.0) as usize;
    (start, (start + visible + 1).min(rows))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn fmt_bytes_covers_unit_boundaries() {
        assert_eq!(fmt_bytes(0), "0 B");
        assert_eq!(fmt_bytes(1023), "1023 B");
        assert_eq!(fmt_bytes(1024), "1.0 KB");
        assert_eq!(fmt_bytes(1024_u64.pow(2)), "1.0 MB");
        assert_eq!(fmt_bytes(1024_u64.pow(4)), "1.0 TB");
        assert_eq!(fmt_bytes(1024_u64.pow(5)), "1024.0 TB");
    }

    #[test]
    fn fmt_rate_handles_zero_and_units() {
        assert_eq!(fmt_rate(0), "0 B/s");
        assert_eq!(fmt_rate(2048), "2.0 KB/s");
    }

    #[test]
    fn fmt_duration_covers_day_rollover() {
        assert_eq!(fmt_duration(0), "00:00:00");
        assert_eq!(fmt_duration(59), "00:00:59");
        assert_eq!(fmt_duration(60), "00:01:00");
        assert_eq!(fmt_duration(3600), "01:00:00");
        assert_eq!(fmt_duration(86_400), "1天 00:00:00");
        assert_eq!(fmt_duration(90_061), "1天 01:01:01");
    }

    #[test]
    fn phase_clamps_to_unit_range() {
        assert_eq!(phase(None, 1.0), 0.0);
        let now = Instant::now();
        assert!(phase(Some(now), 1.0) < 0.01);
        let half = now.checked_sub(Duration::from_millis(500)).unwrap_or(now);
        assert!((phase(Some(half), 1.0) - 0.5).abs() < 0.05);
        assert_eq!(phase(Some(half), 0.0), 1.0);
    }

    #[test]
    fn visible_range_clamps_to_row_count() {
        assert_eq!(visible_range(0.0, 10, 0.0), (0, 2));
        assert_eq!(visible_range(ROW_H * 3.0, 10, ROW_H * 2.0), (2, 6));
        assert_eq!(visible_range(ROW_H * 3.0, 4, ROW_H * 2.0), (2, 4));
        assert_eq!(visible_range(ROW_H * 3.0, 10, ROW_H * 1.9), (1, 5));
    }
}
