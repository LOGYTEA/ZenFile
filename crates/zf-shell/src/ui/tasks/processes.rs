use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use egui::{Align2, Color32, CornerRadius, Id, Rect, Sense, Stroke, Ui, pos2, vec2};

use super::common::*;
use super::super::super::{Draw, MonoIcon, emit, fit, released_r, text};
use crate::{anim, procman, sysmon};
use crate::procman::ProcInfo;
use crate::theme::ROW_H;
use zenfile_core::model::Action;

#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum ProcView { #[default] Apps, Tree, List }

impl ProcView {
    fn label(self) -> &'static str {
        match self { Self::Apps => "按应用", Self::Tree => "进程树", Self::List => "列表" }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum Sort { Name, Pid, #[default] Cpu, Mem, Disk, SortUser }

enum Row {
    Group { key: String, label: String, count: usize, cpu: f32, mem: u64 },
    Proc(ProcInfo, u8),
}

pub(super) fn draw(d: &mut Draw, ui: &mut Ui, rect: Rect) {
    if rect.width() < 360.0 || rect.height() < 220.0 { return; }
    let t = d.theme;
    let p = ui.painter().clone();
    let prefs = crate::taskprefs::get();
    let snap = procman::snapshot().unwrap_or_default();
    let hw = sysmon::snapshot().unwrap_or_default();
    let query = d.search.trim().to_ascii_lowercase();
    let view: ProcView = temp(d.ctx, "argus-proc-view", ProcView::Apps);
    let sort: Sort = temp(d.ctx, "argus-proc-sort", Sort::Cpu);
    let desc: bool = temp(d.ctx, "argus-proc-desc", false);
    let mut selected: HashSet<u32> = temp(d.ctx, "argus-proc-selected", HashSet::new());
    let mut collapsed: HashSet<String> = temp(d.ctx, "argus-proc-collapsed", HashSet::new());
    let mut expanded: HashSet<String> = temp(d.ctx, "argus-proc-expanded", HashSet::new());
    let show_detail: bool = temp(d.ctx, "argus-proc-detail", true);
    let mut confirm_end: Option<u32> = temp(d.ctx, "argus-proc-confirm-end", None);

    let filtered: Vec<ProcInfo> = snap.procs.iter().filter(|p| {
        if prefs.hide_system && is_system(p) { return false; }
        query.is_empty() || p.name.to_ascii_lowercase().contains(&query)
            || p.path.to_ascii_lowercase().contains(&query)
            || p.pid.to_string().contains(&query)
            || p.user.to_ascii_lowercase().contains(&query)
    }).cloned().collect();
    let rows = build_rows(filtered, view, sort, desc, &collapsed, &expanded, !query.is_empty());

    let mut y = rect.top();
    let card_h = if prefs.compact { 78.0 } else { 94.0 };
    draw_overview(d, ui, Rect::from_min_size(pos2(rect.left(), y), vec2(rect.width(), card_h)), &snap, &hw);
    y += card_h + 8.0;

    let toolbar = Rect::from_min_size(pos2(rect.left(), y), vec2(rect.width(), 30.0));
    draw_toolbar(d, ui, toolbar, view, prefs.hide_system, show_detail, sort, desc);
    y += 38.0;

    let detail_w = if show_detail && rect.width() > 860.0 { 286.0 } else { 0.0 };
    let list_w = rect.width() - detail_w - if detail_w > 0.0 { 8.0 } else { 0.0 };
    let bottom = rect.bottom() - 42.0;
    if bottom <= y + 30.0 { return; }
    let table_head = Rect::from_min_size(pos2(rect.left(), y), vec2(list_w, 30.0));
    let cols = columns(list_w);
    if let Some(i) = table_header(d, ui, table_head, &cols, Some(sort.index()), desc) {
        let next = Sort::from_index(i);
        if next == sort { save(d.ctx, "argus-proc-desc", !desc); }
        else { save(d.ctx, "argus-proc-sort", next); save(d.ctx, "argus-proc-desc", false); }
    }
    let list = Rect::from_min_max(pos2(rect.left(), table_head.bottom()), pos2(rect.left() + list_w, bottom));
    p.rect_filled(list, CornerRadius::ZERO, t.list_bg);
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(list).id_salt("argus-proc-list"));
    let got = egui::ScrollArea::vertical().id_salt("argus-proc-scroll")
        .max_height(list.height()).auto_shrink([false, false])
        .show(&mut child, |ui| ui.set_min_height((rows.len() as f32 * ROW_H).max(list.height())));
    let scroll = got.state.offset.y.clamp(0.0, ((rows.len() as f32 * ROW_H) - list.height()).max(0.0));
    let (start, end) = visible_range(list.height(), rows.len(), scroll);
    for (i, row) in rows.iter().enumerate().take(end).skip(start) {
        let r = Rect::from_min_max(pos2(list.left(), list.top() + i as f32 * ROW_H - scroll),
                                   pos2(list.right(), list.top() + (i + 1) as f32 * ROW_H - scroll));
        if !r.intersects(list) { continue; }
        match row {
            Row::Group { key, label, count, cpu, mem } => {
                row_bg(d, &p, r, ("argus-proc-group", key.clone()), false);
                let arrow_r = Rect::from_center_size(pos2(r.left() + 14.0, r.center().y), vec2(14.0, 14.0));
                let resp = ui.interact(r, ui.id().with(("argus-proc-group", key)), Sense::click());
                text(&p, arrow_r.center(), Align2::CENTER_CENTER,
                     if collapsed.contains(key) { "▸" } else { "▾" }, 11.0, t.text_sub);
                text(&p, pos2(r.left() + 30.0, r.center().y), Align2::LEFT_CENTER,
                     &fit(&p, label, 11.5, list_w * 0.45), 11.5, t.text);
                text(&p, pos2(r.right() - 10.0, r.center().y), Align2::RIGHT_CENTER,
                     &format!("{count} · {cpu:.1}% · {}", fmt_bytes(*mem)), 10.5, t.text_faint);
                if released_r(d, &resp) {
                    if !collapsed.remove(key) { collapsed.insert(key.clone()); }
                    save(d.ctx, "argus-proc-collapsed", collapsed.clone());
                }
            }
            Row::Proc(proc, depth) => {
                let on = selected.contains(&proc.pid);
                row_bg(d, &p, r, ("argus-proc-row", proc.pid), on);
                let resp = ui.interact(r, ui.id().with(("argus-proc-row", proc.pid)), Sense::click());
                let multi = d.ctx.input(|i| i.modifiers.ctrl || i.modifiers.shift);
                if released_r(d, &resp) {
                    if multi {
                        if !selected.remove(&proc.pid) { selected.insert(proc.pid); }
                    } else { selected.clear(); selected.insert(proc.pid); }
                    save(d.ctx, "argus-proc-selected", selected.clone());
                    confirm_end = None;
                }
                if resp.double_clicked() {
                    if let Some(dir) = std::path::Path::new(&proc.path).parent() {
                        if !dir.as_os_str().is_empty() {
                            emit(d, Action::Navigate { leaf: d.active_leaf, path: dir.to_path_buf() });
                        }
                    }
                }
                draw_proc_cells(d, ui, r, proc, *depth, view, sort, &cols, &mut expanded);
            }
        }
    }
    if rows.is_empty() { empty(&p, list, "没有匹配的进程", t); }

    if detail_w > 0.0 {
        let dr = Rect::from_min_size(pos2(rect.right() - detail_w, y), vec2(detail_w, bottom - y));
        draw_detail(d, ui, dr, &snap, &selected, &mut confirm_end);
    }

    let actions = Rect::from_min_size(pos2(rect.left(), rect.bottom() - 36.0), vec2(rect.width(), 30.0));
    draw_actions(d, ui, actions, &snap, &selected, &mut confirm_end);
    d.ctx.request_repaint_after(std::time::Duration::from_millis(33));
}

fn is_system(p: &ProcInfo) -> bool {
    let path = p.path.to_ascii_lowercase();
    p.critical || path.starts_with("c:\\windows\\system32")
}

fn draw_overview(d: &Draw, ui: &Ui, r: Rect, snap: &procman::Snapshot, hw: &sysmon::Snapshot) {
    let t = d.theme;
    let p = ui.painter();
    let gap = 8.0;
    let cw = (r.width() - gap * 4.0) / 5.0;
    let mem_pct = if snap.total_ram > 0 { snap.used_ram as f32 / snap.total_ram as f32 * 100.0 } else { 0.0 };
    let dr: Vec<f32> = hw.disk_r_hist.iter().map(|&v| v as f32).collect();
    let dw: Vec<f32> = hw.disk_w_hist.iter().map(|&v| v as f32).collect();
    let ni: Vec<f32> = hw.net_in_hist.iter().map(|&v| v as f32).collect();
    let no: Vec<f32> = hw.net_out_hist.iter().map(|&v| v as f32).collect();
    let phase_p = phase(snap.sampled_at, crate::taskprefs::get().refresh_secs as f32);
    let phase_h = phase(hw.sampled_at, crate::taskprefs::get().refresh_secs as f32);
    let empty_hist: Vec<f32> = Vec::new();
    for i in 0..5 {
        let cr = Rect::from_min_size(pos2(r.left() + i as f32 * (cw + gap), r.top()), vec2(cw, r.height()));
        card(&p, cr, t, None);
        let (name, value, sub, color, hist) = match i {
            0 => ("CPU", format!("{:.0}%", snap.total_cpu), format!("{} MHz", hw.cpu.freq_mhz), CHART_CPU, &snap.cpu_hist),
            1 => ("内存", format!("{:.1}/{:.1} GB", snap.used_ram as f64 / 1_073_741_824.0, snap.total_ram as f64 / 1_073_741_824.0), format!("{mem_pct:.0}%"), CHART_MEM, &snap.mem_hist),
            2 => ("磁盘", fmt_rate(hw.disks.iter().map(|x| x.read_bps).sum()), format!("写 {}", fmt_rate(hw.disks.iter().map(|x| x.write_bps).sum())), CHART_DISK, &dr),
            3 => ("网络", fmt_rate(hw.nics.iter().map(|x| x.recv_bps).sum()), format!("发 {}", fmt_rate(hw.nics.iter().map(|x| x.send_bps).sum())), CHART_NET, &ni),
            _ => ("GPU", hw.gpus.first().map(|g| fit(&p, &g.name, 15.0, cw - 20.0)).unwrap_or_else(|| "不可用".into()), format!("{} 个设备", hw.gpus.len()), CHART_GPU, &empty_hist),
        };
        text(&p, pos2(cr.left() + 10.0, cr.top() + 14.0), Align2::LEFT_CENTER, name, 10.5, t.text_faint);
        text(&p, pos2(cr.right() - 10.0, cr.top() + 14.0), Align2::RIGHT_CENTER, &sub, 9.5, t.text_faint);
        text(&p, pos2(cr.left() + 10.0, cr.top() + 36.0), Align2::LEFT_CENTER, &value, 17.0, color);
        let plot = Rect::from_min_max(pos2(cr.left() + 7.0, cr.top() + 49.0), pos2(cr.right() - 7.0, cr.bottom() - 6.0));
        if i < 4 {
            let max = match i { 0 => 100.0, 1 => 100.0, _ => hist.iter().copied().fold(1024.0, f32::max).max(1024.0) };
            sparkline(&p, plot, hist, color, max, if i < 2 { phase_p } else { phase_h }, false);
            if i == 2 && !dw.is_empty() { sparkline(&p, plot, &dw, anim::dim(color, 0.55), max, phase_h, false); }
            if i == 3 && !no.is_empty() { sparkline(&p, plot, &no, anim::dim(color, 0.55), max, phase_h, false); }
        } else {
            p.rect_filled(plot, CornerRadius::same(4), t.list_bg);
            text(&p, plot.center(), Align2::CENTER_CENTER, "利用率暂缺", 9.5, t.text_faint);
        }
    }
}

fn draw_toolbar(d: &mut Draw, ui: &Ui, r: Rect, view: ProcView, hide_system: bool, detail: bool, _sort: Sort, _desc: bool) {
    let t = d.theme;
    let p = ui.painter();
    let mut x = r.left();
    for mode in [ProcView::Apps, ProcView::Tree, ProcView::List] {
        let br = Rect::from_min_size(pos2(x, r.top() + 2.0), vec2(78.0, 26.0));
        let on = mode == view;
        let resp = ui.interact(br, ui.id().with(("argus-proc-mode", mode.label())), Sense::click());
        let hv = fade(d.ctx, ("argus-proc-mode-h", mode.label()), resp.hovered() && !on, anim::HOVER);
        p.rect_filled(br, CornerRadius::same(5), if on { t.row_selected } else { anim::mix(t.control_bg, t.control_hover, hv) });
        p.rect_stroke(br, CornerRadius::same(5), Stroke::new(1.0_f32, if on { t.accent } else { t.control_border }), egui::StrokeKind::Inside);
        text(&p, br.center(), Align2::CENTER_CENTER, mode.label(), 10.5, if on { t.text } else { t.text_sub });
        if released_r(d, &resp) { save(d.ctx, "argus-proc-view", mode); }
        x += 84.0;
    }
    let hide = Rect::from_min_size(pos2(x + 6.0, r.top() + 2.0), vec2(112.0, 26.0));
    if icon_button(d, ui, hide, MonoIcon::EyeOff, "隐藏系统进程", hide_system) {
        crate::taskprefs::update(|p| p.hide_system = !p.hide_system);
    }
    let right = Rect::from_min_size(pos2(r.right() - 30.0, r.top() + 2.0), vec2(28.0, 26.0));
    if icon_button(d, ui, right, MonoIcon::PanelRight, "详细信息面板", detail) {
        save(d.ctx, "argus-proc-detail", !detail);
    }
}

fn columns(width: f32) -> [(&'static str, f32); 6] {
    let fixed = 58.0 + 62.0 + 84.0 + 86.0 + 108.0;
    let name = (width - fixed - 12.0).max(120.0);
    [("名称", name), ("PID", 58.0), ("CPU", 62.0), ("内存", 84.0), ("磁盘", 86.0), ("用户", 108.0)]
}

impl Sort {
    fn index(self) -> usize {
        match self { Self::Name => 0, Self::Pid => 1, Self::Cpu => 2, Self::Mem => 3, Self::Disk => 4, Self::SortUser => 5 }
    }
    fn from_index(i: usize) -> Self {
        match i { 0 => Self::Name, 1 => Self::Pid, 2 => Self::Cpu, 3 => Self::Mem, 4 => Self::Disk, _ => Self::SortUser }
    }
}

fn compare(a: &ProcInfo, b: &ProcInfo, sort: Sort, desc: bool) -> std::cmp::Ordering {
    let o = match sort {
        Sort::Name => a.name.cmp(&b.name), Sort::Pid => a.pid.cmp(&b.pid),
        Sort::Cpu => a.cpu.partial_cmp(&b.cpu).unwrap_or(std::cmp::Ordering::Equal),
        Sort::Mem => a.mem.cmp(&b.mem), Sort::Disk => a.io_rate.cmp(&b.io_rate),
        Sort::SortUser => a.user.cmp(&b.user),
    };
    if desc { o.reverse() } else { o }
}

fn build_rows(mut procs: Vec<ProcInfo>, view: ProcView, sort: Sort, desc: bool,
              collapsed: &HashSet<String>, expanded: &HashSet<String>, searching: bool) -> Vec<Row> {
    procs.sort_by(|a, b| compare(a, b, sort, desc));
    match view {
        ProcView::List => procs.into_iter().map(|p| Row::Proc(p, 0)).collect(),
        ProcView::Apps => {
            let mut groups: HashMap<String, Vec<ProcInfo>> = HashMap::new();
            for p in procs {
                let key = if p.path.is_empty() { p.name.to_ascii_lowercase() } else { p.path.to_ascii_lowercase() };
                groups.entry(key).or_default().push(p);
            }
            let mut keys: Vec<_> = groups.keys().cloned().collect();
            keys.sort_by(|a, b| if sort == Sort::Name && desc { b.cmp(a) } else { a.cmp(b) });
            let mut out = Vec::new();
            for key in keys {
                let items = groups.remove(&key).unwrap();
                let label = items[0].name.clone();
                let count = items.len();
                let cpu: f32 = items.iter().map(|p| p.cpu).sum();
                let mem = items.iter().map(|p| p.mem).sum();
                out.push(Row::Group { key: format!("app:{key}"), label, count, cpu, mem });
                if searching || !collapsed.contains(&format!("app:{key}")) {
                    out.extend(items.into_iter().map(|p| Row::Proc(p, 1)));
                }
            }
            out
        }
        ProcView::Tree => {
            let pids: HashSet<u32> = procs.iter().map(|p| p.pid).collect();
            let mut kids: HashMap<u32, Vec<ProcInfo>> = HashMap::new();
            for p in &procs { kids.entry(p.ppid).or_default().push(p.clone()); }
            let roots: Vec<ProcInfo> = procs.iter().filter(|p| p.ppid == 0 || !pids.contains(&p.ppid)).cloned().collect();
            let mut out = Vec::new();
            let mut seen = HashSet::new();
            for root in roots {
                push_tree(root, 0, &kids, expanded, searching, sort, desc, &mut seen, &mut out);
            }
            out
        }
    }
}

fn push_tree(p: ProcInfo, depth: u8, kids: &HashMap<u32, Vec<ProcInfo>>, expanded: &HashSet<String>,
             searching: bool, sort: Sort, desc: bool, seen: &mut HashSet<u32>, out: &mut Vec<Row>) {
    if depth > 12 || !seen.insert(p.pid) { return; }
    let key = format!("p:{}", p.pid);
    out.push(Row::Proc(p.clone(), depth));
    if searching || expanded.contains(&key) {
        if let Some(mut children) = kids.get(&p.pid).cloned() {
            children.sort_by(|a, b| compare(a, b, sort, desc));
            for child in children { push_tree(child, depth + 1, kids, expanded, searching, sort, desc, seen, out); }
        }
    }
}

fn draw_proc_cells(d: &Draw, ui: &mut Ui, r: Rect, p: &ProcInfo, depth: u8, view: ProcView, _sort: Sort,
                   cols: &[(&str, f32); 6], expanded: &mut HashSet<String>) {
    let t = d.theme;
    let painter = ui.painter().clone();
    let values = [p.name.clone(), p.pid.to_string(), format!("{:.1}%", p.cpu), fmt_bytes(p.mem), fmt_rate(p.io_rate), p.user.clone()];
    let mut x = r.left();
    for (i, (_, w)) in cols.iter().enumerate() {
        let cell = Rect::from_min_size(pos2(x, r.top()), vec2(*w, ROW_H));
        if i == 0 {
            let indent = depth as f32 * 15.0;
            let mut lead = 0.0;
            if view == ProcView::Tree {
                let key = format!("p:{}", p.pid);
                let er = Rect::from_center_size(pos2(cell.left() + 10.0 + indent, cell.center().y), vec2(13.0, 13.0));
                text(&painter, er.center(), Align2::CENTER_CENTER,
                     if expanded.contains(&key) { "▾" } else { "▸" }, 10.0, t.text_sub);
                let eresp = ui.interact(er, ui.id().with(("argus-proc-expand", p.pid)), Sense::click());
                if released_r(d, &eresp) {
                    if !expanded.remove(&key) { expanded.insert(key); }
                    save(d.ctx, "argus-proc-expanded", expanded.clone());
                }
                lead = 14.0;
            }
            let ir = Rect::from_center_size(pos2(cell.left() + 18.0 + indent + lead, cell.center().y), vec2(16.0, 16.0));
            if let Some(tex) = p.icon.as_ref().and_then(|data| icon_texture(d.ctx, &format!("{}:{}", p.pid, p.path), data)) {
                painter.image(tex.id(), ir, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
            } else {
                painter.rect_filled(ir, CornerRadius::same(3), t.control_bg);
            }
            let tx = cell.left() + 30.0 + indent + lead;
            text(&painter, pos2(tx, cell.center().y), Align2::LEFT_CENTER,
                 &fit(&painter, &values[i], 11.5, (cell.right() - 6.0 - tx).max(12.0)), 11.5,
                 if p.critical { t.danger } else { t.text });
        } else {
            let right = i != 5;
            text(&painter, pos2(if right { cell.right() - 7.0 } else { cell.left() + 7.0 }, cell.center().y),
                 if right { Align2::RIGHT_CENTER } else { Align2::LEFT_CENTER },
                 &fit(&painter, &values[i], 11.0, cell.width() - 14.0), 11.0, t.text_sub);
        }
        x += *w;
    }
}

fn icon_texture(ctx: &egui::Context, key: &str, data: &Arc<(Vec<u8>, u32, u32)>) -> Option<egui::TextureHandle> {
    let cached = ctx.data(|m| m.get_temp::<HashMap<String, Option<egui::TextureHandle>>>(Id::new("argus-proc-icons"))
        .and_then(|map| map.get(key).cloned()).flatten());
    if cached.is_some() { return cached; }
    let (rgba, w, h) = data.as_ref();
    if *w == 0 || *h == 0 || rgba.len() < (*w as usize) * (*h as usize) * 4 { return None; }
    let pixels: Vec<Color32> = rgba.as_chunks::<4>().0.iter()
        .map(|c| Color32::from_rgba_unmultiplied(c[0], c[1], c[2], c[3])).collect();
    let tex = ctx.load_texture(format!("argus-proc-{key}"), egui::ColorImage { size: [*w as usize, *h as usize], pixels }, egui::TextureOptions::LINEAR);
    ctx.data_mut(|m| {
        let map: &mut HashMap<String, Option<egui::TextureHandle>> = m.get_temp_mut_or_default(Id::new("argus-proc-icons"));
        map.insert(key.to_owned(), Some(tex.clone()));
    });
    Some(tex)
}

fn draw_detail(d: &mut Draw, ui: &mut Ui, r: Rect, snap: &procman::Snapshot, selected: &HashSet<u32>, confirm: &mut Option<u32>) {
    let t = d.theme;
    let p = ui.painter();
    card(&p, r, t, None);
    let chosen = selected.iter().find_map(|pid| snap.procs.iter().find(|p| p.pid == *pid));
    text(&p, pos2(r.left() + 14.0, r.top() + 20.0), Align2::LEFT_CENTER, "详细信息", 12.5, t.text);
    if let Some(proc) = chosen {
        let rows = [
            ("名称", proc.name.clone()), ("PID", proc.pid.to_string()), ("父进程", proc.ppid.to_string()),
            ("用户", proc.user.clone()), ("优先级", proc.priority.clone()),
            ("效率模式", if proc.efficiency { "开启" } else { "关闭" }.into()),
            ("线程 / 句柄", format!("{} / {}", proc.threads, proc.handles)),
            ("工作集", fmt_bytes(proc.mem)), ("专用提交", fmt_bytes(proc.private_bytes)),
            ("CPU", format!("{:.1}%", proc.cpu)), ("磁盘速率", fmt_rate(proc.io_rate)),
        ];
        let mut y = r.top() + 44.0;
        for (k, v) in rows {
            text(&p, pos2(r.left() + 14.0, y), Align2::LEFT_CENTER, k, 10.5, t.text_faint);
            text(&p, pos2(r.right() - 14.0, y), Align2::RIGHT_CENTER, &fit(&p, &v, 10.5, r.width() * 0.58), 10.5, t.text);
            y += 22.0;
        }
        text(&p, pos2(r.left() + 14.0, y + 4.0), Align2::LEFT_TOP, "文件位置", 10.5, t.text_faint);
        let path = egui::Label::new(egui::RichText::new(if proc.path.is_empty() { "不可用" } else { &proc.path }).size(10.5).color(t.text_sub))
            .wrap();
        ui.put(Rect::from_min_size(pos2(r.left() + 12.0, y + 18.0), vec2(r.width() - 24.0, 44.0)), path);
        let end = Rect::from_min_size(pos2(r.right() - 104.0, r.bottom() - 38.0), vec2(90.0, 26.0));
        if button(d, ui, end, if *confirm == Some(proc.pid) { "确认结束？" } else { "结束进程" }, true, proc.safe_to_end).clicked() && proc.safe_to_end {
            if *confirm == Some(proc.pid) {
                emit(d, Action::EndProcess { pid: proc.pid });
                *confirm = None;
                save(d.ctx, "argus-proc-confirm-end", *confirm);
            } else {
                *confirm = Some(proc.pid);
                save(d.ctx, "argus-proc-confirm-end", *confirm);
            }
        }
    } else {
        text(&p, r.center() + vec2(0.0, -10.0), Align2::CENTER_CENTER, "选择一个进程", 11.5, t.text_faint);
        text(&p, r.center() + vec2(0.0, 12.0), Align2::CENTER_CENTER, "Ctrl+单击可多选", 10.5, t.text_faint);
    }
}

fn draw_actions(d: &mut Draw, ui: &Ui, r: Rect, snap: &procman::Snapshot, selected: &HashSet<u32>, confirm: &mut Option<u32>) {
    let t = d.theme;
    let p = ui.painter();
    p.rect_filled(r, CornerRadius::same(6), t.surface);
    let chosen = selected.iter().find_map(|pid| snap.procs.iter().find(|p| p.pid == *pid));
    let Some(proc) = chosen else {
        text(&p, pos2(r.left() + 12.0, r.center().y), Align2::LEFT_CENTER,
             &format!("{} 个进程 · {} 线程", snap.procs.len(), snap.procs.iter().map(|p| p.threads as u64).sum::<u64>()), 10.5, t.text_faint);
        return;
    };
    let mut x = r.left() + 8.0;
    let end = Rect::from_min_size(pos2(x, r.top() + 2.0), vec2(82.0, 26.0));
    let end_label = if *confirm == Some(proc.pid) { "确认结束？" } else { "结束进程" };
    if button(d, ui, end, end_label, true, proc.safe_to_end).clicked() && proc.safe_to_end {
        if *confirm == Some(proc.pid) {
            emit(d, Action::EndProcess { pid: proc.pid });
            *confirm = None;
            save(d.ctx, "argus-proc-confirm-end", *confirm);
        } else {
            *confirm = Some(proc.pid);
            save(d.ctx, "argus-proc-confirm-end", *confirm);
        }
    }
    x += 88.0;
    let mut action = |label: &str, danger, enabled, act: Action| {
        let br = Rect::from_min_size(pos2(x, r.top() + 2.0), vec2(82.0, 26.0));
        if button(d, ui, br, label, danger, enabled).clicked() && enabled { emit(d, act); }
        x += 88.0;
    };
    action("效率模式", false, !proc.critical, Action::SetProcessEfficiency { pid: proc.pid, enabled: !proc.efficiency });
    action(if proc.priority == "低" { "设为正常" } else { "设为低" }, false, !proc.critical,
           Action::SetProcessPriority { pid: proc.pid, priority: if proc.priority == "低" { "正常".into() } else { "低".into() } });
    action("暂停", false, !proc.critical, Action::SetProcessSuspended { pid: proc.pid, suspended: true });
    action("恢复", false, !proc.critical, Action::SetProcessSuspended { pid: proc.pid, suspended: false });
    let open = Rect::from_min_size(pos2(r.right() - 96.0, r.top() + 2.0), vec2(88.0, 26.0));
    if button(d, ui, open, "打开位置", false, !proc.path.is_empty()).clicked() {
        if let Some(dir) = std::path::Path::new(&proc.path).parent() {
            emit(d, Action::Navigate { leaf: d.active_leaf, path: dir.to_path_buf() });
        }
    }
}
