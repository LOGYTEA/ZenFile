use egui::{Align2, Color32, CornerRadius, Rect, Sense, Stroke, Ui, pos2, vec2};

use super::common::*;
use super::super::super::{Draw, MonoIcon, fit, mono_icon, released_r, text};
use crate::{anim, sysmon};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Device { Cpu, Memory, Disk(usize), Gpu(usize), Nic(usize), Npu(usize) }

impl Device {
    fn label(self, hw: &sysmon::Snapshot) -> String {
        match self {
            Self::Cpu => "CPU".into(), Self::Memory => "内存".into(),
            Self::Disk(i) => hw.disks.get(i).map(|d| d.name.clone()).unwrap_or_else(|| "磁盘".into()),
            Self::Gpu(i) => hw.gpus.get(i).map(|g| g.name.clone()).unwrap_or_else(|| "GPU".into()),
            Self::Nic(i) => hw.nics.get(i).map(|n| n.name.clone()).unwrap_or_else(|| "网络".into()),
            Self::Npu(i) => hw.npus.get(i).map(|n| n.name.clone()).unwrap_or_else(|| "NPU".into()),
        }
    }
    fn icon(self) -> MonoIcon {
        match self {
            Self::Cpu => MonoIcon::Spark, Self::Memory => MonoIcon::Grid,
            Self::Disk(_) => MonoIcon::HardDrive, Self::Gpu(_) => MonoIcon::Color,
            Self::Nic(_) => MonoIcon::Link, Self::Npu(_) => MonoIcon::Puzzle,
        }
    }
    fn color(self) -> Color32 {
        match self { Self::Cpu => CHART_CPU, Self::Memory => CHART_MEM, Self::Disk(_) => CHART_DISK,
            Self::Gpu(_) => CHART_GPU, Self::Nic(_) => CHART_NET, Self::Npu(_) => CHART_MEM }
    }
}

pub(super) fn draw(d: &mut Draw, ui: &mut Ui, rect: Rect) {
    if rect.width() < 420.0 || rect.height() < 260.0 { return; }
    let t = d.theme;
    let p = ui.painter().clone();
    let hw = sysmon::snapshot().unwrap_or_default();
    let selected: usize = temp(d.ctx, "argus-perf-device", 0);
    let overview: bool = temp(d.ctx, "argus-perf-overview", true);
    let mut devices = vec![Device::Cpu, Device::Memory];
    devices.extend((0..hw.disks.len()).map(Device::Disk));
    devices.extend((0..hw.gpus.len()).map(Device::Gpu));
    devices.extend((0..hw.nics.len()).map(Device::Nic));
    devices.extend((0..hw.npus.len()).map(Device::Npu));
    if devices.is_empty() { devices.push(Device::Cpu); }
    let selected = selected.min(devices.len() - 1);
    let device = devices[selected];

    let left_w = 184.0;
    let list = Rect::from_min_size(pos2(rect.left(), rect.top()), vec2(left_w, rect.height()));
    p.rect_filled(list, CornerRadius::ZERO, t.surface);
    p.line_segment([pos2(list.right() - 0.5, list.top()), pos2(list.right() - 0.5, list.bottom())], Stroke::new(1.0_f32, t.border));
    text(&p, pos2(list.left() + 14.0, list.top() + 20.0), Align2::LEFT_CENTER, "设备", 12.5, t.text);
    let mut y = list.top() + 36.0;
    for (i, dev) in devices.iter().enumerate() {
        let r = Rect::from_min_size(pos2(list.left() + 8.0, y), vec2(left_w - 16.0, 34.0));
        let on = i == selected;
        let resp = ui.interact(r, ui.id().with(("argus-perf-device", i)), Sense::click());
        let hv = fade(d.ctx, ("argus-perf-device-h", i), resp.hovered() && !on, anim::HOVER);
        if on || hv > 0.001 {
            p.rect_filled(r, CornerRadius::same(6), anim::mix(anim::dim(t.row_hover, hv), t.row_selected, if on { 1.0 } else { 0.0 }));
        }
        mono_icon(d, &p, dev.icon(), Rect::from_center_size(pos2(r.left() + 18.0, r.center().y), vec2(15.0, 15.0)),
                  if on { t.accent } else { t.text_sub });
        text(&p, pos2(r.left() + 34.0, r.center().y), Align2::LEFT_CENTER,
             &fit(&p, &dev.label(&hw), 11.0, r.width() - 42.0), 11.0, if on { t.text } else { t.text_sub });
        if released_r(d, &resp) { save(d.ctx, "argus-perf-device", i); }
        y += 38.0;
    }

    let content = Rect::from_min_max(pos2(list.right() + 12.0, rect.top()), rect.max);
    let title = format!("{}  ·  {}", device.label(&hw), if overview { "概览" } else { "详情" });
    text(&p, pos2(content.left(), content.top() + 18.0), Align2::LEFT_CENTER, &title, 16.0, t.text);
    let toggle = Rect::from_min_size(pos2(content.right() - 150.0, content.top() + 4.0), vec2(150.0, 28.0));
    let toggle_label = if overview { "切换到详情" } else { "切换到概览" };
    if button(d, ui, toggle, toggle_label, false, true).clicked() {
        save(d.ctx, "argus-perf-overview", !overview);
    }
    let body = Rect::from_min_max(pos2(content.left(), content.top() + 38.0), content.max);
    if overview { draw_overview(d, ui, body, device, &hw); } else { draw_details(d, ui, body, device, &hw); }
    d.ctx.request_repaint_after(std::time::Duration::from_millis(33));
}

fn draw_overview(d: &Draw, ui: &Ui, r: Rect, device: Device, hw: &sysmon::Snapshot) {
    let t = d.theme;
    let p = ui.painter();
    let chart_h = (r.height() * 0.58).max(120.0);
    let chart = Rect::from_min_size(pos2(r.left(), r.top()), vec2(r.width(), chart_h));
    card(&p, chart, t, Some(device.color()));
    let phase_v = phase(hw.sampled_at, crate::taskprefs::get().refresh_secs as f32);
    match device {
        Device::Cpu => {
            text(&p, pos2(chart.left() + 16.0, chart.top() + 24.0), Align2::LEFT_CENTER, "利用率", 12.0, t.text_sub);
            text(&p, pos2(chart.left() + 16.0, chart.top() + 62.0), Align2::LEFT_CENTER, &format!("{:.1}%", hw.cpu.usage), 30.0, CHART_CPU);
            text(&p, pos2(chart.right() - 16.0, chart.top() + 28.0), Align2::RIGHT_CENTER,
                 &format!("{} 核 / {} 线程", hw.cpu.physical, hw.cpu.logical), 11.0, t.text_sub);
            text(&p, pos2(chart.right() - 16.0, chart.top() + 50.0), Align2::RIGHT_CENTER,
                 &format!("{} MHz", hw.cpu.freq_mhz), 11.0, t.text_sub);
            let plot = Rect::from_min_max(pos2(chart.left() + 16.0, chart.top() + 88.0), pos2(chart.right() - 16.0, chart.bottom() - 14.0));
            sparkline(&p, plot, &hw.cpu_hist, CHART_CPU, 100.0, phase_v, true);
        }
        Device::Memory => {
            text(&p, pos2(chart.left() + 16.0, chart.top() + 24.0), Align2::LEFT_CENTER, "内存使用", 12.0, t.text_sub);
            text(&p, pos2(chart.left() + 16.0, chart.top() + 62.0), Align2::LEFT_CENTER,
                 &format!("{:.1} / {:.1} GB", hw.mem.total.saturating_sub(hw.mem.available) as f64 / 1_073_741_824.0, hw.mem.total as f64 / 1_073_741_824.0), 25.0, CHART_MEM);
            let bar = Rect::from_min_size(pos2(chart.left() + 16.0, chart.top() + 92.0), vec2(chart.width() - 32.0, 18.0));
            draw_memory_bar(&p, bar, hw, t);
            let plot = Rect::from_min_max(pos2(chart.left() + 16.0, chart.top() + 126.0), pos2(chart.right() - 16.0, chart.bottom() - 14.0));
            let hist: Vec<f32> = crate::procman::snapshot().map(|s| s.mem_hist).unwrap_or_default();
            sparkline(&p, plot, &hist, CHART_MEM, 100.0, phase_v, true);
        }
        Device::Disk(i) => {
            let Some(disk) = hw.disks.get(i) else { return };
            text(&p, pos2(chart.left() + 16.0, chart.top() + 24.0), Align2::LEFT_CENTER, &disk.name, 12.0, t.text_sub);
            text(&p, pos2(chart.left() + 16.0, chart.top() + 62.0), Align2::LEFT_CENTER, &fmt_rate(disk.read_bps), 28.0, CHART_DISK);
            text(&p, pos2(chart.right() - 16.0, chart.top() + 62.0), Align2::RIGHT_CENTER, &format!("写 {}", fmt_rate(disk.write_bps)), 14.0, anim::dim(CHART_DISK, 0.65));
            let plot = Rect::from_min_max(pos2(chart.left() + 16.0, chart.top() + 92.0), pos2(chart.right() - 16.0, chart.bottom() - 14.0));
            sparkline(&p, plot, &hw.disk_r_hist.iter().map(|&v| v as f32).collect::<Vec<_>>(), CHART_DISK,
                      hw.disk_r_hist.iter().chain(&hw.disk_w_hist).copied().max().unwrap_or(1).max(1) as f32, phase_v, true);
        }
        Device::Nic(i) => {
            let Some(nic) = hw.nics.get(i) else { return };
            text(&p, pos2(chart.left() + 16.0, chart.top() + 24.0), Align2::LEFT_CENTER, &nic.name, 12.0, t.text_sub);
            text(&p, pos2(chart.left() + 16.0, chart.top() + 62.0), Align2::LEFT_CENTER, &fmt_rate(nic.recv_bps), 28.0, CHART_NET);
            text(&p, pos2(chart.right() - 16.0, chart.top() + 62.0), Align2::RIGHT_CENTER, &format!("发 {}", fmt_rate(nic.send_bps)), 14.0, anim::dim(CHART_NET, 0.65));
            let plot = Rect::from_min_max(pos2(chart.left() + 16.0, chart.top() + 92.0), pos2(chart.right() - 16.0, chart.bottom() - 14.0));
            sparkline(&p, plot, &hw.net_in_hist.iter().map(|&v| v as f32).collect::<Vec<_>>(), CHART_NET,
                      hw.net_in_hist.iter().chain(&hw.net_out_hist).copied().max().unwrap_or(1).max(1) as f32, phase_v, true);
        }
        Device::Gpu(i) => {
            let Some(gpu) = hw.gpus.get(i) else { return };
            text(&p, pos2(chart.left() + 16.0, chart.top() + 24.0), Align2::LEFT_CENTER, "显卡", 12.0, t.text_sub);
            text(&p, chart.center() - vec2(0.0, 12.0), Align2::CENTER_CENTER, &gpu.name, 18.0, CHART_GPU);
            text(&p, chart.center() + vec2(0.0, 18.0), Align2::CENTER_CENTER,
                 &format!("{} · {} Hz", gpu.resolution, gpu.refresh), 11.0, t.text_sub);
            text(&p, pos2(chart.left() + 16.0, chart.bottom() - 18.0), Align2::LEFT_CENTER,
                 "Windows 未提供稳定的 GPU 引擎利用率公开接口", 10.5, t.text_faint);
        }
        Device::Npu(i) => {
            let Some(npu) = hw.npus.get(i) else { return };
            text(&p, chart.center() - vec2(0.0, 12.0), Align2::CENTER_CENTER, &npu.name, 18.0, CHART_MEM);
            text(&p, chart.center() + vec2(0.0, 18.0), Align2::CENTER_CENTER, &npu.detail, 11.0, t.text_sub);
        }
    }

    let specs = Rect::from_min_size(pos2(r.left(), chart.bottom() + 10.0), vec2(r.width(), (r.bottom() - chart.bottom() - 10.0).max(0.0)));
    draw_specs(&p, specs, device, hw, t);
}

fn draw_memory_bar(p: &egui::Painter, r: Rect, hw: &sysmon::Snapshot, t: crate::theme::Theme) {
    let total = hw.mem.total.max(1);
    let used = hw.mem.total.saturating_sub(hw.mem.available);
    p.rect_filled(r, CornerRadius::same(4), anim::dim(t.control_bg, 0.8));
    let used_w = r.width() * used as f32 / total as f32;
    p.rect_filled(Rect::from_min_size(r.min, vec2(used_w, r.height())), CornerRadius::same(4), CHART_MEM);
    let cache = hw.mem.available.min(total.saturating_sub(used));
    let cache_w = r.width() * cache as f32 / total as f32;
    p.rect_filled(Rect::from_min_size(pos2(r.left() + used_w, r.top()), vec2(cache_w, r.height())), CornerRadius::ZERO, anim::dim(CHART_MEM, 0.35));
}

fn draw_specs(p: &egui::Painter, r: Rect, device: Device, hw: &sysmon::Snapshot, t: crate::theme::Theme) {
    let rows: Vec<(String, String)> = match device {
        Device::Cpu => vec![("处理器".into(), hw.cpu.name.clone()), ("核心 / 线程".into(), format!("{} / {}", hw.cpu.physical, hw.cpu.logical)), ("当前频率".into(), format!("{} MHz", hw.cpu.freq_mhz))],
        Device::Memory => vec![("物理容量".into(), fmt_bytes(hw.mem.total)), ("可用".into(), fmt_bytes(hw.mem.available)), ("已提交".into(), format!("{} / {}", fmt_bytes(hw.mem.commit_used), fmt_bytes(hw.mem.commit_total))), ("已安装".into(), fmt_bytes(hw.mem.installed))],
        Device::Disk(i) => hw.disks.get(i).map(|d| vec![("类型".into(), d.kind.clone()), ("容量".into(), fmt_bytes(d.total)), ("可用".into(), fmt_bytes(d.free)), ("卷".into(), d.volume.clone())]).unwrap_or_default(),
        Device::Gpu(i) => hw.gpus.get(i).map(|g| vec![("名称".into(), g.name.clone()), ("分辨率".into(), g.resolution.clone()), ("刷新率".into(), format!("{} Hz", g.refresh)), ("设备 ID".into(), g.device_id.clone())]).unwrap_or_default(),
        Device::Nic(i) => hw.nics.get(i).map(|n| vec![("状态".into(), n.status.clone()), ("描述".into(), n.description.clone()), ("MAC".into(), n.mac.clone()), ("链路".into(), format!("{} Mbps", n.link_bps / 1_000_000))]).unwrap_or_default(),
        Device::Npu(i) => hw.npus.get(i).map(|n| vec![("设备".into(), n.name.clone()), ("说明".into(), n.detail.clone())]).unwrap_or_default(),
    };
    if rows.is_empty() { return; }
    let cols = if r.width() > 720.0 { 2 } else { 1 };
    let cw = (r.width() - 10.0 * (cols as f32 - 1.0)) / cols as f32;
    let rh = (r.height() / rows.len().div_ceil(cols) as f32).min(54.0).max(34.0);
    for (i, (k, v)) in rows.iter().enumerate() {
        let c = i % cols;
        let rr = i / cols;
        let cell = Rect::from_min_size(pos2(r.left() + c as f32 * (cw + 10.0), r.top() + rr as f32 * rh), vec2(cw, rh - 6.0));
        card(p, cell, t, None);
        text(p, pos2(cell.left() + 12.0, cell.top() + 14.0), Align2::LEFT_CENTER, k, 10.0, t.text_faint);
        text(p, pos2(cell.left() + 12.0, cell.top() + 31.0), Align2::LEFT_CENTER, &fit(p, v, 11.5, cell.width() - 24.0), 11.5, t.text);
    }
}

fn draw_details(_d: &Draw, ui: &Ui, r: Rect, device: Device, hw: &sysmon::Snapshot) {
    let t = _d.theme;
    let p = ui.painter();
    let rows: Vec<(String, String)> = match device {
        Device::Cpu => vec![
            ("处理器".into(), hw.cpu.name.clone()), ("物理核心".into(), hw.cpu.physical.to_string()),
            ("逻辑处理器".into(), hw.cpu.logical.to_string()), ("当前频率".into(), format!("{} MHz", hw.cpu.freq_mhz)),
            ("实时利用率".into(), format!("{:.1}%", hw.cpu.usage)), ("采样来源".into(), "GetSystemTimes / 注册表".into()),
        ],
        Device::Memory => vec![
            ("物理容量".into(), fmt_bytes(hw.mem.total)), ("已安装".into(), fmt_bytes(hw.mem.installed)),
            ("可用".into(), fmt_bytes(hw.mem.available)), ("已提交".into(), fmt_bytes(hw.mem.commit_used)),
            ("提交上限".into(), fmt_bytes(hw.mem.commit_total)), ("系统负载".into(), format!("{}%", hw.mem.load_pct)),
        ],
        Device::Disk(i) => hw.disks.get(i).map(|d| vec![
            ("设备".into(), d.name.clone()), ("类型".into(), d.kind.clone()), ("容量".into(), fmt_bytes(d.total)),
            ("可用".into(), fmt_bytes(d.free)), ("读取".into(), fmt_rate(d.read_bps)), ("写入".into(), fmt_rate(d.write_bps)),
        ]).unwrap_or_default(),
        Device::Gpu(i) => hw.gpus.get(i).map(|g| vec![
            ("型号".into(), g.name.clone()), ("分辨率".into(), g.resolution.clone()), ("刷新率".into(), format!("{} Hz", g.refresh)),
            ("设备 ID".into(), g.device_id.clone()), ("引擎利用率".into(), "暂缺（无稳定公开接口）".into()),
        ]).unwrap_or_default(),
        Device::Nic(i) => hw.nics.get(i).map(|n| vec![
            ("连接".into(), n.name.clone()), ("描述".into(), n.description.clone()), ("状态".into(), n.status.clone()),
            ("MAC".into(), n.mac.clone()), ("链路速度".into(), format!("{} Mbps", n.link_bps / 1_000_000)),
            ("接收 / 发送".into(), format!("{} / {}", fmt_rate(n.recv_bps), fmt_rate(n.send_bps))),
        ]).unwrap_or_default(),
        Device::Npu(i) => hw.npus.get(i).map(|n| vec![("设备".into(), n.name.clone()), ("说明".into(), n.detail.clone())]).unwrap_or_default(),
    };
    if rows.is_empty() { return; }
    let gap = 10.0;
    let cols = if r.width() > 680.0 { 2 } else { 1 };
    let cw = (r.width() - gap * (cols as f32 - 1.0)) / cols as f32;
    let ch = 62.0;
    for (i, (k, v)) in rows.iter().enumerate() {
        let cell = Rect::from_min_size(pos2(r.left() + (i % cols) as f32 * (cw + gap),
                                           r.top() + (i / cols) as f32 * (ch + gap)), vec2(cw, ch));
        card(p, cell, t, Some(device.color()));
        text(p, pos2(cell.left() + 14.0, cell.top() + 19.0), Align2::LEFT_CENTER, k, 10.5, t.text_faint);
        text(p, pos2(cell.left() + 14.0, cell.top() + 40.0), Align2::LEFT_CENTER,
             &fit(p, v, 12.0, cell.width() - 28.0), 12.0, t.text);
    }
}
