use egui::{Align2, CornerRadius, Rect, Sense, Ui, pos2, vec2};

use super::common::*;
use super::super::super::{Draw, emit, fit, released_r, text};
use crate::sysservices;
use crate::theme::ROW_H;
use zenfile_core::model::Action;

#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum SvcFilter { #[default] All, Running, Stopped }

pub(super) fn draw_services(d: &mut Draw, ui: &mut Ui, rect: Rect) {
    let t = d.theme;
    let p = ui.painter().clone();
    let snap = sysservices::snapshot().unwrap_or_default();
    let mut query = temp(d.ctx, "argus-svc-query", String::new());
    let selected: String = temp(d.ctx, "argus-svc-selected", String::new());
    let filter: SvcFilter = temp(d.ctx, "argus-svc-filter", SvcFilter::All);
    let mut confirm: String = temp(d.ctx, "argus-svc-confirm", String::new());
    let search = Rect::from_min_size(pos2(rect.left(), rect.top()), vec2(rect.width(), 32.0));
    search_box(d, ui, search, "argus-svc-search", "搜索服务名称、显示名或 PID…", &mut query);
    save(d.ctx, "argus-svc-query", query.clone());
    let toolbar = Rect::from_min_size(pos2(rect.left(), search.bottom() + 8.0), vec2(rect.width(), 30.0));
    draw_toolbar(d, ui, toolbar, filter, &snap, &selected, &mut confirm);
    let head = Rect::from_min_size(pos2(rect.left(), toolbar.bottom() + 8.0), vec2(rect.width(), 30.0));
    let cols = svc_columns(rect.width());
    let _ = table_header(d, ui, head, &cols, None, false);
    let list = Rect::from_min_max(pos2(rect.left(), head.bottom()), pos2(rect.right(), rect.bottom() - 42.0));
    if list.height() <= 0.0 { return; }
    p.rect_filled(list, CornerRadius::ZERO, t.list_bg);
    let needle = query.trim().to_ascii_lowercase();
    let mut rows: Vec<&sysservices::ServiceInfo> = snap.services.iter().filter(|s| {
        let state_ok = match filter { SvcFilter::All => true, SvcFilter::Running => s.state == "正在运行", SvcFilter::Stopped => s.state == "已停止" };
        state_ok && (needle.is_empty() || s.name.to_ascii_lowercase().contains(&needle)
            || s.display.to_ascii_lowercase().contains(&needle) || s.pid.to_string().contains(&needle))
    }).collect();
    rows.sort_by(|a, b| a.display.to_lowercase().cmp(&b.display.to_lowercase()));
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(list).id_salt("argus-svc-list"));
    let got = egui::ScrollArea::vertical().id_salt("argus-svc-scroll").max_height(list.height()).auto_shrink([false, false])
        .show(&mut child, |ui| ui.set_min_height((rows.len() as f32 * ROW_H).max(list.height())));
    let scroll = got.state.offset.y.clamp(0.0, ((rows.len() as f32 * ROW_H) - list.height()).max(0.0));
    let (start, end) = visible_range(list.height(), rows.len(), scroll);
    for (i, s) in rows.iter().enumerate().take(end).skip(start) {
        let r = Rect::from_min_max(pos2(list.left(), list.top() + i as f32 * ROW_H - scroll),
                                   pos2(list.right(), list.top() + (i + 1) as f32 * ROW_H - scroll));
        if !r.intersects(list) { continue; }
        row_bg(d, &p, r, ("argus-svc-row", s.name.clone()), selected == s.name);
        let resp = ui.interact(r, ui.id().with(("argus-svc-row", &s.name)), Sense::click());
        if released_r(d, &resp) { save(d.ctx, "argus-svc-selected", s.name.clone()); save(d.ctx, "argus-svc-confirm", String::new()); }
        let values = [s.display.clone(), s.state.clone(), s.start_type.clone(),
                      if s.pid == 0 { "—".into() } else { s.pid.to_string() }, s.path.clone()];
        let mut x = list.left();
        for (j, (_, w)) in cols.iter().enumerate() {
            let cell = Rect::from_min_size(pos2(x, r.top()), vec2(*w, ROW_H));
            let color = if j == 1 && s.state == "正在运行" { t.accent } else { t.text };
            text(&p, pos2(cell.left() + 8.0, cell.center().y), Align2::LEFT_CENTER,
                 &fit(&p, &values[j], 11.0, cell.width() - 16.0), 11.0, color);
            x += *w;
        }
    }
    if rows.is_empty() { empty(&p, list, "没有匹配的服务", t); }
    draw_footer(d, ui, Rect::from_min_size(pos2(rect.left(), rect.bottom() - 36.0), vec2(rect.width(), 30.0)), &snap, &selected, &mut confirm);
    if let Some(err) = &snap.error { text(&p, pos2(rect.center().x, rect.top() + 44.0), Align2::CENTER_CENTER, err, 11.0, t.danger); }
}

fn draw_toolbar(d: &mut Draw, ui: &Ui, r: Rect, filter: SvcFilter, snap: &sysservices::Snapshot, selected: &str, confirm: &mut String) {
    let t = d.theme;
    let p = ui.painter();
    let mut x = r.left();
    for (f, label) in [(SvcFilter::All, "全部"), (SvcFilter::Running, "正在运行"), (SvcFilter::Stopped, "已停止")] {
        let br = Rect::from_min_size(pos2(x, r.top() + 2.0), vec2(76.0, 26.0));
        let on = f == filter;
        let resp = ui.interact(br, ui.id().with(("argus-svc-filter", label)), Sense::click());
        p.rect_filled(br, CornerRadius::same(5), if on { t.row_selected } else { t.control_bg });
        p.rect_stroke(br, CornerRadius::same(5), egui::Stroke::new(1.0_f32, if on { t.accent } else { t.control_border }), egui::StrokeKind::Inside);
        text(&p, br.center(), Align2::CENTER_CENTER, label, 10.5, if on { t.text } else { t.text_sub });
        if released_r(d, &resp) { save(d.ctx, "argus-svc-filter", f); }
        x += 82.0;
    }
    if let Some(s) = snap.services.iter().find(|s| s.name == selected) {
        let running = s.state == "正在运行";
        for (label, action, danger, enabled) in [
            ("启动", Action::ControlService { name: s.name.clone(), start: true }, false, !running),
            ("停止", Action::ControlService { name: s.name.clone(), start: false }, true, running),
            ("重新启动", Action::RestartService { name: s.name.clone() }, false, true),
        ] {
            let br = Rect::from_min_size(pos2(x + 6.0, r.top() + 2.0), vec2(84.0, 26.0));
            if button(d, ui, br, label, danger, enabled).clicked() && enabled {
                if danger && *confirm != s.name { *confirm = s.name.clone(); save(d.ctx, "argus-svc-confirm", confirm.clone()); }
                else { emit(d, action); *confirm = String::new(); save(d.ctx, "argus-svc-confirm", confirm.clone()); }
            }
            x += 90.0;
        }
    }
    let refresh = Rect::from_min_size(pos2(r.right() - 30.0, r.top() + 2.0), vec2(28.0, 26.0));
    refresh_button(d, ui, refresh);
}

fn draw_footer(d: &mut Draw, ui: &Ui, r: Rect, snap: &sysservices::Snapshot, selected: &str, confirm: &mut String) {
    let t = d.theme;
    let p = ui.painter();
    p.rect_filled(r, CornerRadius::same(6), t.surface);
    let Some(s) = snap.services.iter().find(|s| s.name == selected) else {
        text(&p, pos2(r.left() + 12.0, r.center().y), Align2::LEFT_CENTER, "选择服务以启动、停止或修改启动类型", 10.5, t.text_faint);
        return;
    };
    text(&p, pos2(r.left() + 12.0, r.center().y), Align2::LEFT_CENTER,
         &format!("{} · {}", s.display, s.name), 11.0, t.text);
    let mut x = r.right() - 286.0;
    for st in ["自动", "手动", "已禁用"] {
        let br = Rect::from_min_size(pos2(x, r.top() + 2.0), vec2(70.0, 26.0));
        if button(d, ui, br, st, false, s.start_type != st).clicked() && s.start_type != st {
            emit(d, Action::SetServiceStartType { name: s.name.clone(), start_type: st.into() });
        }
        x += 76.0;
    }
    let stop = Rect::from_min_size(pos2(r.right() - 88.0, r.top() + 2.0), vec2(80.0, 26.0));
    if button(d, ui, stop, if *confirm == s.name { "确认停止？" } else { "停止" }, true, s.state == "正在运行").clicked() && s.state == "正在运行" {
        if *confirm == s.name { emit(d, Action::ControlService { name: s.name.clone(), start: false }); *confirm = String::new(); save(d.ctx, "argus-svc-confirm", confirm.clone()); }
        else { *confirm = s.name.clone(); save(d.ctx, "argus-svc-confirm", confirm.clone()); }
    }
}

fn svc_columns(width: f32) -> [(&'static str, f32); 5] {
    let path = (width * 0.34).max(150.0);
    let name = (width - 92.0 - 92.0 - 64.0 - path - 12.0).max(120.0);
    [("名称", name), ("状态", 92.0), ("启动类型", 92.0), ("PID", 64.0), ("路径", path)]
}

pub(super) fn draw_startup(d: &mut Draw, ui: &mut Ui, rect: Rect) {
    let t = d.theme;
    let p = ui.painter().clone();
    let snap = sysservices::snapshot().unwrap_or_default();
    let mut query = temp(d.ctx, "argus-start-query", String::new());
    let selected: String = temp(d.ctx, "argus-start-selected", String::new());
    let filter: String = temp(d.ctx, "argus-start-filter", "全部".into());
    let search = Rect::from_min_size(pos2(rect.left(), rect.top()), vec2(rect.width(), 32.0));
    search_box(d, ui, search, "argus-start-search", "搜索启动项名称或命令…", &mut query);
    save(d.ctx, "argus-start-query", query.clone());
    let toolbar = Rect::from_min_size(pos2(rect.left(), search.bottom() + 8.0), vec2(rect.width(), 30.0));
    let mut x = toolbar.left();
    for f in ["全部", "注册表", "启动文件夹", "应用包", "计划任务"] {
        let br = Rect::from_min_size(pos2(x, toolbar.top() + 2.0), vec2(84.0, 26.0));
        let on = filter == f;
        let resp = ui.interact(br, ui.id().with(("argus-start-filter", f)), Sense::click());
        p.rect_filled(br, CornerRadius::same(5), if on { t.row_selected } else { t.control_bg });
        p.rect_stroke(br, CornerRadius::same(5), egui::Stroke::new(1.0_f32, if on { t.accent } else { t.control_border }), egui::StrokeKind::Inside);
        text(&p, br.center(), Align2::CENTER_CENTER, f, 10.5, if on { t.text } else { t.text_sub });
        if released_r(d, &resp) { save(d.ctx, "argus-start-filter", f.to_owned()); }
        x += 90.0;
    }
    refresh_button(d, ui, Rect::from_min_size(pos2(toolbar.right() - 30.0, toolbar.top() + 2.0), vec2(28.0, 26.0)));
    let head = Rect::from_min_size(pos2(rect.left(), toolbar.bottom() + 8.0), vec2(rect.width(), 30.0));
    let cols = start_columns(rect.width());
    let _ = table_header(d, ui, head, &cols, None, false);
    let list = Rect::from_min_max(pos2(rect.left(), head.bottom()), pos2(rect.right(), rect.bottom() - 42.0));
    if list.height() <= 0.0 { return; }
    p.rect_filled(list, CornerRadius::ZERO, t.list_bg);
    let needle = query.trim().to_ascii_lowercase();
    let mut rows: Vec<&sysservices::StartupInfo> = snap.startup.iter().filter(|s| {
        let source_ok = filter == "全部" || (filter == "注册表" && s.scope.starts_with("HK"))
            || (filter == "启动文件夹" && s.scope.contains("启动文件夹"))
            || (filter == "应用包" && s.scope.contains("应用包"))
            || (filter == "计划任务" && s.scope.contains("计划任务"));
        source_ok && (needle.is_empty() || s.name.to_ascii_lowercase().contains(&needle) || s.command.to_ascii_lowercase().contains(&needle))
    }).collect();
    rows.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(list).id_salt("argus-start-list"));
    let got = egui::ScrollArea::vertical().id_salt("argus-start-scroll").max_height(list.height()).auto_shrink([false, false])
        .show(&mut child, |ui| ui.set_min_height((rows.len() as f32 * ROW_H).max(list.height())));
    let scroll = got.state.offset.y.clamp(0.0, ((rows.len() as f32 * ROW_H) - list.height()).max(0.0));
    let (start, end) = visible_range(list.height(), rows.len(), scroll);
    for (i, s) in rows.iter().enumerate().take(end).skip(start) {
        let id = format!("{}|{}", s.scope, s.key);
        let r = Rect::from_min_max(pos2(list.left(), list.top() + i as f32 * ROW_H - scroll),
                                   pos2(list.right(), list.top() + (i + 1) as f32 * ROW_H - scroll));
        if !r.intersects(list) { continue; }
        row_bg(d, &p, r, ("argus-start-row", id.clone()), selected == id);
        let resp = ui.interact(r, ui.id().with(("argus-start-row", &id)), Sense::click());
        if released_r(d, &resp) { save(d.ctx, "argus-start-selected", id); }
        let values = [s.name.clone(), if s.enabled { "已启用".into() } else { "已禁用".into() }, s.scope.clone(), s.command.clone()];
        let mut cx = list.left();
        for (j, (_, w)) in cols.iter().enumerate() {
            let cell = Rect::from_min_size(pos2(cx, r.top()), vec2(*w, ROW_H));
            let color = if j == 1 && s.enabled { t.accent } else { t.text };
            text(&p, pos2(cell.left() + 8.0, cell.center().y), Align2::LEFT_CENTER,
                 &fit(&p, &values[j], 11.0, cell.width() - 16.0), 11.0, color);
            cx += *w;
        }
    }
    if rows.is_empty() { empty(&p, list, "没有匹配的启动项", t); }
    let footer = Rect::from_min_size(pos2(rect.left(), rect.bottom() - 36.0), vec2(rect.width(), 30.0));
    p.rect_filled(footer, CornerRadius::same(6), t.surface);
    if let Some(s) = snap.startup.iter().find(|s| format!("{}|{}", s.scope, s.key) == selected) {
        text(&p, pos2(footer.left() + 12.0, footer.center().y), Align2::LEFT_CENTER,
             &fit(&p, &format!("{} · {}", s.name, s.source), 11.0, footer.width() * 0.55), 11.0, t.text);
        let writable = !s.scope.starts_with("HKLM") && !s.scope.contains("公共");
        let enable = Rect::from_min_size(pos2(footer.right() - 196.0, footer.top() + 2.0), vec2(90.0, 26.0));
        let disable = Rect::from_min_size(pos2(footer.right() - 98.0, footer.top() + 2.0), vec2(90.0, 26.0));
        if button(d, ui, enable, "启用", false, writable && !s.enabled).clicked() && writable && !s.enabled {
            emit(d, Action::SetStartup { key: s.key.clone(), scope: s.scope.clone(), enabled: true });
        }
        if button(d, ui, disable, "禁用", true, writable && s.enabled).clicked() && writable && s.enabled {
            emit(d, Action::SetStartup { key: s.key.clone(), scope: s.scope.clone(), enabled: false });
        }
    } else {
        text(&p, pos2(footer.left() + 12.0, footer.center().y), Align2::LEFT_CENTER, "选择启动项以启用或禁用", 10.5, t.text_faint);
    }
}

fn start_columns(width: f32) -> [(&'static str, f32); 4] {
    let cmd = (width * 0.42).max(160.0);
    let name = (width - 92.0 - 120.0 - cmd - 12.0).max(110.0);
    [("名称", name), ("状态", 92.0), ("位置", 120.0), ("命令", cmd)]
}
