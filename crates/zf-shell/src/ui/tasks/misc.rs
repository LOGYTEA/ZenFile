use egui::{Align2, CornerRadius, Rect, Sense, Ui, pos2, vec2};

use super::common::*;
use super::super::super::{Draw, MonoIcon, emit, fit, mono_icon, released_r, text};
use crate::{anim, procman, sysmon};
use zenfile_core::model::Action;

pub(super) fn draw_components(d: &mut Draw, ui: &mut Ui, rect: Rect) {
    let t = d.theme;
    let p = ui.painter().clone();
    let hw = sysmon::snapshot().unwrap_or_default();
    let proc = procman::snapshot().unwrap_or_default();
    text(&p, pos2(rect.left(), rect.top() + 18.0), Align2::LEFT_CENTER, "组件", 16.0, t.text);
    text(&p, pos2(rect.left(), rect.top() + 42.0), Align2::LEFT_CENTER,
         "任务管理器读数可复用到托盘、桌面与任务栏；当前版本提供实时组件预览。", 11.0, t.text_sub);
    let top = rect.top() + 62.0;
    let gap = 12.0;
    let cw = (rect.width() - gap * 2.0) / 3.0;
    for i in 0..3 {
        let r = Rect::from_min_size(pos2(rect.left() + i as f32 * (cw + gap), top), vec2(cw, 210.0));
        card(&p, r, t, None);
        let (title, icon) = match i { 0 => ("托盘悬停卡片", MonoIcon::Grid), 1 => ("桌面监控", MonoIcon::View), _ => ("任务栏监控", MonoIcon::PanelRight) };
        mono_icon(d, &p, icon, Rect::from_min_size(pos2(r.left() + 16.0, r.top() + 16.0), vec2(22.0, 22.0)), t.accent);
        text(&p, pos2(r.left() + 48.0, r.top() + 27.0), Align2::LEFT_CENTER, title, 12.5, t.text);
        let inner = Rect::from_min_size(pos2(r.left() + 14.0, r.top() + 54.0), vec2(r.width() - 28.0, 112.0));
        p.rect_filled(inner, CornerRadius::same(8), t.list_bg);
        match i {
            0 => {
                text(&p, pos2(inner.left() + 12.0, inner.top() + 20.0), Align2::LEFT_CENTER, "CPU", 10.5, t.text_faint);
                text(&p, pos2(inner.right() - 12.0, inner.top() + 20.0), Align2::RIGHT_CENTER, &format!("{:.0}%", proc.total_cpu), 16.0, CHART_CPU);
                text(&p, pos2(inner.left() + 12.0, inner.top() + 48.0), Align2::LEFT_CENTER, "内存", 10.5, t.text_faint);
                text(&p, pos2(inner.right() - 12.0, inner.top() + 48.0), Align2::RIGHT_CENTER,
                     &format!("{:.1} GB", proc.used_ram as f64 / 1_073_741_824.0), 16.0, CHART_MEM);
                text(&p, pos2(inner.left() + 12.0, inner.top() + 78.0), Align2::LEFT_CENTER, "网络", 10.5, t.text_faint);
                text(&p, pos2(inner.right() - 12.0, inner.top() + 78.0), Align2::RIGHT_CENTER,
                     &fmt_rate(hw.nics.iter().map(|n| n.recv_bps + n.send_bps).sum()), 14.0, CHART_NET);
            }
            1 => {
                let items = [("CPU", proc.total_cpu, CHART_CPU), ("内存", if proc.total_ram > 0 { proc.used_ram as f32 / proc.total_ram as f32 * 100.0 } else { 0.0 }, CHART_MEM)];
                for (j, (name, value, color)) in items.into_iter().enumerate() {
                    let y = inner.top() + 24.0 + j as f32 * 42.0;
                    text(&p, pos2(inner.left() + 12.0, y), Align2::LEFT_CENTER, name, 10.5, t.text_sub);
                    text(&p, pos2(inner.right() - 12.0, y), Align2::RIGHT_CENTER, &format!("{value:.0}%"), 14.0, color);
                    let bar = Rect::from_min_size(pos2(inner.left() + 12.0, y + 12.0), vec2(inner.width() - 24.0, 5.0));
                    p.rect_filled(bar, CornerRadius::same(3), t.control_bg);
                    p.rect_filled(Rect::from_min_size(bar.min, vec2(bar.width() * value / 100.0, bar.height())), CornerRadius::same(3), color);
                }
            }
            _ => {
                text(&p, pos2(inner.left() + 12.0, inner.top() + 24.0), Align2::LEFT_CENTER, "CPU", 10.5, CHART_CPU);
                text(&p, pos2(inner.left() + 12.0, inner.top() + 48.0), Align2::LEFT_CENTER, &format!("{:.0}%", proc.total_cpu), 24.0, t.text);
                text(&p, pos2(inner.right() - 12.0, inner.top() + 48.0), Align2::RIGHT_CENTER, "内存", 10.5, CHART_MEM);
                text(&p, pos2(inner.right() - 12.0, inner.top() + 72.0), Align2::RIGHT_CENTER,
                     &format!("{:.1} GB", proc.used_ram as f64 / 1_073_741_824.0), 18.0, t.text);
            }
        }
        let btn = Rect::from_min_size(pos2(r.left() + 14.0, r.bottom() - 40.0), vec2(r.width() - 28.0, 26.0));
        let label = match i { 0 => "刷新预览", 1 => "紧凑布局", _ => "外观设置" };
        if button(d, ui, btn, label, false, true).clicked() {
            match i { 0 => emit(d, Action::RefreshTaskManager), 1 => crate::taskprefs::update(|p| p.compact = !p.compact), _ => save(d.ctx, "argus-tab", TasksTab::Settings) }
        }
    }
    let note = Rect::from_min_size(pos2(rect.left(), top + 226.0), vec2(rect.width(), 66.0));
    card(&p, note, t, Some(t.accent));
    text(&p, pos2(note.left() + 16.0, note.top() + 20.0), Align2::LEFT_CENTER, "常驻行为", 11.5, t.text);
    text(&p, pos2(note.left() + 16.0, note.top() + 42.0), Align2::LEFT_CENTER,
         "ZenFile 已支持关闭窗口后后台常驻，并由再次启动或全局入口唤醒；托盘图标当前未启用。", 10.5, t.text_sub);
}

pub(super) fn draw_settings(d: &mut Draw, ui: &mut Ui, rect: Rect) {
    let t = d.theme;
    let p = ui.painter().clone();
    let mut prefs = crate::taskprefs::get();
    text(&p, pos2(rect.left(), rect.top() + 18.0), Align2::LEFT_CENTER, "任务管理器设置", 16.0, t.text);
    let mut y = rect.top() + 48.0;
    let sections = [
        ("刷新与动画", vec![
            ("刷新频率", "秒", 0),
            ("界面动画", "切换、悬停与列表过渡", 1),
            ("紧凑模式", "缩小概况带，显示更多进程", 2),
        ]),
        ("进程与历史", vec![
            ("隐藏系统进程", "进程与连接列表共用", 3),
            ("记录历史", "每 5 秒保存一次系统读数", 4),
            ("历史保留", "天", 5),
        ]),
        ("布局", vec![("侧边导航", "关闭时使用 Argus 式顶部标签", 6)]),
    ];
    for (section, items) in sections {
        text(&p, pos2(rect.left(), y), Align2::LEFT_CENTER, section, 12.0, t.accent);
        y += 16.0;
        for (name, desc, kind) in items {
            let r = Rect::from_min_size(pos2(rect.left(), y), vec2(rect.width().min(760.0), 46.0));
            p.rect_filled(r, CornerRadius::same(6), t.surface);
            text(&p, pos2(r.left() + 14.0, r.top() + 15.0), Align2::LEFT_CENTER, name, 11.5, t.text);
            text(&p, pos2(r.left() + 14.0, r.top() + 32.0), Align2::LEFT_CENTER, desc, 10.0, t.text_faint);
            let control = Rect::from_min_size(pos2(r.right() - 132.0, r.top() + 9.0), vec2(118.0, 28.0));
            match kind {
                0 => {
                    let label = format!("每 {} 秒", prefs.refresh_secs);
                    if button(d, ui, control, &label, false, true).clicked() {
                        prefs.refresh_secs = match prefs.refresh_secs { 1 => 2, 2 => 5, 5 => 10, _ => 1 };
                        crate::taskprefs::update(|p| p.refresh_secs = prefs.refresh_secs);
                    }
                }
                1 => toggle(d, ui, control, prefs.animations, |v| { prefs.animations = v; crate::taskprefs::update(|p| p.animations = v); }),
                2 => toggle(d, ui, control, prefs.compact, |v| { prefs.compact = v; crate::taskprefs::update(|p| p.compact = v); }),
                3 => toggle(d, ui, control, prefs.hide_system, |v| { prefs.hide_system = v; crate::taskprefs::update(|p| p.hide_system = v); }),
                4 => toggle(d, ui, control, prefs.history_enabled, |v| { prefs.history_enabled = v; crate::taskprefs::update(|p| p.history_enabled = v); }),
                5 => {
                    let label = format!("{} 天", prefs.history_days);
                    if button(d, ui, control, &label, false, true).clicked() {
                        prefs.history_days = match prefs.history_days { 1 => 3, 3 => 7, 7 => 30, _ => 1 };
                        crate::taskprefs::update(|p| p.history_days = prefs.history_days);
                    }
                }
                _ => toggle(d, ui, control, prefs.nav_side, |v| { prefs.nav_side = v; crate::taskprefs::update(|p| p.nav_side = v); }),
            }
            y += 52.0;
        }
        y += 14.0;
    }
}

fn toggle(d: &Draw, ui: &Ui, r: Rect, on: bool, f: impl FnOnce(bool)) {
    let t = d.theme;
    let p = ui.painter();
    let resp = ui.interact(r, ui.id().with(("argus-toggle", r.min.x as u32, r.min.y as u32)), Sense::click());
    let v = fade(d.ctx, ("argus-toggle-anim", r.min.x as u32, r.min.y as u32), on, anim::NORMAL);
    let bg = anim::mix(t.control_bg, t.accent, v);
    p.rect_filled(r, CornerRadius::same(14), bg);
    let cx = r.left() + 14.0 + v * (r.width() - 28.0);
    p.circle_filled(pos2(cx, r.center().y), 9.0, t.on_accent);
    if released_r(d, &resp) { f(!on); }
}

pub(super) fn draw_about(d: &mut Draw, ui: &mut Ui, rect: Rect) {
    let t = d.theme;
    let p = ui.painter().clone();
    let hw = sysmon::snapshot().unwrap_or_default();
    text(&p, pos2(rect.left(), rect.top() + 22.0), Align2::LEFT_CENTER, "关于任务管理器", 18.0, t.text);
    text(&p, pos2(rect.left(), rect.top() + 50.0), Align2::LEFT_CENTER,
         &format!("ZenFile {} · 内置任务管理器", env!("CARGO_PKG_VERSION")), 11.5, t.text_sub);
    let admin = crate::tray::is_elevated();
    let cards = [
        ("运行权限", if admin { "管理员" } else { "标准权限" }, "影响服务、启动项与进程操作的可用范围"),
        ("处理器", &hw.cpu.name, "实时读数来自 Windows 系统接口"),
        ("内存", &format!("{:.1} GB", hw.mem.total as f64 / 1_073_741_824.0), "物理内存与提交上限分别采样"),
        ("许可证", "MIT", "本页面为独立实现，不包含 Argus 源码或素材"),
    ];
    let mut y = rect.top() + 76.0;
    for (title, value, desc) in cards {
        let r = Rect::from_min_size(pos2(rect.left(), y), vec2(rect.width().min(760.0), 70.0));
        card(&p, r, t, Some(t.accent));
        text(&p, pos2(r.left() + 16.0, r.top() + 20.0), Align2::LEFT_CENTER, title, 10.5, t.text_faint);
        text(&p, pos2(r.left() + 16.0, r.top() + 43.0), Align2::LEFT_CENTER, &fit(&p, value, 13.0, r.width() - 32.0), 13.0, t.text);
        text(&p, pos2(r.left() + 16.0, r.top() + 60.0), Align2::LEFT_CENTER, desc, 9.5, t.text_faint);
        y += 80.0;
    }
    let buttons = Rect::from_min_size(pos2(rect.left(), y + 4.0), vec2(rect.width().min(760.0), 32.0));
    let copy = Rect::from_min_size(pos2(buttons.left(), buttons.top()), vec2(150.0, 30.0));
    if button(d, ui, copy, "复制诊断信息", false, true).clicked() {
        let text = format!("ZenFile {}\nCPU: {}\nMemory: {:.1} GB\nAdmin: {}\nProcesses: {}",
            env!("CARGO_PKG_VERSION"), hw.cpu.name, hw.mem.total as f64 / 1_073_741_824.0,
            admin, procman::snapshot().map(|s| s.procs.len()).unwrap_or(0));
        d.ctx.copy_text(text);
    }
    let open = Rect::from_min_size(pos2(buttons.left() + 160.0, buttons.top()), vec2(150.0, 30.0));
    if button(d, ui, open, "打开日志目录", false, true).clicked() {
        let path = crate::taskhistory::path_public();
        let dir = path.parent().map(|p| p.to_path_buf()).unwrap_or(path);
        let _ = std::fs::create_dir_all(&dir);
        let _ = open::that_detached(dir);
    }
}
