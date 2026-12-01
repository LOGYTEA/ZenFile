use egui::{Align2, CornerRadius, Rect, Sense, Ui, pos2, vec2};

use super::common::*;
use super::super::super::{Draw, fit, released_r, text};
use crate::{anim, taskhistory};
use crate::theme::ROW_H;

#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum Range { #[default] FiveMinutes, OneHour, All }

pub(super) fn draw(d: &mut Draw, ui: &mut Ui, rect: Rect) {
    if rect.width() < 420.0 || rect.height() < 260.0 { return; }
    let t = d.theme;
    let p = ui.painter().clone();
    let all = taskhistory::points();
    let range: Range = temp(d.ctx, "argus-history-range", Range::FiveMinutes);
    let mut clear_confirm: bool = temp(d.ctx, "argus-history-clear-confirm", false);
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_secs();
    let cutoff = match range { Range::FiveMinutes => now.saturating_sub(300), Range::OneHour => now.saturating_sub(3600), Range::All => 0 };
    let points: Vec<taskhistory::Point> = all.into_iter().filter(|p| p.at >= cutoff).collect();

    let toolbar = Rect::from_min_size(pos2(rect.left(), rect.top()), vec2(rect.width(), 30.0));
    let mut x = toolbar.left();
    for (r, label) in [(Range::FiveMinutes, "5 分钟"), (Range::OneHour, "1 小时"), (Range::All, "全部记录")] {
        let br = Rect::from_min_size(pos2(x, toolbar.top() + 2.0), vec2(86.0, 26.0));
        let on = r == range;
        let resp = ui.interact(br, ui.id().with(("argus-history-range", label)), Sense::click());
        p.rect_filled(br, CornerRadius::same(5), if on { t.row_selected } else { t.control_bg });
        p.rect_stroke(br, CornerRadius::same(5), egui::Stroke::new(1.0_f32, if on { t.accent } else { t.control_border }), egui::StrokeKind::Inside);
        text(&p, br.center(), Align2::CENTER_CENTER, label, 10.5, if on { t.text } else { t.text_sub });
        if released_r(d, &resp) { save(d.ctx, "argus-history-range", r); }
        x += 92.0;
    }
    let clear = Rect::from_min_size(pos2(toolbar.right() - 100.0, toolbar.top() + 2.0), vec2(96.0, 26.0));
    if button(d, ui, clear, if clear_confirm { "确认清除？" } else { "清除历史" }, true, !points.is_empty()).clicked() && !points.is_empty() {
        if clear_confirm { taskhistory::clear(); clear_confirm = false; }
        else { clear_confirm = true; }
        save(d.ctx, "argus-history-clear-confirm", clear_confirm);
    }

    let chart_top = toolbar.bottom() + 10.0;
    let chart_h = (rect.height() * 0.48).max(150.0);
    let chart = Rect::from_min_size(pos2(rect.left(), chart_top), vec2(rect.width(), chart_h));
    draw_chart(d, ui, chart, &points);
    let table_top = chart.bottom() + 12.0;
    let table = Rect::from_min_max(pos2(rect.left(), table_top), pos2(rect.right(), rect.bottom()));
    draw_process_table(d, ui, table, points.last());
    d.ctx.request_repaint_after(std::time::Duration::from_millis(100));
}

fn draw_chart(d: &Draw, ui: &Ui, r: Rect, points: &[taskhistory::Point]) {
    let t = d.theme;
    let p = ui.painter();
    card(&p, r, t, None);
    let labels = [("CPU", CHART_CPU), ("内存", CHART_MEM), ("磁盘", CHART_DISK), ("网络", CHART_NET)];
    let mut x = r.left() + 14.0;
    for (label, color) in labels {
        p.rect_filled(Rect::from_min_size(pos2(x, r.top() + 15.0), vec2(8.0, 8.0)), CornerRadius::same(2), color);
        text(&p, pos2(x + 14.0, r.top() + 19.0), Align2::LEFT_CENTER, label, 10.5, t.text_sub);
        x += 70.0;
    }
    if let Some(last) = points.last() {
        text(&p, pos2(r.right() - 14.0, r.top() + 19.0), Align2::RIGHT_CENTER,
             &format!("CPU {:.1}% · 内存 {:.1}%", last.cpu, last.memory_pct), 10.5, t.text_sub);
    }
    let plot = Rect::from_min_max(pos2(r.left() + 14.0, r.top() + 38.0), pos2(r.right() - 14.0, r.bottom() - 22.0));
    p.rect_filled(plot, CornerRadius::same(4), t.list_bg);
    if points.len() < 2 {
        text(&p, plot.center(), Align2::CENTER_CENTER, "正在记录历史…", 11.0, t.text_faint);
        return;
    }
    for y in [0.25, 0.5, 0.75] {
        let yy = plot.top() + plot.height() * y;
        p.line_segment([pos2(plot.left(), yy), pos2(plot.right(), yy)], egui::Stroke::new(1.0_f32, anim::dim(t.border, 0.55)));
    }
    let n = points.len();
    let px = |i: usize| plot.left() + plot.width() * i as f32 / (n - 1) as f32;
    let py = |v: f32, max: f32| plot.bottom() - (v.max(0.0) / max.max(0.001)).min(1.0) * plot.height();
    let series: [(Vec<f32>, f32, egui::Color32); 4] = [
        (points.iter().map(|p| p.cpu).collect(), 100.0, CHART_CPU),
        (points.iter().map(|p| p.memory_pct).collect(), 100.0, CHART_MEM),
        (points.iter().map(|p| p.disk_read.max(p.disk_write) as f32).collect(), points.iter().map(|p| p.disk_read.max(p.disk_write) as f32).fold(1.0, f32::max), CHART_DISK),
        (points.iter().map(|p| p.net_in.max(p.net_out) as f32).collect(), points.iter().map(|p| p.net_in.max(p.net_out) as f32).fold(1.0, f32::max), CHART_NET),
    ];
    for (values, max, color) in series {
        let pts: Vec<egui::Pos2> = values.iter().enumerate().map(|(i, v)| pos2(px(i), py(*v, max))).collect();
        for w in pts.windows(2) { p.line_segment([w[0], w[1]], egui::Stroke::new(1.4_f32, color)); }
    }
    text(&p, pos2(plot.left(), r.bottom() - 9.0), Align2::LEFT_CENTER, "较早", 9.5, t.text_faint);
    text(&p, pos2(plot.right(), r.bottom() - 9.0), Align2::RIGHT_CENTER, "现在", 9.5, t.text_faint);
}

fn draw_process_table(d: &Draw, ui: &mut Ui, r: Rect, latest: Option<&taskhistory::Point>) {
    let t = d.theme;
    let p = ui.painter().clone();
    text(&p, pos2(r.left(), r.top() + 10.0), Align2::LEFT_CENTER, "当前高占用进程", 12.0, t.text);
    let head = Rect::from_min_size(pos2(r.left(), r.top() + 24.0), vec2(r.width(), 28.0));
    let cols = [("进程", (r.width() - 250.0).max(140.0)), ("CPU", 70.0), ("内存", 90.0), ("I/O", 90.0)];
    let _ = table_header(d, ui, head, &cols, Some(1), true);
    let list = Rect::from_min_max(pos2(r.left(), head.bottom()), pos2(r.right(), r.bottom()));
    let rows = latest.map(|p| p.top.as_slice()).unwrap_or(&[]);
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(list).id_salt("argus-history-procs"));
    let got = egui::ScrollArea::vertical().id_salt("argus-history-proc-scroll").max_height(list.height()).auto_shrink([false, false])
        .show(&mut child, |ui| ui.set_min_height((rows.len() as f32 * ROW_H).max(list.height())));
    let scroll = got.state.offset.y.clamp(0.0, ((rows.len() as f32 * ROW_H) - list.height()).max(0.0));
    let (start, end) = visible_range(list.height(), rows.len(), scroll);
    for (i, proc) in rows.iter().enumerate().take(end).skip(start) {
        let row = Rect::from_min_max(pos2(list.left(), list.top() + i as f32 * ROW_H - scroll),
                                     pos2(list.right(), list.top() + (i + 1) as f32 * ROW_H - scroll));
        if !row.intersects(list) { continue; }
        row_bg(d, &p, row, ("argus-history-proc", proc.pid), false);
        let values = [proc.name.clone(), format!("{:.1}%", proc.cpu), fmt_bytes(proc.memory), fmt_rate(proc.io)];
        let mut x = list.left();
        for (j, (_, w)) in cols.iter().enumerate() {
            let cell = Rect::from_min_size(pos2(x, row.top()), vec2(*w, ROW_H));
            text(&p, pos2(cell.left() + 8.0, cell.center().y), Align2::LEFT_CENTER,
                 &fit(&p, &values[j], 11.0, cell.width() - 16.0), 11.0, t.text);
            x += *w;
        }
    }
    if rows.is_empty() { empty(&p, list, "暂无进程记录", t); }
}
