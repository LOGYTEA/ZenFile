//! Task Manager page — left tab rail (进程 / 详情 / 服务 / 启动应用).
//!
//! All Win32 sampling happens in background modules; this file only paints
//! published snapshots. Widgets are hand-painted with the shell palette and
//! virtual scrolling, so a few hundred services or start-up entries cost the
//! same as a screenful of rows.

#![allow(clippy::too_many_arguments)]

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use egui::{Align2, Color32, CornerRadius, Id, Painter, Rect, Sense, Stroke, TextureHandle, Ui, pos2, vec2};

use super::{Draw, MonoIcon, emit, fit, mono_icon, released_r, text};
use crate::{anim, procman, sysmon, sysservices};
use crate::procman::ProcInfo;
use crate::theme::ROW_H;
use zenfile_core::model::Action;

/// One glyph per Tasks tab, used by the dedicated left-hand navigation rail.
impl TasksTab {
    fn icon(self) -> MonoIcon {
        match self {
            Self::Processes => MonoIcon::AppsList,
            Self::Details => MonoIcon::AppsListDetail,
            Self::Services => MonoIcon::Puzzle,
            Self::Startup => MonoIcon::Clock,
        }
    }
}

/// Draw the dedicated Task Manager navigation in the slot normally occupied
/// by the shell's folder tree. Replaces the old double navigation (folder tree
/// outside + text-only tab rail inside) with a single icon-bearing rail.
pub(super) fn draw_nav(d: &mut Draw, ui: &mut Ui) -> bool {
    let rect = ui.max_rect();
    let t = d.theme;
    let p = ui.painter().clone();
    let tab: TasksTab = temp(d.ctx, ID_TAB, TasksTab::Processes);

    mono_icon(d, &p, MonoIcon::HardDrive,
              Rect::from_min_size(pos2(rect.left() + 16.0, rect.top() + 18.0), vec2(20.0, 20.0)),
              t.text);
    text(&p, pos2(rect.left() + 44.0, rect.top() + 28.0), Align2::LEFT_CENTER,
         "任务管理器", 13.0, t.text);
    p.line_segment(
        [pos2(rect.left() + 12.0, rect.top() + 52.0),
         pos2(rect.right() - 12.0, rect.top() + 52.0)],
        Stroke::new(1.0_f32, t.border));

    let items = [TasksTab::Processes, TasksTab::Details, TasksTab::Services, TasksTab::Startup];
    let h = 44.0;
    let gap = 6.0;
    for (i, item) in items.iter().enumerate() {
        let r = Rect::from_min_size(
            pos2(rect.left() + 10.0, rect.top() + 68.0 + i as f32 * (h + gap)),
            vec2(rect.width() - 20.0, h));
        let resp = ui.interact(r, ui.id().with(("tasks-nav", i)), Sense::click());
        let on = *item == tab;
        let hov = anim::fade(d.ctx, ("tasks-nav-hover", i), resp.hovered() && !on, anim::HOVER);
        let sel = anim::fade(d.ctx, ("tasks-nav-sel", i), on, anim::NORMAL);
        if sel > 0.001 || hov > 0.001 {
            p.rect_filled(r, CornerRadius::same(8),
                          anim::mix(anim::dim(t.row_hover, hov), t.row_selected, sel));
        }
        if on {
            let bar = Rect::from_min_size(pos2(r.left(), r.center().y - 12.0), vec2(3.0, 24.0));
            p.rect_filled(bar, CornerRadius::same(2), t.accent);
        }
        mono_icon(d, &p, item.icon(),
                  Rect::from_min_size(pos2(r.left() + 14.0, r.center().y - 9.0), vec2(18.0, 18.0)),
                  if on { t.accent } else { t.text_sub });
        text(&p, pos2(r.left() + 42.0, r.center().y), Align2::LEFT_CENTER,
             item.label(), 12.5, if on { t.text } else { t.text_sub });
        if released_r(d, &resp) {
            save(d.ctx, ID_TAB, *item);
            d.ctx.request_repaint();
        }
    }
    true
}

#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum TasksTab {
    #[default]
    Processes,
    Details,
    Services,
    Startup,
}

impl TasksTab {
    fn label(self) -> &'static str {
        match self {
            Self::Processes => "进程",
            Self::Details => "详情",
            Self::Services => "服务",
            Self::Startup => "启动应用",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
#[derive(Default)]
enum ProcView {
    List,
    #[default]
    ByName,
    ByType,
    ByParent,
}


impl ProcView {
    fn label(self) -> &'static str {
        match self {
            Self::List => "列表",
            Self::ByName => "按名称",
            Self::ByType => "按类型",
            Self::ByParent => "按父进程",
        }
    }
}

enum ProcRow {
    Group { key: String, label: String, count: usize, depth: u8 },
    Proc { proc: ProcInfo, depth: u8 },
}

#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum SortKey {
    Name,
    Pid,
    #[default]
    Cpu,
    Mem,
    Io,
    User,
}

impl SortKey {
    fn label(self) -> &'static str {
        match self {
            Self::Name => "名称",
            Self::Pid => "PID",
            Self::Cpu => "CPU",
            Self::Mem => "内存",
            Self::Io => "磁盘",
            Self::User => "用户名",
        }
    }
}

const ID_TAB: &str = "zf-tasks-tab";
const ID_Q: &str = "zf-tasks-query";
const ID_Q_SVC: &str = "zf-tasks-query-svc";
const ID_Q_START: &str = "zf-tasks-query-start";
const ID_SORT: &str = "zf-tasks-sort";
const ID_DESC: &str = "zf-tasks-desc";
const ID_SEL: &str = "zf-tasks-sel";
const ID_CONFIRM: &str = "zf-tasks-confirm";
const ID_SCROLL: &str = "zf-tasks-scroll";
const ID_DETAIL_SCROLL: &str = "zf-tasks-detail-scroll";
const ID_SVC_SEL: &str = "zf-tasks-svc-sel";
const ID_SVC_CONFIRM: &str = "zf-tasks-svc-confirm";
const ID_SVC_SCROLL: &str = "zf-tasks-svc-scroll";
const ID_START_SEL: &str = "zf-tasks-start-sel";
const ID_START_CONFIRM: &str = "zf-tasks-start-confirm";
const ID_START_SCROLL: &str = "zf-tasks-start-scroll";
/// Per-device chart colors echoing Argus: CPU cyan, memory violet,
/// disk amber, network green. Kept as fixed accents, independent of theme.
const CHART_CPU: Color32 = Color32::from_rgb(0x4C, 0xC9, 0xD6);
const CHART_MEM: Color32 = Color32::from_rgb(0x9B, 0x8C, 0xE8);
const CHART_DISK: Color32 = Color32::from_rgb(0xE5, 0xA8, 0x4C);
const CHART_NET: Color32 = Color32::from_rgb(0x5F, 0xC9, 0x8A);

const ID_PROC_VIEW: &str = "zf-tasks-proc-view";
const ID_COLLAPSED: &str = "zf-tasks-proc-collapsed";
const ID_EXPANDED: &str = "zf-tasks-proc-expanded";
const ID_ICONS: &str = "zf-tasks-proc-icons";

fn fmt_bytes(b: u64) -> String {
    const U: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    if b < 1024 { return format!("{b} B"); }
    let mut v = b as f64;
    let mut i = 0usize;
    while v >= 1024.0 && i < 4 { v /= 1024.0; i += 1; }
    format!("{v:.1} {}", U[i])
}

fn fmt_rate(b: u64) -> String {
    if b == 0 { "0 B/s".into() } else { format!("{}/s", fmt_bytes(b)) }
}

fn fmt_link(b: u64) -> String {
    if b == 0 { "不可用".into() } else { format!("{} Mbps", b / 1_000_000) }
}

/// 折线相对采样时刻的平移进度（0..1）。Argus 的曲线按刷新率连续流动，
/// 而不是每秒采样时跳一格：把 phase 当成一个采样点距的分数偏移，曲线
/// 每个渲染帧平滑左移，下一采样到来时刚好对齐，视觉上无跳变。
fn spark_phase(sampled_at: Option<std::time::Instant>, interval_secs: f32) -> f32 {
    let Some(at) = sampled_at else { return 0.0; };
    if interval_secs <= 0.0 { return 0.0; }
    (at.elapsed().as_secs_f32() / interval_secs).clamp(0.0, 1.0)
}

/// 动态纵轴上限：取历史最大值并留一点余量，让小幅波动也看得见形状。
fn spark_max(hist: &[f32], floor: f32) -> f32 {
    let peak = hist.iter().copied().fold(0.0_f32, f32::max);
    peak.max(floor) * 1.15
}

/// 纵轴范围 (lo, hi)。零基线的序列（磁盘/网络）从 0 起，0 本身有意义；
/// 围绕非零基线小幅波动的序列（CPU 9%、内存 83%）把范围收窄到数据起伏区间，
/// 否则 9%±1% 的变化在 0..100 坐标里只有 1% 线高，看起来是一条死线——
/// 这正是 Argus 曲线始终在流动、而旧实现看起来静止的根本差别。
/// 至少保留 `min_span` 的跨度，避免数据完全恒定时把噪声放大成剧烈抖动。
fn spark_range(hist: &[f32], floor: f32, zero_based: bool, min_span: f32) -> (f32, f32) {
    if hist.is_empty() {
        return (0.0, floor.max(1.0));
    }
    let lo_data = hist.iter().copied().fold(f32::MAX, f32::min);
    let hi_data = hist.iter().copied().fold(f32::MIN, f32::max);
    if zero_based {
        return (0.0, spark_max(hist, floor));
    }
    let span = (hi_data - lo_data).max(min_span);
    let mid = (hi_data + lo_data) * 0.5;
    let lo = (mid - span * 0.75).min(lo_data - span * 0.15);
    let hi = (mid + span * 0.75).max(hi_data + span * 0.15);
    (lo, hi.max(lo + min_span))
}

/// 画一条连续流动的迷你折线。hist 由旧到新，phase 把整条曲线左移一段，
/// 右侧补一个外推点保证充满卡片宽度（超出的部分由 clip 裁掉）。
fn sparkline(p: &Painter, r: Rect, hist: &[f32], lo: f32, hi: f32, color: Color32,
             phase: f32, t: crate::theme::Theme) {
    p.rect_filled(r, CornerRadius::same(4), anim::dim(t.list_bg, 0.6));
    if hist.len() < 2 { return; }
    let inner = r.shrink2(vec2(3.0, 3.0));
    let n = hist.len() as f32;
    let dx = inner.width() / (n - 1.0).max(1.0);
    let clip = p.with_clip_rect(r);
    let denom = (hi - lo).max(0.0001);
    // 右侧外推点：用最后一个值续到当前时刻，消除 phase 造成的右侧空白。
    let mut pts: Vec<egui::Pos2> = hist.iter().enumerate().map(|(i, v)| {
        let x = inner.left() + (i as f32 - phase) * dx;
        let y = inner.bottom() - ((v - lo) / denom).clamp(0.0, 1.0) * inner.height();
        pos2(x, y)
    }).collect();
    let last = *pts.last().unwrap();
    pts.push(pos2(last.x + dx, last.y));
    // Argus 用细线条 sparkline，不是填充面积块；只保留描边线。
    for w in pts.windows(2) {
        clip.line_segment([w[0], w[1]], Stroke::new(1.5_f32, color));
    }
}

/// Same as sparkline but draws a second series on top without a fill, used for
/// read/write and in/out pairs where both directions matter at a glance.
fn sparkline_pair(p: &Painter, r: Rect, a: &[f32], b: &[f32], lo: f32, hi: f32,
                  color_a: Color32, color_b: Color32, phase: f32,
                  t: crate::theme::Theme) {
    sparkline(p, r, a, lo, hi, color_a, phase, t);
    if b.len() < 2 { return; }
    let inner = r.shrink2(vec2(3.0, 3.0));
    let dx = inner.width() / (b.len() as f32 - 1.0).max(1.0);
    let clip = p.with_clip_rect(r);
    let denom = (hi - lo).max(0.0001);
    let mut pts: Vec<egui::Pos2> = b.iter().enumerate().map(|(i, v)| {
        let x = inner.left() + (i as f32 - phase) * dx;
        let y = inner.bottom() - ((v - lo) / denom).clamp(0.0, 1.0) * inner.height();
        pos2(x, y)
    }).collect();
    let last = *pts.last().unwrap();
    pts.push(pos2(last.x + dx, last.y));
    for w in pts.windows(2) {
        clip.line_segment([w[0], w[1]], Stroke::new(1.4_f32, color_b));
    }
}

fn temp<T: Clone + Send + Sync + 'static>(ctx: &egui::Context, id: &str, default: T) -> T {
    ctx.data(|m| m.get_temp::<T>(Id::new(id)).unwrap_or(default))
}

fn save<T: Clone + Send + Sync + 'static>(ctx: &egui::Context, id: &str, value: T) {
    ctx.data_mut(|m| m.insert_temp(Id::new(id), value));
}

fn proc_type(e: &ProcInfo) -> &'static str {
    let path = e.path.to_ascii_lowercase();
    if e.critical || e.ppid == 0 || e.ppid == 4 || path.starts_with("c:\\windows") {
        "系统进程"
    } else if path.contains("program files") {
        "应用"
    } else {
        "后台进程"
    }
}

fn compare_proc(a: &ProcInfo, b: &ProcInfo, sort: SortKey, desc: bool) -> std::cmp::Ordering {
    let ord = match sort {
        SortKey::Name => a.name.cmp(&b.name),
        SortKey::Pid => a.pid.cmp(&b.pid),
        SortKey::Cpu => a.cpu.partial_cmp(&b.cpu).unwrap_or(std::cmp::Ordering::Equal),
        SortKey::Mem => a.mem.cmp(&b.mem),
        SortKey::Io => a.io_rate.cmp(&b.io_rate),
        SortKey::User => a.user.cmp(&b.user),
    };
    if desc { ord.reverse() } else { ord }
}

fn push_proc_children(
    parent: u32, depth: u8, by_parent: &HashMap<u32, Vec<ProcInfo>>,
    visited: &mut HashSet<u32>, expanded: &HashSet<String>,
    sort: SortKey, desc: bool, out: &mut Vec<ProcRow>,
) {
    if depth > 12 { return; }
    let Some(kids) = by_parent.get(&parent) else { return; };
    let mut kids = kids.clone();
    kids.sort_by(|a, b| compare_proc(a, b, sort, desc));
    for kid in kids {
        if !visited.insert(kid.pid) { continue; }
        let key = format!("p:{}", kid.pid);
        out.push(ProcRow::Proc { proc: kid.clone(), depth });
        if expanded.contains(&key) {
            push_proc_children(kid.pid, depth + 1, by_parent, visited, expanded,
                               sort, desc, out);
        }
    }
}

fn build_proc_rows(
    mut procs: Vec<ProcInfo>, view: ProcView, sort: SortKey, desc: bool,
    collapsed: &HashSet<String>, expanded: &HashSet<String>,
) -> Vec<ProcRow> {
    procs.sort_by(|a, b| compare_proc(a, b, sort, desc));
    match view {
        ProcView::List => procs.into_iter()
            .map(|proc| ProcRow::Proc { proc, depth: 0 }).collect(),
        ProcView::ByName => {
            let mut groups: HashMap<String, Vec<ProcInfo>> = HashMap::new();
            for p in procs {
                groups.entry(p.name.to_ascii_lowercase()).or_default().push(p);
            }
            let mut keys: Vec<String> = groups.keys().cloned().collect();
            keys.sort();
            let mut out = Vec::new();
            for key in keys {
                let items = &groups[&key];
                let gkey = format!("n:{key}");
                let label = items[0].name.clone();
                out.push(ProcRow::Group { key: gkey.clone(), label, count: items.len(), depth: 0 });
                if !collapsed.contains(&gkey) {
                    for p in items {
                        out.push(ProcRow::Proc { proc: p.clone(), depth: 1 });
                    }
                }
            }
            out
        }
        ProcView::ByType => {
            let mut groups: HashMap<&'static str, Vec<ProcInfo>> = HashMap::new();
            for p in procs { groups.entry(proc_type(&p)).or_default().push(p); }
            let mut out = Vec::new();
            for label in ["应用", "后台进程", "系统进程"] {
                let Some(items) = groups.get(label) else { continue; };
                let gkey = format!("t:{label}");
                out.push(ProcRow::Group { key: gkey.clone(), label: label.into(), count: items.len(), depth: 0 });
                if !collapsed.contains(&gkey) {
                    for p in items {
                        out.push(ProcRow::Proc { proc: p.clone(), depth: 1 });
                    }
                }
            }
            out
        }
        ProcView::ByParent => {
            let pids: HashSet<u32> = procs.iter().map(|p| p.pid).collect();
            let mut by_parent: HashMap<u32, Vec<ProcInfo>> = HashMap::new();
            for p in &procs { by_parent.entry(p.ppid).or_default().push(p.clone()); }
            let mut roots: Vec<ProcInfo> = procs.into_iter()
                .filter(|p| p.ppid == 0 || !pids.contains(&p.ppid)).collect();
            roots.sort_by(|a, b| compare_proc(a, b, sort, desc));
            let mut out = Vec::new();
            let mut visited = HashSet::new();
            for root in roots {
                if !visited.insert(root.pid) { continue; }
                let key = format!("p:{}", root.pid);
                out.push(ProcRow::Proc { proc: root.clone(), depth: 0 });
                if expanded.contains(&key) {
                    push_proc_children(root.pid, 1, &by_parent, &mut visited,
                                       expanded, sort, desc, &mut out);
                }
            }
            out
        }
    }
}

fn icon_texture(
    ctx: &egui::Context, key: &str, data: &Arc<(Vec<u8>, u32, u32)>,
) -> Option<TextureHandle> {
    // `Context::data_mut` and `Context::load_texture` both take the same
    // internal WRITE lock. Nesting them deadlocks the whole UI thread.
    let cached = ctx.data(|m| {
        m.get_temp::<HashMap<String, Option<TextureHandle>>>(Id::new(ID_ICONS))
            .and_then(|map| map.get(key).cloned())
            .flatten()
    });
    if cached.is_some() { return cached; }

    let (rgba, w, h) = data.as_ref();
    if *w == 0 || *h == 0 || rgba.len() < (*w as usize) * (*h as usize) * 4 {
        ctx.data_mut(|m| {
            let map: &mut HashMap<String, Option<TextureHandle>> =
                m.get_temp_mut_or_default(Id::new(ID_ICONS));
            map.insert(key.to_owned(), None);
        });
        return None;
    }
    let pixels: Vec<Color32> = rgba.as_chunks::<4>().0.iter()
        .map(|c| Color32::from_rgba_unmultiplied(c[0], c[1], c[2], c[3]))
        .collect();
    let tex = ctx.load_texture(
        format!("zf-proc-{key}"),
        egui::ColorImage { size: [*w as usize, *h as usize], pixels },
        egui::TextureOptions::LINEAR);
    ctx.data_mut(|m| {
        let map: &mut HashMap<String, Option<TextureHandle>> =
            m.get_temp_mut_or_default(Id::new(ID_ICONS));
        map.insert(key.to_owned(), Some(tex.clone()));
    });
    Some(tex)
}

pub(super) fn draw(d: &mut Draw, ui: &mut Ui, rect: Rect) {
    if rect.width() < 420.0 || rect.height() < 200.0 { return; }
    let tab: TasksTab = temp(d.ctx, ID_TAB, TasksTab::Processes);
    // Navigation moved to the outer left dock (draw_nav); no inner rail and no
    // duplicated title/refresh header here — the command bar owns the refresh.
    match tab {
        TasksTab::Processes => draw_processes(d, ui, rect),
        TasksTab::Details => draw_details(d, ui, rect),
        TasksTab::Services => draw_services(d, ui, rect),
        TasksTab::Startup => draw_startup(d, ui, rect),
    }
}

fn button(d: &Draw, ui: &Ui, r: Rect, label: &str, danger: bool, enabled: bool) -> egui::Response {
    let t = d.theme;
    let p = ui.painter().clone();
    let resp = ui.interact(r, ui.id().with(("tasks-btn", label, r.min.x as u32)), Sense::click());
    let hov = anim::fade(d.ctx, ("tasks-btn-hover", label), resp.hovered() && enabled, anim::HOVER);
    let base = if danger {
        if enabled { anim::dim(t.danger, 0.16) } else { t.control_bg }
    } else { t.control_bg };
    p.rect_filled(r, CornerRadius::same(6), anim::mix(base, t.control_hover, hov));
    p.rect_stroke(r, CornerRadius::same(6),
                  Stroke::new(1.0_f32, if danger && enabled {
                      anim::dim(t.danger, 0.6)
                  } else { t.control_border }), egui::StrokeKind::Inside);
    text(&p, r.center(), Align2::CENTER_CENTER, label, 11.0,
         if danger && enabled { t.danger } else if enabled { t.text } else { t.text_faint });
    resp
}

fn search_box(d: &Draw, ui: &mut Ui, r: Rect, id: &str, placeholder: &str, query: &mut String) {
    let t = d.theme;
    let p = ui.painter().clone();
    p.rect_filled(r, CornerRadius::same(6), t.control_bg);
    p.rect_stroke(r, CornerRadius::same(6), Stroke::new(1.0_f32, t.control_border),
                  egui::StrokeKind::Inside);
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(r).id_salt(id));
    let _ = child.add(
        egui::TextEdit::singleline(query)
            .hint_text(placeholder)
            .font(egui::FontId::new(11.5, egui::FontFamily::Proportional))
            .text_color(t.text)
            .frame(false)
            .margin(egui::vec2(12.0, 7.0)),
    );
}

// ---------------------------------------------------------------------------
// 进程
// ---------------------------------------------------------------------------

fn draw_processes(d: &mut Draw, ui: &mut Ui, rect: Rect) {
    let t = d.theme;
    let p = ui.painter().clone();
    let snap = procman::snapshot().unwrap_or_default();
    // Filtering uses the address bar's existing search box — no extra field.
    let query = d.search.clone();
    let sort: SortKey = temp(d.ctx, ID_SORT, SortKey::Cpu);
    let desc: bool = temp(d.ctx, ID_DESC, false);
    let selected: Option<u32> = d.ctx.data(|m| m.get_temp::<Option<u32>>(Id::new(ID_SEL)).flatten());
    let confirm: Option<u32> = d.ctx.data(|m| m.get_temp::<Option<u32>>(Id::new(ID_CONFIRM)).flatten());
    let view: ProcView = temp(d.ctx, ID_PROC_VIEW, ProcView::default());
    let collapsed: HashSet<String> = temp(d.ctx, ID_COLLAPSED, HashSet::new());
    let expanded: HashSet<String> = temp(d.ctx, ID_EXPANDED, HashSet::new());
    let gap = 8.0;
    let mut y = rect.top() + gap;

    // Argus-style header: a row of hardware cards, each with a live sparkline.
    let hw = sysmon::snapshot().unwrap_or_default();
    let threads: u64 = snap.procs.iter().map(|x| x.threads as u64).sum();
    let mem_pct = if snap.total_ram > 0 {
        snap.used_ram as f32 / snap.total_ram as f32 * 100.0 } else { 0.0 };
    let disk_read: u64 = hw.disks.iter().map(|x| x.read_bps).sum();
    let disk_write: u64 = hw.disks.iter().map(|x| x.write_bps).sum();
    let net_in: u64 = hw.nics.iter().map(|x| x.recv_bps).sum();
    let net_out: u64 = hw.nics.iter().map(|x| x.send_bps).sum();

    // 折线流动相位：CPU/内存用 procman 的采样时刻，其余用 sysmon 的。
    let proc_phase = spark_phase(snap.sampled_at, 1.0);
    let hw_phase = spark_phase(hw.sampled_at, 1.0);

    let card_h = 96.0;
    let cell = (rect.width() - gap * 4.0) / 5.0;
    let cpu_h: Vec<f32> = snap.cpu_hist.clone();
    let mem_h: Vec<f32> = snap.mem_hist.clone();
    let dr_h: Vec<f32> = hw.disk_r_hist.iter().map(|&v| v as f32).collect();
    let dw_h: Vec<f32> = hw.disk_w_hist.iter().map(|&v| v as f32).collect();
    let ni_h: Vec<f32> = hw.net_in_hist.iter().map(|&v| v as f32).collect();

    for i in 0..5 {
        let r = Rect::from_min_size(
            pos2(rect.left() + i as f32 * (cell + gap), rect.top()),
            vec2(cell, card_h));
        p.rect_filled(r, CornerRadius::same(8), t.surface);
        p.rect_stroke(r, CornerRadius::same(8), Stroke::new(1.0_f32, t.control_border),
                      egui::StrokeKind::Inside);
        let (label, value, sub): (&str, String, String) = match i {
            0 => ("CPU", format!("{:.0}%", snap.total_cpu),
                  format!("{} · {} 核 · {} 线程",
                          if hw.cpu.freq_mhz > 0 { format!("{} MHz", hw.cpu.freq_mhz) }
                          else { "频率不可用".into() }, hw.cpu.physical, hw.cpu.logical)),
            1 => ("内存", format!("{:.1}/{:.1} GB", snap.used_ram as f32 / 1_073_741_824.0,
                                  snap.total_ram as f32 / 1_073_741_824.0),
                  format!("{:.0}% · {} 已用", mem_pct, fmt_bytes(snap.used_ram))),
            2 => ("磁盘", format!("{}/s", fmt_bytes(disk_read)),
                  format!("读 {} · 写 {}/s", fmt_bytes(disk_read), fmt_bytes(disk_write))),
            3 => ("网络", format!("{}/s", fmt_bytes(net_in)),
                  format!("收 {} · 发 {}/s", fmt_bytes(net_in), fmt_bytes(net_out))),
            _ => ("GPU", hw.gpus.first().map(|g| g.name.clone()).unwrap_or_else(|| "不可用".into()),
                  format!("{} 个设备", hw.gpus.len())),
        };
        // 每张卡用各自的设备色（贴近 Argus 的青/紫/黄/绿配色）。
        let col = match i {
            0 => CHART_CPU, 1 => CHART_MEM, 2 => CHART_DISK, 3 => CHART_NET,
            _ => t.text,
        };
        text(&p, pos2(r.left() + 12.0, r.top() + 17.0), Align2::LEFT_CENTER,
             label, 11.0, t.text_faint);
        text(&p, pos2(r.right() - 12.0, r.top() + 17.0), Align2::RIGHT_CENTER,
             &fit(&p, &sub, 9.5, cell * 0.58), 9.5, t.text_faint);
        text(&p, pos2(r.left() + 12.0, r.top() + 42.0), Align2::LEFT_CENTER,
             &fit(&p, &value, 19.0, cell - 24.0), 19.0, col);
        let plot = Rect::from_min_max(
            pos2(r.left() + 8.0, r.top() + 60.0),
            pos2(r.right() - 8.0, r.bottom() - 8.0));
        // CPU/内存围绕非零基线小幅波动：自适应纵轴放大起伏（像 Argus 那样一直动）；
        // 磁盘/网络是零基线速率：从 0 起，0 本身有含义。
        let (cpu_lo, cpu_hi) = spark_range(&cpu_h, 1.0, false, 3.0);
        let (mem_lo, mem_hi) = spark_range(&mem_h, 1.0, false, 2.0);
        let net_out: Vec<f32> = hw.net_out_hist.iter().map(|&v| v as f32).collect();
        let (disk_lo, disk_hi) = spark_range(&dr_h, 1024.0, true, 1024.0);
        let disk_hi = disk_hi.max(spark_max(&dw_h, 1024.0));
        let (net_lo, net_hi) = spark_range(&ni_h, 1024.0, true, 1024.0);
        let net_hi = net_hi.max(spark_max(&net_out, 1024.0));
        match i {
            0 => sparkline(&p, plot, &cpu_h, cpu_lo, cpu_hi, col, proc_phase, t),
            1 => sparkline(&p, plot, &mem_h, mem_lo, mem_hi, col, proc_phase, t),
            2 => sparkline_pair(&p, plot, &dr_h, &dw_h, disk_lo, disk_hi,
                                col, anim::dim(col, 0.55), hw_phase, t),
            3 => sparkline_pair(&p, plot, &ni_h, &net_out, net_lo, net_hi,
                                col, anim::dim(col, 0.55), hw_phase, t),
            // GPU 占用率无公开稳定 API；不画假折线，诚实留空。
            _ => {
                p.rect_filled(plot, CornerRadius::same(4), anim::dim(t.list_bg, 0.6));
                text(&p, plot.center(), Align2::CENTER_CENTER,
                     "占用率不可用", 10.0, t.text_faint);
            }
        }
    }
    // 概况带：进程 / 线程 / 句柄汇总，贴着卡片下沿，进一步抬高信息密度。
    text(&p, pos2(rect.left() + 4.0, rect.top() + card_h + 11.0), Align2::LEFT_CENTER,
         &format!("{} 个进程 · {} 线程 · 后台实时采样", snap.procs.len(), threads),
         10.5, t.text_faint);
    y += card_h + 26.0;

    // 保持折线连续流动：有界节流重绘，采样间隙内推进曲线 phase。
    d.ctx.request_repaint_after(std::time::Duration::from_millis(33));

    // 搜索使用地址栏现成的搜索框（d.search），这里不再画独立搜索框。

    // 分组切换：列表 / 按名称 / 按类型 / 按父进程。
    let modes = [ProcView::List, ProcView::ByName, ProcView::ByType, ProcView::ByParent];
    let bw = 86.0;
    let bh = 26.0;
    for (i, mode) in modes.iter().enumerate() {
        let r = Rect::from_min_size(
            pos2(rect.left() + gap + i as f32 * (bw + 6.0), y), vec2(bw, bh));
        let resp = ui.interact(r, ui.id().with(("tasks-mode", i)), Sense::click());
        let on = *mode == view;
        let hov = anim::fade(d.ctx, ("tasks-mode-hover", i), resp.hovered() && !on, anim::HOVER);
        let base = if on { t.row_selected } else { t.control_bg };
        p.rect_filled(r, CornerRadius::same(5), anim::mix(base, t.control_hover, hov));
        p.rect_stroke(r, CornerRadius::same(5), Stroke::new(1.0_f32,
            if on { t.accent } else { t.control_border }), egui::StrokeKind::Inside);
        text(&p, r.center(), Align2::CENTER_CENTER, mode.label(), 11.0,
             if on { t.text } else { t.text_sub });
        if released_r(d, &resp) {
            save(d.ctx, ID_PROC_VIEW, *mode);
            d.ctx.request_repaint();
        }
    }
    y += bh + gap;

    let detail_h = 50.0;
    let table_top = y + 30.0;
    let table_bottom = rect.bottom() - detail_h - gap;
    if table_bottom <= table_top { return; }
    let table_h = table_bottom - table_top;
    let widths = proc_columns(rect.width());
    let head_r = Rect::from_min_max(pos2(rect.left(), y), pos2(rect.right(), table_top));
    p.rect_filled(head_r, CornerRadius::ZERO, t.list_bg);
    p.line_segment([pos2(head_r.left(), head_r.bottom() - 0.5), pos2(head_r.right(), head_r.bottom() - 0.5)],
                   Stroke::new(1.0_f32, t.border));
    let mut x = rect.left();
    for (key, w) in widths {
        let r = Rect::from_min_size(pos2(x, y), vec2(w, 30.0));
        let resp = ui.interact(r, ui.id().with(("tasks-head", key as u8)), Sense::click());
        let hh = anim::fade(d.ctx, ("tasks-head-h", key as u8), resp.hovered(), anim::HOVER);
        if hh > 0.001 {
            p.rect_filled(r, CornerRadius::same(3), anim::dim(t.row_hover, 0.6 * hh));
        }
        let active = sort == key;
        let label = if active && desc { format!("{} ↓", key.label()) }
                    else if active { format!("{} ↑", key.label()) }
                    else { key.label().into() };
        let right = matches!(key, SortKey::Cpu | SortKey::Mem | SortKey::Io | SortKey::Pid);
        text(&p, pos2(if right { r.right() - 8.0 } else { r.left() + 8.0 }, r.center().y),
             if right { Align2::RIGHT_CENTER } else { Align2::LEFT_CENTER },
             &label, 11.0, if active { t.accent } else { t.text_sub });
        if released_r(d, &resp) {
            if sort == key { save(d.ctx, ID_DESC, !desc); }
            else { save(d.ctx, ID_SORT, key); save(d.ctx, ID_DESC, false); }
            d.ctx.request_repaint();
        }
        x += w;
    }

    let needle = query.trim().to_ascii_lowercase();
    let filtered: Vec<ProcInfo> = snap.procs.into_iter().filter(|e| {
        needle.is_empty() || e.name.to_ascii_lowercase().contains(&needle)
            || e.pid.to_string().contains(&needle)
            || e.user.to_ascii_lowercase().contains(&needle)
    }).collect();
    let parent_pids: HashSet<u32> = filtered.iter()
        .filter(|p| p.ppid != 0).map(|p| p.ppid).collect();
    let rows = build_proc_rows(filtered, view, sort, desc, &collapsed, &expanded);
    let row_n = rows.len();
    let visible = (table_h / ROW_H).floor().max(1.0) as usize;
    let list_r = Rect::from_min_max(pos2(rect.left(), table_top), pos2(rect.right(), table_bottom));
    p.rect_filled(list_r, CornerRadius::ZERO, t.list_bg);
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(list_r).id_salt("tasks-list"));
    let got = egui::ScrollArea::vertical().id_salt(ID_SCROLL)
        .max_height(table_h).auto_shrink([false, false])
        .show(&mut child, |ui| ui.set_min_height((row_n as f32 * ROW_H).max(table_h)));
    // ScrollArea 在布局重建时可能给出负 offset；不钳制会把首行顶到表头上。
    let max_scroll = ((row_n as f32 * ROW_H) - table_h).max(0.0);
    let scroll = got.state.offset.y.clamp(0.0, max_scroll);
    save(d.ctx, ID_SCROLL, scroll);
    let start = (scroll / ROW_H).floor().max(0.0) as usize;
    let end = (start + visible + 1).min(row_n);
    let cols = proc_columns(rect.width());
    for (i, item) in rows.iter().enumerate().take(end).skip(start) {
        let row = Rect::from_min_max(pos2(rect.left(), table_top + i as f32 * ROW_H - scroll),
                                     pos2(rect.right(), table_top + (i + 1) as f32 * ROW_H - scroll));
        if !row.intersects(list_r) { continue; }
        match item {
            ProcRow::Group { key, label, count, depth } => {
                let resp = ui.interact(row, ui.id().with(("tasks-group", key)), Sense::click());
                let gh = anim::fade(d.ctx, ("tasks-group-h", key), resp.hovered(), anim::HOVER);
                if gh > 0.001 {
                    p.rect_filled(row, CornerRadius::same(3), anim::dim(t.row_hover, 0.6 * gh));
                }
                let indent = *depth as f32 * 16.0;
                let arrow = if collapsed.contains(key) { "▸" } else { "▾" };
                text(&p, pos2(row.left() + 8.0 + indent, row.center().y), Align2::LEFT_CENTER,
                     arrow, 11.0, t.text_faint);
                text(&p, pos2(row.left() + 28.0 + indent, row.center().y), Align2::LEFT_CENTER,
                     &fit(&p, label, 12.0, row.width() * 0.5), 12.0, t.text);
                text(&p, pos2(row.right() - 10.0, row.center().y), Align2::RIGHT_CENTER,
                     &format!("{count} 个进程"), 10.5, t.text_faint);
                if released_r(d, &resp) {
                    d.ctx.data_mut(|m| {
                        let set: &mut HashSet<String> = m.get_temp_mut_or_default(Id::new(ID_COLLAPSED));
                        if !set.remove(key) { set.insert(key.clone()); }
                    });
                    d.ctx.request_repaint();
                }
            }
            ProcRow::Proc { proc: e, depth } => {
                let resp = ui.interact(row, ui.id().with(("tasks-row", e.pid, *depth)), Sense::click());
                let mut expand_tapped = false;
                let is_sel = selected == Some(e.pid);
                let hov = anim::fade(d.ctx, ("tasks-row-hover", e.pid), resp.hovered() && !is_sel, anim::HOVER);
                let sel = anim::fade(d.ctx, ("tasks-row-sel", e.pid), is_sel, anim::NORMAL);
                if sel > 0.001 || hov > 0.001 {
                    p.rect_filled(row, CornerRadius::same(3),
                                  anim::mix(anim::dim(t.row_hover, hov), t.row_selected, sel));
                }
                let mut cx = rect.left();
                for (key, w) in cols {
                    let cell = Rect::from_min_size(pos2(cx, row.top()), vec2(w, ROW_H));
                    let value = match key {
                        SortKey::Name => e.name.clone(),
                        SortKey::Pid => e.pid.to_string(),
                        SortKey::Cpu => format!("{:.1}%", e.cpu),
                        SortKey::Mem => fmt_bytes(e.mem),
                        SortKey::Io => fmt_rate(e.io_rate),
                        SortKey::User => e.user.clone(),
                    };
                    let right = matches!(key, SortKey::Cpu | SortKey::Mem | SortKey::Io | SortKey::Pid);
                    let color = if key == SortKey::Name && e.critical { t.danger } else { t.text };
                    if key == SortKey::Name {
                        let indent = *depth as f32 * 16.0;
                        let mut lead = 0.0f32;
                        if view == ProcView::ByParent && parent_pids.contains(&e.pid) {
                            let ekey = format!("p:{}", e.pid);
                            let er = Rect::from_min_size(
                                pos2(cell.left() + 2.0 + indent, cell.center().y - 7.0),
                                vec2(14.0, 14.0));
                            let eresp = ui.interact(er, ui.id().with(("tasks-exp", e.pid)), Sense::click());
                            text(&p, er.center(), Align2::CENTER_CENTER,
                                 if expanded.contains(&ekey) { "▾" } else { "▸" },
                                 10.0, t.text_sub);
                            if released_r(d, &eresp) {
                                expand_tapped = true;
                                d.ctx.data_mut(|m| {
                                    let set: &mut HashSet<String> =
                                        m.get_temp_mut_or_default(Id::new(ID_EXPANDED));
                                    if !set.remove(&ekey) { set.insert(ekey); }
                                });
                                d.ctx.request_repaint();
                            }
                            lead = 14.0;
                        }
                        let ir = Rect::from_min_size(
                            pos2(cell.left() + 6.0 + indent + lead, cell.center().y - 8.0),
                            vec2(16.0, 16.0));
                        let tex = e.icon.as_ref().and_then(|data| {
                            icon_texture(d.ctx, &format!("{}:{}", e.pid, e.path), data)
                        });
                        if let Some(tex) = tex {
                            p.image(tex.id(), ir,
                                    Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                                    Color32::WHITE);
                        } else {
                            p.rect_filled(ir, CornerRadius::same(3), t.control_bg);
                            let initial = e.name.chars().next().unwrap_or('?')
                                .to_ascii_uppercase().to_string();
                            text(&p, ir.center(), Align2::CENTER_CENTER, &initial, 9.0, t.text_faint);
                        }
                        let tx = cell.left() + 28.0 + indent + lead;
                        text(&p, pos2(tx, cell.center().y), Align2::LEFT_CENTER,
                             &fit(&p, &value, 12.0, (cell.right() - 8.0 - tx).max(16.0)),
                             12.0, color);
                    } else {
                        text(&p, pos2(if right { cell.right() - 8.0 } else { cell.left() + 8.0 },
                                      cell.center().y),
                             if right { Align2::RIGHT_CENTER } else { Align2::LEFT_CENTER },
                             &fit(&p, &value, 12.0, cell.width() - 16.0), 12.0, color);
                    }
                    cx += w;
                }
                if released_r(d, &resp) && !expand_tapped {
                    save(d.ctx, ID_SEL, Some(e.pid));
                    d.ctx.data_mut(|m| m.insert_temp::<Option<u32>>(Id::new(ID_CONFIRM), None));
                    // 单击进程直接展示它所在的目录（exe 文件的父文件夹）。
                    if let Some(dir) = process_dir(&e.path) {
                        emit(d, Action::Navigate { leaf: d.active_leaf, path: dir });
                    }
                }
            }
        }
    }

    let det = Rect::from_min_max(pos2(rect.left(), rect.bottom() - detail_h),
                                 pos2(rect.right(), rect.bottom() - gap));
    p.rect_filled(det, CornerRadius::same(8), t.surface);
    p.rect_stroke(det, CornerRadius::same(8), Stroke::new(1.0_f32, t.control_border),
                  egui::StrokeKind::Inside);
    let chosen = rows.iter().find_map(|r| match r {
        ProcRow::Proc { proc, .. } if selected == Some(proc.pid) => Some(proc),
        _ => None,
    });
    if let Some(e) = chosen {
        text(&p, pos2(det.left() + 12.0, det.top() + 15.0), Align2::LEFT_CENTER,
             &fit(&p, &format!("{} (PID {})", e.name, e.pid), 12.0, det.width() * 0.42),
             12.0, t.text);
        text(&p, pos2(det.left() + 12.0, det.top() + 33.0), Align2::LEFT_CENTER,
             &fit(&p, if e.path.is_empty() { "路径不可用" } else { &e.path }, 10.5, det.width() * 0.66),
             10.5, t.text_faint);
        let end_r = Rect::from_min_size(pos2(det.right() - 110.0, det.center().y - 13.0), vec2(98.0, 26.0));
        let can_end = e.safe_to_end && std::process::id() != e.pid;
        let label = if confirm == Some(e.pid) { "确认结束？" } else { "结束任务" };
        if button(d, ui, end_r, label, true, can_end).clicked() && can_end {
            if confirm == Some(e.pid) {
                emit(d, Action::EndProcess { pid: e.pid });
                d.ctx.data_mut(|m| m.insert_temp::<Option<u32>>(Id::new(ID_CONFIRM), None));
                d.ctx.data_mut(|m| m.insert_temp::<Option<u32>>(Id::new(ID_SEL), None));
            } else {
                save(d.ctx, ID_CONFIRM, Some(e.pid));
            }
        }
    } else {
        text(&p, pos2(det.left() + 12.0, det.center().y), Align2::LEFT_CENTER,
             "选择一行查看进程详情", 11.5, t.text_faint);
    }
    if let Some(err) = &snap.error {
        text(&p, pos2(rect.center().x, table_top + table_h * 0.5), Align2::CENTER_CENTER,
             err, 12.0, t.text_sub);
    }
}

fn proc_columns(width: f32) -> [(SortKey, f32); 6] {
    let fixed = 72.0 + 64.0 + 88.0 + 88.0 + 116.0;
    let name = (width - fixed - 16.0).max(120.0);
    [(SortKey::Name, name), (SortKey::Pid, 72.0), (SortKey::Cpu, 64.0),
     (SortKey::Mem, 88.0), (SortKey::Io, 88.0), (SortKey::User, 116.0)]
}

// ---------------------------------------------------------------------------
// 详情（CPU / 内存 / 磁盘 / 显卡 / 网卡 / NPU）
// ---------------------------------------------------------------------------

fn draw_details(d: &mut Draw, ui: &mut Ui, rect: Rect) {
    let t = d.theme;
    let p = ui.painter().clone();
    let snap = sysmon::snapshot().unwrap_or_default();
    let gap = 10.0;
    let mut cards: Vec<(String, Vec<(String, String)>)> = Vec::new();

    cards.push(("处理器".into(), vec![
        ("名称".into(), if snap.cpu.name.is_empty() { "不可用".into() } else { snap.cpu.name.clone() }),
        ("核心 / 线程".into(), format!("{} 核 / {} 线程", snap.cpu.physical, snap.cpu.logical)),
        ("基础频率".into(), if snap.cpu.freq_mhz > 0 {
            format!("{} MHz", snap.cpu.freq_mhz) } else { "不可用".into() }),
        ("使用率".into(), format!("{:.1}%", snap.cpu.usage)),
    ]));
    cards.push(("内存".into(), vec![
        ("物理容量".into(), fmt_bytes(snap.mem.total)),
        ("可用".into(), fmt_bytes(snap.mem.available)),
        ("已使用".into(), format!("{}%", snap.mem.load_pct)),
        ("提交".into(), format!("{}/{}", fmt_bytes(snap.mem.commit_used), fmt_bytes(snap.mem.commit_total))),
        ("频率 / 插槽".into(), "不可用（需 WMI）".into()),
    ]));
    for disk in &snap.disks {
        cards.push((format!("磁盘 {}", disk.name), vec![
            ("类型".into(), if disk.kind.is_empty() { "未知".into() } else { disk.kind.clone() }),
            ("容量 / 可用".into(), format!("{} / {}", fmt_bytes(disk.total), fmt_bytes(disk.free))),
            ("读取".into(), fmt_rate(disk.read_bps)),
            ("写入".into(), fmt_rate(disk.write_bps)),
            ("设备".into(), disk.volume.clone()),
        ]));
    }
    for gpu in &snap.gpus {
        cards.push(("显卡".into(), vec![
            ("名称".into(), gpu.name.clone()),
            ("分辨率".into(), gpu.resolution.clone()),
            ("刷新率".into(), if gpu.refresh > 0 { format!("{} Hz", gpu.refresh) } else { "不可用".into() }),
            ("设备 ID".into(), if gpu.device_id.is_empty() { "不可用".into() } else { gpu.device_id.clone() }),
            ("专用显存".into(), "不可用（需 DXGI）".into()),
        ]));
    }
    for nic in &snap.nics {
        cards.push((format!("网卡 {}", nic.name), vec![
            ("状态".into(), nic.status.clone()),
            ("描述".into(), nic.description.clone()),
            ("MAC".into(), if nic.mac.is_empty() { "不可用".into() } else { nic.mac.clone() }),
            ("链路速度".into(), fmt_link(nic.link_bps)),
            ("接收 / 发送".into(), format!("{} / {}", fmt_rate(nic.recv_bps), fmt_rate(nic.send_bps))),
            ("数据包 入 / 出".into(), format!("{} / {}", nic.packets_in, nic.packets_out)),
        ]));
    }
    for npu in &snap.npus {
        cards.push(("NPU".into(), vec![
            ("设备".into(), npu.name.clone()),
            ("详情".into(), npu.detail.clone()),
        ]));
    }

    let cols = if rect.width() > 820.0 { 2 } else { 1 };
    let card_h = 146.0;
    let card_w = (rect.width() - gap * (cols as f32 + 1.0)) / cols as f32;
    let rows = cards.len().div_ceil(cols);
    let total_h = rows as f32 * (card_h + gap) + gap;
    let list_r = Rect::from_min_max(rect.min, pos2(rect.right(), rect.bottom()));
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(list_r).id_salt("tasks-details"));
    let got = egui::ScrollArea::vertical().id_salt(ID_DETAIL_SCROLL)
        .max_height(list_r.height()).auto_shrink([false, false])
        .show(&mut child, |ui| ui.set_min_height(total_h.max(list_r.height())));
    let scroll = got.state.offset.y.clamp(0.0, (total_h - list_r.height()).max(0.0));
    save(d.ctx, ID_DETAIL_SCROLL, scroll);

    for (i, (title, rows)) in cards.iter().enumerate() {
        let col = i % cols;
        let row = i / cols;
        let r = Rect::from_min_size(
            pos2(list_r.left() + gap + col as f32 * (card_w + gap),
                 list_r.top() + gap + row as f32 * (card_h + gap) - scroll),
            vec2(card_w, card_h));
        if !r.intersects(list_r) { continue; }
        p.rect_filled(r, CornerRadius::same(8), t.surface);
        p.rect_stroke(r, CornerRadius::same(8), Stroke::new(1.0_f32, t.control_border),
                      egui::StrokeKind::Inside);
        let bar = Rect::from_min_size(pos2(r.left(), r.top() + 14.0), vec2(3.0, 16.0));
        p.rect_filled(bar, CornerRadius::same(2), t.accent);
        text(&p, pos2(r.left() + 14.0, r.top() + 22.0), Align2::LEFT_CENTER,
             &fit(&p, title, 12.5, r.width() - 28.0), 12.5, t.text);
        for (j, (k, v)) in rows.iter().enumerate() {
            let yy = r.top() + 46.0 + j as f32 * 18.0;
            if yy > r.bottom() - 8.0 { break; }
            text(&p, pos2(r.left() + 14.0, yy), Align2::LEFT_CENTER, k, 10.5, t.text_faint);
            text(&p, pos2(r.right() - 14.0, yy), Align2::RIGHT_CENTER,
                 &fit(&p, v, 11.0, r.width() * 0.62), 11.0, t.text);
        }
    }
    if let Some(err) = &snap.error {
        text(&p, pos2(rect.center().x, rect.top() + 20.0), Align2::CENTER_CENTER,
             err, 11.0, t.text_sub);
    }
}

// ---------------------------------------------------------------------------
// 服务
// ---------------------------------------------------------------------------

fn draw_services(d: &mut Draw, ui: &mut Ui, rect: Rect) {
    let t = d.theme;
    let p = ui.painter().clone();
    let snap = sysservices::snapshot().unwrap_or_default();
    let mut query = temp(d.ctx, ID_Q_SVC, String::new());
    let selected: String = temp(d.ctx, ID_SVC_SEL, String::new());
    let confirm: String = temp(d.ctx, ID_SVC_CONFIRM, String::new());
    let gap = 8.0;
    let search_r = Rect::from_min_size(pos2(rect.left() + gap, rect.top() + gap),
                                       vec2(rect.width() - gap * 2.0, 32.0));
    search_box(d, ui, search_r, "tasks-search-svc", "搜索服务名称、显示名或 PID…", &mut query);
    save(d.ctx, ID_Q_SVC, query.clone());
    let table_top = search_r.bottom() + gap + 30.0;
    let detail_h = 50.0;
    let table_bottom = rect.bottom() - detail_h - gap;
    if table_bottom <= table_top { return; }
    let table_h = table_bottom - table_top;
    let needle = query.trim().to_ascii_lowercase();
    let mut rows: Vec<&sysservices::ServiceInfo> = snap.services.iter().filter(|s| {
        needle.is_empty()
            || s.name.to_ascii_lowercase().contains(&needle)
            || s.display.to_ascii_lowercase().contains(&needle)
            || s.pid.to_string().contains(&needle)
    }).collect();
    rows.sort_by_key(|a| a.display.to_lowercase());
    let widths = svc_columns(rect.width());
    let heads = ["名称", "状态", "启动类型", "PID", "路径"];
    let mut x = rect.left();
    for (label, w) in heads.iter().zip(widths.iter()) {
        let r = Rect::from_min_size(pos2(x, search_r.bottom() + gap), vec2(*w, 30.0));
        text(&p, pos2(r.left() + 8.0, r.center().y), Align2::LEFT_CENTER,
             label, 11.0, t.text_sub);
        x += *w;
    }
    p.line_segment([pos2(rect.left(), table_top - 0.5), pos2(rect.right(), table_top - 0.5)],
                   Stroke::new(1.0_f32, t.border));

    let list_r = Rect::from_min_max(pos2(rect.left(), table_top), pos2(rect.right(), table_bottom));
    p.rect_filled(list_r, CornerRadius::ZERO, t.list_bg);
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(list_r).id_salt("tasks-svc-list"));
    let got = egui::ScrollArea::vertical().id_salt(ID_SVC_SCROLL)
        .max_height(table_h).auto_shrink([false, false])
        .show(&mut child, |ui| ui.set_min_height((rows.len() as f32 * ROW_H).max(table_h)));
    let scroll = got.state.offset.y.clamp(0.0,
        ((rows.len() as f32 * ROW_H) - table_h).max(0.0));
    save(d.ctx, ID_SVC_SCROLL, scroll);
    let visible = (table_h / ROW_H).floor().max(1.0) as usize;
    let start = (scroll / ROW_H).floor().max(0.0) as usize;
    let end = (start + visible + 1).min(rows.len());
    for (i, item) in rows.iter().enumerate().take(end).skip(start) {
        let s = *item;
        let row = Rect::from_min_max(pos2(rect.left(), table_top + i as f32 * ROW_H - scroll),
                                     pos2(rect.right(), table_top + (i + 1) as f32 * ROW_H - scroll));
        if !row.intersects(list_r) { continue; }
        let resp = ui.interact(row, ui.id().with(("tasks-svc-row", &s.name)), Sense::click());
        let on = selected == s.name;
        let hov = anim::fade(d.ctx, ("tasks-svc-hover", &s.name), resp.hovered() && !on, anim::HOVER);
        let sel = anim::fade(d.ctx, ("tasks-svc-sel", &s.name), on, anim::NORMAL);
        if sel > 0.001 || hov > 0.001 {
            p.rect_filled(row, CornerRadius::same(3),
                          anim::mix(anim::dim(t.row_hover, hov), t.row_selected, sel));
        }
        let values = [s.display.as_str(), s.state.as_str(), s.start_type.as_str(),
                      "", s.path.as_str()];
        let mut cx = rect.left();
        for (j, w) in widths.iter().enumerate() {
            let cell = Rect::from_min_size(pos2(cx, row.top()), vec2(*w, ROW_H));
            let value = if j == 3 { if s.pid == 0 { "—".into() } else { s.pid.to_string() } }
                        else { values[j].to_string() };
            let color = if j == 1 && s.state == "正在运行" { t.accent } else { t.text };
            text(&p, pos2(cell.left() + 8.0, cell.center().y), Align2::LEFT_CENTER,
                 &fit(&p, &value, 11.5, cell.width() - 16.0), 11.5, color);
            cx += *w;
        }
        if released_r(d, &resp) {
            save(d.ctx, ID_SVC_SEL, s.name.clone());
            save(d.ctx, ID_SVC_CONFIRM, String::new());
        }
    }

    let det = Rect::from_min_max(pos2(rect.left(), rect.bottom() - detail_h),
                                 pos2(rect.right(), rect.bottom() - gap));
    p.rect_filled(det, CornerRadius::same(8), t.surface);
    p.rect_stroke(det, CornerRadius::same(8), Stroke::new(1.0_f32, t.control_border),
                  egui::StrokeKind::Inside);
    if let Some(s) = snap.services.iter().find(|s| s.name == selected) {
        text(&p, pos2(det.left() + 12.0, det.top() + 15.0), Align2::LEFT_CENTER,
             &fit(&p, &s.display, 12.0, det.width() * 0.42), 12.0, t.text);
        text(&p, pos2(det.left() + 12.0, det.top() + 33.0), Align2::LEFT_CENTER,
             &fit(&p, &s.name, 10.5, det.width() * 0.5), 10.5, t.text_faint);
        let running = s.state == "正在运行";
        let r1 = Rect::from_min_size(pos2(det.right() - 208.0, det.center().y - 13.0), vec2(94.0, 26.0));
        let r2 = Rect::from_min_size(pos2(det.right() - 104.0, det.center().y - 13.0), vec2(92.0, 26.0));
        let armed = confirm == s.name;
        let start_label = if armed { "确认启动？" } else { "启动" };
        let stop_label = if armed { "确认停止？" } else { "停止" };
        if button(d, ui, r1, start_label, false, !running).clicked() && !running {
            if armed {
                emit(d, Action::ControlService { name: s.name.clone(), start: true });
                save(d.ctx, ID_SVC_CONFIRM, String::new());
            } else { save(d.ctx, ID_SVC_CONFIRM, s.name.clone()); }
        }
        if button(d, ui, r2, stop_label, true, running).clicked() && running {
            if armed {
                emit(d, Action::ControlService { name: s.name.clone(), start: false });
                save(d.ctx, ID_SVC_CONFIRM, String::new());
            } else { save(d.ctx, ID_SVC_CONFIRM, s.name.clone()); }
        }
    } else {
        text(&p, pos2(det.left() + 12.0, det.center().y), Align2::LEFT_CENTER,
             "选择一行查看服务详情；启停可能需要管理员权限", 11.5, t.text_faint);
    }
    if let Some(err) = &snap.error {
        text(&p, pos2(rect.center().x, table_top + table_h * 0.5), Align2::CENTER_CENTER,
             err, 12.0, t.text_sub);
    }
}

fn svc_columns(width: f32) -> [f32; 5] {
    let fixed = 92.0 + 92.0 + 64.0;
    let path = (width * 0.34).max(140.0);
    let name = (width - fixed - path - 16.0).max(120.0);
    [name, 92.0, 92.0, 64.0, path]
}

// ---------------------------------------------------------------------------
// 启动应用
// ---------------------------------------------------------------------------

fn draw_startup(d: &mut Draw, ui: &mut Ui, rect: Rect) {
    let t = d.theme;
    let p = ui.painter().clone();
    let snap = sysservices::snapshot().unwrap_or_default();
    let mut query = temp(d.ctx, ID_Q_START, String::new());
    let selected: String = temp(d.ctx, ID_START_SEL, String::new());
    let confirm: String = temp(d.ctx, ID_START_CONFIRM, String::new());
    let gap = 8.0;
    let search_r = Rect::from_min_size(pos2(rect.left() + gap, rect.top() + gap),
                                       vec2(rect.width() - gap * 2.0, 32.0));
    search_box(d, ui, search_r, "tasks-search-start", "搜索启动任务名称或命令…", &mut query);
    save(d.ctx, ID_Q_START, query.clone());
    let table_top = search_r.bottom() + gap + 30.0;
    let detail_h = 50.0;
    let table_bottom = rect.bottom() - detail_h - gap;
    if table_bottom <= table_top { return; }
    let table_h = table_bottom - table_top;
    let needle = query.trim().to_ascii_lowercase();
    let mut rows: Vec<&sysservices::StartupInfo> = snap.startup.iter().filter(|s| {
        needle.is_empty() || s.name.to_ascii_lowercase().contains(&needle)
            || s.command.to_ascii_lowercase().contains(&needle)
    }).collect();
    rows.sort_by_key(|a| a.name.to_lowercase());
    let widths = start_columns(rect.width());
    let heads = ["名称", "状态", "来源", "命令"];
    let mut x = rect.left();
    for (label, w) in heads.iter().zip(widths.iter()) {
        let r = Rect::from_min_size(pos2(x, search_r.bottom() + gap), vec2(*w, 30.0));
        text(&p, pos2(r.left() + 8.0, r.center().y), Align2::LEFT_CENTER,
             label, 11.0, t.text_sub);
        x += *w;
    }
    p.line_segment([pos2(rect.left(), table_top - 0.5), pos2(rect.right(), table_top - 0.5)],
                   Stroke::new(1.0_f32, t.border));
    let list_r = Rect::from_min_max(pos2(rect.left(), table_top), pos2(rect.right(), table_bottom));
    p.rect_filled(list_r, CornerRadius::ZERO, t.list_bg);
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(list_r).id_salt("tasks-start-list"));
    let got = egui::ScrollArea::vertical().id_salt(ID_START_SCROLL)
        .max_height(table_h).auto_shrink([false, false])
        .show(&mut child, |ui| ui.set_min_height((rows.len() as f32 * ROW_H).max(table_h)));
    let scroll = got.state.offset.y.clamp(0.0,
        ((rows.len() as f32 * ROW_H) - table_h).max(0.0));
    save(d.ctx, ID_START_SCROLL, scroll);
    let visible = (table_h / ROW_H).floor().max(1.0) as usize;
    let start = (scroll / ROW_H).floor().max(0.0) as usize;
    let end = (start + visible + 1).min(rows.len());
    for (i, item) in rows.iter().enumerate().take(end).skip(start) {
        let s = *item;
        let row = Rect::from_min_max(pos2(rect.left(), table_top + i as f32 * ROW_H - scroll),
                                     pos2(rect.right(), table_top + (i + 1) as f32 * ROW_H - scroll));
        if !row.intersects(list_r) { continue; }
        let id = format!("{}|{}", s.scope, s.key);
        let resp = ui.interact(row, ui.id().with(("tasks-start-row", &id)), Sense::click());
        let on = selected == id;
        let hov = anim::fade(d.ctx, ("tasks-start-hover", &id), resp.hovered() && !on, anim::HOVER);
        let sel = anim::fade(d.ctx, ("tasks-start-sel", &id), on, anim::NORMAL);
        if sel > 0.001 || hov > 0.001 {
            p.rect_filled(row, CornerRadius::same(3),
                          anim::mix(anim::dim(t.row_hover, hov), t.row_selected, sel));
        }
        let values = [s.name.as_str(),
                      if s.enabled { "已启用" } else { "已禁用" },
                      s.scope.as_str(), s.command.as_str()];
        let mut cx = rect.left();
        for (j, w) in widths.iter().enumerate() {
            let cell = Rect::from_min_size(pos2(cx, row.top()), vec2(*w, ROW_H));
            let color = if j == 1 && s.enabled { t.accent } else { t.text };
            text(&p, pos2(cell.left() + 8.0, cell.center().y), Align2::LEFT_CENTER,
                 &fit(&p, values[j], 11.5, cell.width() - 16.0), 11.5, color);
            cx += *w;
        }
        if released_r(d, &resp) {
            save(d.ctx, ID_START_SEL, id);
            save(d.ctx, ID_START_CONFIRM, String::new());
        }
    }

    let det = Rect::from_min_max(pos2(rect.left(), rect.bottom() - detail_h),
                                 pos2(rect.right(), rect.bottom() - gap));
    p.rect_filled(det, CornerRadius::same(8), t.surface);
    p.rect_stroke(det, CornerRadius::same(8), Stroke::new(1.0_f32, t.control_border),
                  egui::StrokeKind::Inside);
    if let Some(s) = snap.startup.iter().find(|s| format!("{}|{}", s.scope, s.key) == selected) {
        text(&p, pos2(det.left() + 12.0, det.top() + 15.0), Align2::LEFT_CENTER,
             &fit(&p, &s.name, 12.0, det.width() * 0.42), 12.0, t.text);
        text(&p, pos2(det.left() + 12.0, det.top() + 33.0), Align2::LEFT_CENTER,
             &fit(&p, &s.command, 10.5, det.width() * 0.62), 10.5, t.text_faint);
        let id = format!("{}|{}", s.scope, s.key);
        let armed = confirm == id;
        let writable = !s.scope.starts_with("HKLM") && !s.scope.contains("公共");
        let r1 = Rect::from_min_size(pos2(det.right() - 208.0, det.center().y - 13.0), vec2(94.0, 26.0));
        let r2 = Rect::from_min_size(pos2(det.right() - 104.0, det.center().y - 13.0), vec2(92.0, 26.0));
        let enable_label = if armed { "确认启用？" } else { "启用" };
        let disable_label = if armed { "确认禁用？" } else { "禁用" };
        if button(d, ui, r1, enable_label, false, writable && !s.enabled).clicked() && !s.enabled {
            if armed {
                emit(d, Action::SetStartup { key: s.key.clone(), scope: s.scope.clone(), enabled: true });
                save(d.ctx, ID_START_CONFIRM, String::new());
            } else { save(d.ctx, ID_START_CONFIRM, id.clone()); }
        }
        if button(d, ui, r2, disable_label, true, writable && s.enabled).clicked() && s.enabled {
            if armed {
                emit(d, Action::SetStartup { key: s.key.clone(), scope: s.scope.clone(), enabled: false });
                save(d.ctx, ID_START_CONFIRM, String::new());
            } else { save(d.ctx, ID_START_CONFIRM, id); }
        }
    } else {
        text(&p, pos2(det.left() + 12.0, det.center().y), Align2::LEFT_CENTER,
             "选择一行查看启动任务；HKLM 项需要管理员权限", 11.5, t.text_faint);
    }
    if let Some(err) = &snap.error {
        text(&p, pos2(rect.center().x, table_top + table_h * 0.5), Align2::CENTER_CENTER,
             err, 12.0, t.text_sub);
    }
}

fn start_columns(width: f32) -> [f32; 4] {
    let cmd = (width * 0.42).max(160.0);
    let name = (width - 92.0 - 120.0 - cmd - 16.0).max(110.0);
    [name, 92.0, 120.0, cmd]
}


/// Parent folder of a process image, used by "click a process to show its
/// directory". Empty / root-only paths yield None so clicking a protected
/// process with no path never navigates to a bogus location.
fn process_dir(path: &str) -> Option<std::path::PathBuf> {
    if path.is_empty() { return None; }
    std::path::Path::new(path).parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map(|p| p.to_path_buf())
}

#[cfg(test)]
mod process_dir_tests {
    use super::process_dir;

    #[test]
    fn shows_the_containing_folder_not_the_exe() {
        let d = process_dir(r"C:\Program Files\App\tool.exe").unwrap();
        assert_eq!(d, std::path::PathBuf::from(r"C:\Program Files\App"));
    }

    #[test]
    fn empty_path_never_navigates() {
        assert!(process_dir("").is_none());
    }

    #[test]
    fn root_level_image_maps_to_the_drive_root() {
        assert_eq!(process_dir(r"C:\tool.exe"),
                   Some(std::path::PathBuf::from(r"C:\")));
    }
}

#[cfg(test)]
mod sparkline_tests {
    use super::{spark_phase, spark_max, spark_range};

    #[test]
    fn phase_starts_zero_and_climbs_then_clamps() {
        let now = std::time::Instant::now();
        assert!((spark_phase(Some(now), 1.0) - 0.0).abs() < 0.01);
        assert!(spark_phase(None, 1.0) == 0.0);
        assert!(spark_phase(Some(now), 0.0) == 0.0);
    }

    #[test]
    fn phase_clamps_at_one_after_a_full_interval() {
        let old = std::time::Instant::now() - std::time::Duration::from_secs(5);
        assert_eq!(spark_phase(Some(old), 1.0), 1.0);
    }

    #[test]
    fn spark_max_respects_floor_and_adds_headroom() {
        assert_eq!(spark_max(&[], 100.0), 115.0);
        let peak = spark_max(&[50.0, 80.0], 100.0);
        assert!(peak > 100.0, "peak should exceed the floor with headroom");
    }

    #[test]
    fn nonzero_baseline_amplifies_small_swings() {
        // CPU 稳定在 9% 附近：用 0..100 纵轴，8~10 的波动只占 2% 线高 = 死线；
        // 自适应纵轴必须把 8~10 放大到占满可用高度。
        let hist = [8.0, 9.0, 10.0, 9.0, 8.5];
        let (lo, hi) = spark_range(&hist, 1.0, false, 3.0);
        let span = hi - lo;
        let swing = (10.0 - 8.0) / span;
        assert!(swing > 0.4,
                "8~10 的起伏应占线高 40% 以上，实际 {:.0}% (lo={lo}, hi={hi})",
                swing * 100.0);
        assert!((hist[1] - lo) / span > 0.2 && (hist[1] - lo) / span < 0.8,
                "中间值不能贴顶或贴底");
    }

    #[test]
    fn zero_based_series_starts_at_zero() {
        // 磁盘/网络速率 0 是有意义的，纵轴下限必须是 0。
        let (lo, hi) = spark_range(&[0.0, 1024.0, 2048.0], 1024.0, true, 1024.0);
        assert_eq!(lo, 0.0);
        assert!(hi > 2048.0);
    }

    #[test]
    fn flat_series_keeps_a_min_span_to_avoid_noise_amplification() {
        // 完全恒定的序列不能把范围压成 0 导致除零/噪声放大。
        let (lo, hi) = spark_range(&[9.0, 9.0, 9.0], 1.0, false, 3.0);
        assert!(hi - lo >= 3.0, "至少保留 min_span，实际 {}", hi - lo);
    }
}
