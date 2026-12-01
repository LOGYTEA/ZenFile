use std::collections::HashMap;

use egui::{Align2, CornerRadius, Rect, Sense, Ui, pos2, vec2};

use super::common::*;
use super::super::super::{Draw, emit, fit, released_r, text};
use crate::{anim, procman, sysconnections};
use crate::theme::ROW_H;
use zenfile_core::model::Action;

#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum StateFilter { #[default] All, Listen, Connected }
#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum ProtoFilter { #[default] All, Tcp, Udp }

pub(super) fn draw(d: &mut Draw, ui: &mut Ui, rect: Rect) {
    if rect.width() < 420.0 || rect.height() < 240.0 { return; }
    let t = d.theme;
    let p = ui.painter().clone();
    let snap = sysconnections::snapshot().unwrap_or_default();
    let procs = procman::snapshot().map(|s| s.procs).unwrap_or_default();
    let names: HashMap<u32, String> = procs.iter().map(|p| (p.pid, p.name.clone())).collect();
    let mut query = temp(d.ctx, "argus-conn-query", String::new());
    let state: StateFilter = temp(d.ctx, "argus-conn-state", StateFilter::All);
    let proto: ProtoFilter = temp(d.ctx, "argus-conn-proto", ProtoFilter::All);
    let selected: usize = temp(d.ctx, "argus-conn-selected", usize::MAX);
    let grouped: bool = temp(d.ctx, "argus-conn-grouped", false);
    let mut confirm: Option<usize> = temp(d.ctx, "argus-conn-confirm", None);

    let search = Rect::from_min_size(pos2(rect.left(), rect.top()), vec2(rect.width(), 32.0));
    search_box(d, ui, search, "argus-conn-search", "搜索进程、地址或端口…", &mut query);
    save(d.ctx, "argus-conn-query", query.clone());
    let toolbar = Rect::from_min_size(pos2(rect.left(), search.bottom() + 8.0), vec2(rect.width(), 30.0));
    draw_toolbar(d, ui, toolbar, state, proto, grouped);
    let head = Rect::from_min_size(pos2(rect.left(), toolbar.bottom() + 8.0), vec2(rect.width(), 30.0));
    let cols = conn_columns(rect.width());
    let _ = table_header(d, ui, head, &cols, None, false);
    let list = Rect::from_min_max(pos2(rect.left(), head.bottom()), pos2(rect.right(), rect.bottom() - 42.0));
    if list.height() <= 0.0 { return; }
    p.rect_filled(list, CornerRadius::ZERO, t.list_bg);

    let needle = query.trim().to_ascii_lowercase();
    let mut rows: Vec<(usize, &sysconnections::ConnectionInfo)> = snap.connections.iter().enumerate().filter(|(_, c)| {
        let state_ok = match state { StateFilter::All => true, StateFilter::Listen => c.state == "LISTENING", StateFilter::Connected => c.state != "LISTENING" };
        let proto_ok = match proto { ProtoFilter::All => true, ProtoFilter::Tcp => c.protocol.starts_with("TCP"), ProtoFilter::Udp => c.protocol.starts_with("UDP") };
        let name = names.get(&c.pid).cloned().unwrap_or_default();
        state_ok && proto_ok && (needle.is_empty() || name.to_ascii_lowercase().contains(&needle)
            || c.local_addr.to_ascii_lowercase().contains(&needle) || c.remote_addr.to_ascii_lowercase().contains(&needle)
            || c.local_port.to_string().contains(&needle) || c.remote_port.to_string().contains(&needle))
    }).collect();
    rows.sort_by(|a, b| {
        let an = names.get(&a.1.pid).cloned().unwrap_or_default();
        let bn = names.get(&b.1.pid).cloned().unwrap_or_default();
        an.to_lowercase().cmp(&bn.to_lowercase()).then(a.1.protocol.cmp(&b.1.protocol)).then(a.1.local_port.cmp(&b.1.local_port))
    });

    if grouped {
        draw_grouped(d, ui, list, &rows, &names, selected);
    } else {
        draw_flat(d, ui, list, &rows, &names, selected, &cols);
    }
    if rows.is_empty() { empty(&p, list, "没有匹配的连接", t); }
    draw_footer(d, ui, Rect::from_min_size(pos2(rect.left(), rect.bottom() - 36.0), vec2(rect.width(), 30.0)),
                &snap, &rows, selected, &mut confirm);
    if let Some(err) = &snap.error { text(&p, pos2(rect.center().x, rect.top() + 44.0), Align2::CENTER_CENTER, err, 11.0, t.danger); }
}

fn draw_toolbar(d: &mut Draw, ui: &Ui, r: Rect, state: StateFilter, proto: ProtoFilter, grouped: bool) {
    let t = d.theme;
    let p = ui.painter();
    let mut x = r.left();
    for (f, label) in [(StateFilter::All, "全部"), (StateFilter::Listen, "监听"), (StateFilter::Connected, "已连接")] {
        let br = Rect::from_min_size(pos2(x, r.top() + 2.0), vec2(70.0, 26.0));
        let on = f == state;
        let resp = ui.interact(br, ui.id().with(("argus-conn-state", label)), Sense::click());
        p.rect_filled(br, CornerRadius::same(5), if on { t.row_selected } else { t.control_bg });
        p.rect_stroke(br, CornerRadius::same(5), egui::Stroke::new(1.0_f32, if on { t.accent } else { t.control_border }), egui::StrokeKind::Inside);
        text(&p, br.center(), Align2::CENTER_CENTER, label, 10.5, if on { t.text } else { t.text_sub });
        if released_r(d, &resp) { save(d.ctx, "argus-conn-state", f); }
        x += 76.0;
    }
    for (f, label) in [(ProtoFilter::All, "全部协议"), (ProtoFilter::Tcp, "TCP"), (ProtoFilter::Udp, "UDP")] {
        let br = Rect::from_min_size(pos2(x + 6.0, r.top() + 2.0), vec2(82.0, 26.0));
        let on = f == proto;
        let resp = ui.interact(br, ui.id().with(("argus-conn-proto", label)), Sense::click());
        p.rect_filled(br, CornerRadius::same(5), if on { t.row_selected } else { t.control_bg });
        p.rect_stroke(br, CornerRadius::same(5), egui::Stroke::new(1.0_f32, if on { t.accent } else { t.control_border }), egui::StrokeKind::Inside);
        text(&p, br.center(), Align2::CENTER_CENTER, label, 10.5, if on { t.text } else { t.text_sub });
        if released_r(d, &resp) { save(d.ctx, "argus-conn-proto", f); }
        x += 88.0;
    }
    let group = Rect::from_min_size(pos2(r.right() - 94.0, r.top() + 2.0), vec2(90.0, 26.0));
    let group_label = if grouped { "平铺列表" } else { "按应用分组" };
    if button(d, ui, group, group_label, false, true).clicked() {
        save(d.ctx, "argus-conn-grouped", !grouped);
    }
}

fn draw_flat(d: &Draw, ui: &mut Ui, list: Rect, rows: &[(usize, &sysconnections::ConnectionInfo)], names: &HashMap<u32, String>,
             selected: usize, cols: &[(&str, f32); 6]) {
    let t = d.theme;
    let p = ui.painter().clone();
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(list).id_salt("argus-conn-list"));
    let got = egui::ScrollArea::vertical().id_salt("argus-conn-scroll").max_height(list.height()).auto_shrink([false, false])
        .show(&mut child, |ui| ui.set_min_height((rows.len() as f32 * ROW_H).max(list.height())));
    let scroll = got.state.offset.y.clamp(0.0, ((rows.len() as f32 * ROW_H) - list.height()).max(0.0));
    let (start, end) = visible_range(list.height(), rows.len(), scroll);
    for (i, (idx, c)) in rows.iter().enumerate().take(end).skip(start) {
        let r = Rect::from_min_max(pos2(list.left(), list.top() + i as f32 * ROW_H - scroll),
                                   pos2(list.right(), list.top() + (i + 1) as f32 * ROW_H - scroll));
        if !r.intersects(list) { continue; }
        row_bg(d, &p, r, ("argus-conn-row", *idx), selected == *idx);
        let resp = ui.interact(r, ui.id().with(("argus-conn-row", *idx)), Sense::click());
        if released_r(d, &resp) { save(d.ctx, "argus-conn-selected", *idx); }
        let values = [names.get(&c.pid).cloned().unwrap_or_else(|| "无所属进程".into()), c.pid.to_string(),
                      c.protocol.clone(), format!("{}:{}", c.local_addr, c.local_port),
                      format!("{}:{}", c.remote_addr, c.remote_port), c.state.clone()];
        let mut x = list.left();
        for (j, (_, w)) in cols.iter().enumerate() {
            let cell = Rect::from_min_size(pos2(x, r.top()), vec2(*w, ROW_H));
            let color = if j == 5 && c.state == "LISTENING" { t.accent } else { t.text };
            text(&p, pos2(cell.left() + 8.0, cell.center().y), Align2::LEFT_CENTER,
                 &fit(&p, &values[j], 11.0, cell.width() - 16.0), 11.0, color);
            x += *w;
        }
    }
}

fn draw_grouped(d: &Draw, ui: &mut Ui, list: Rect, rows: &[(usize, &sysconnections::ConnectionInfo)], names: &HashMap<u32, String>, selected: usize) {
    let t = d.theme;
    let p = ui.painter().clone();
    let mut groups: HashMap<String, Vec<(usize, &sysconnections::ConnectionInfo)>> = HashMap::new();
    for &(i, c) in rows {
        let key = names.get(&c.pid).cloned().unwrap_or_else(|| format!("PID {}", c.pid));
        groups.entry(key).or_default().push((i, c));
    }
    let mut keys: Vec<_> = groups.keys().cloned().collect();
    keys.sort();
    let total = keys.len() + rows.len();
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(list).id_salt("argus-conn-group-list"));
    let got = egui::ScrollArea::vertical().id_salt("argus-conn-group-scroll").max_height(list.height()).auto_shrink([false, false])
        .show(&mut child, |ui| ui.set_min_height((total as f32 * ROW_H).max(list.height())));
    let scroll = got.state.offset.y.clamp(0.0, ((total as f32 * ROW_H) - list.height()).max(0.0));
    let (start, end) = visible_range(list.height(), total, scroll);
    let mut visual = Vec::new();
    for key in keys {
        let items = groups.remove(&key).unwrap();
        visual.push((true, key.clone(), items.len(), None));
        for (i, c) in items { visual.push((false, key.clone(), 0, Some((i, c)))); }
    }
    for (i, (group, label, count, item)) in visual.iter().enumerate().take(end).skip(start) {
        let r = Rect::from_min_max(pos2(list.left(), list.top() + i as f32 * ROW_H - scroll),
                                   pos2(list.right(), list.top() + (i + 1) as f32 * ROW_H - scroll));
        if !r.intersects(list) { continue; }
        if *group {
            p.rect_filled(r, CornerRadius::ZERO, anim::dim(t.row_hover, 0.55));
            text(&p, pos2(r.left() + 10.0, r.center().y), Align2::LEFT_CENTER,
                 &format!("▾ {label} · {count} 个连接"), 11.0, t.text);
        } else if let Some((idx, c)) = item {
            row_bg(d, &p, r, ("argus-conn-row", *idx), selected == *idx);
            let resp = ui.interact(r, ui.id().with(("argus-conn-row", *idx)), Sense::click());
            if released_r(d, &resp) { save(d.ctx, "argus-conn-selected", *idx); }
            text(&p, pos2(r.left() + 28.0, r.center().y), Align2::LEFT_CENTER,
                 &format!("{}  {}:{} → {}:{}  {}", c.protocol, c.local_addr, c.local_port, c.remote_addr, c.remote_port, c.state), 10.5, t.text_sub);
        }
    }
}

fn draw_footer(d: &mut Draw, ui: &Ui, r: Rect, snap: &sysconnections::Snapshot, rows: &[(usize, &sysconnections::ConnectionInfo)],
               selected: usize, confirm: &mut Option<usize>) {
    let t = d.theme;
    let p = ui.painter();
    p.rect_filled(r, CornerRadius::same(6), t.surface);
    let Some((_, c)) = rows.iter().find(|(i, _)| *i == selected) else {
        text(&p, pos2(r.left() + 12.0, r.center().y), Align2::LEFT_CENTER,
             &format!("{} 个连接 · 每 2 秒刷新", snap.connections.len()), 10.5, t.text_faint);
        return;
    };
    text(&p, pos2(r.left() + 12.0, r.center().y), Align2::LEFT_CENTER,
         &format!("{} {}:{} → {}:{}", c.protocol, c.local_addr, c.local_port, c.remote_addr, c.remote_port), 10.5, t.text);
    let can_close = c.protocol == "TCP" && c.state != "LISTENING";
    let br = Rect::from_min_size(pos2(r.right() - 116.0, r.top() + 2.0), vec2(108.0, 26.0));
    let label = if *confirm == Some(selected) { "确认断开？" } else { "断开连接" };
    if button(d, ui, br, label, true, can_close).clicked() && can_close {
        if *confirm == Some(selected) {
            emit(d, Action::CloseConnection {
                protocol: c.protocol.clone(), local_addr: c.local_addr.clone(), local_port: c.local_port,
                remote_addr: c.remote_addr.clone(), remote_port: c.remote_port, state: c.state.clone(), pid: c.pid,
            });
            *confirm = None;
            save(d.ctx, "argus-conn-confirm", *confirm);
        } else {
            *confirm = Some(selected);
            save(d.ctx, "argus-conn-confirm", *confirm);
        }
    }
}

fn conn_columns(width: f32) -> [(&'static str, f32); 6] {
    let process = (width * 0.20).max(110.0);
    let fixed = 58.0 + 64.0 + 150.0 + 150.0 + 104.0;
    let local = ((width - fixed - process - 12.0) / 2.0).max(120.0);
    [("进程", process), ("PID", 58.0), ("协议", 64.0), ("本地地址", local), ("远程地址", local), ("状态", 104.0)]
}
