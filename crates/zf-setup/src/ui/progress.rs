//! 第 4 步：正在安装（进度 + 产品展厅）与第 5 步完成页。

use egui::{vec2, Align, Color32, CornerRadius, Frame, Label, Layout, Pos2,
           Rect, RichText, Sense, Stroke, Ui};
use std::sync::atomic::Ordering;

use super::widgets::{draw_glyph, toggle, Glyph};
use super::{dim, eyebrow, fmt_size, smooth, sub_of, title_of};
use crate::install;
use crate::media;
use crate::theme::Pal;
use crate::Setup;

/// 每张展厅卡片停留时长（秒）。
const SLIDE_DWELL: f64 = 3.6;

pub(super) fn start_install(app: &mut Setup, now: f64) {
    let opts = app.options();
    let files = install::selected_files(&opts);
    let bytes = install::total_bytes(&opts);
    let pr = std::sync::Arc::new(install::Progress::new(files.len(), bytes));
    app.progress = Some(pr.clone());
    app.result = std::sync::Arc::new(std::sync::Mutex::new(None));
    app.install_started = Some(std::time::Instant::now());
    app.installed = false;
    app.error = None;
    app.finished_at = None;
    app.slide_idx = 0;
    app.slide_switched = now;
    app.goto(3, now);
    if app.demo { spawn_demo(pr, app.result.clone()); }
    else { install::spawn(pr, opts, app.result.clone()); }
}

/// 安装线程结束后把结果落到 Setup，并推进到完成页。
pub(super) fn poll_finished(app: &mut Setup, now: f64) {
    let Some(pr) = app.progress.clone() else { return };
    if !pr.finished.load(Ordering::Relaxed) || app.installed { return; }
    app.installed = true;
    app.finished_at = Some(now);
    let r = app.result.lock().ok().and_then(|g| g.clone());
    match r {
        Some(Ok(_)) => app.error = None,
        Some(Err(e)) => app.error = Some(e),
        None => app.error = Some("安装线程未返回结果".into()),
    }
    app.goto(4, now);
}

fn spawn_demo(pr: std::sync::Arc<install::Progress>,
              done: install::SharedInstallResult) {
    let n = pr.files_total.max(1);
    let b = pr.bytes_total;
    std::thread::spawn(move || {
        let names: &[&str] = if crate::identity::WITH_PLUGINS {
            &["ZenFile.exe", "zenfile_shell.dll", "zenfile_core.dll",
              "zenfile_plugins.dll", "zenfile_media.dll",
              "assets/fluent-color/app.svg"]
        } else {
            &["ZenFile.exe", "zenfile_shell.dll", "zenfile_core.dll",
              "zenfile_media.dll", "assets/fluent-color/app.svg"]
        };
        for i in 1..=n {
            std::thread::sleep(std::time::Duration::from_millis(28));
            pr.files_done.store(i, Ordering::Relaxed);
            pr.bytes_done.store(b * i as u64 / n as u64, Ordering::Relaxed);
            if let Ok(mut g) = pr.current.lock() {
                *g = names[i % names.len()].to_owned();
            }
            if let Ok(mut g) = pr.phase.lock() {
                *g = if i < n / 3 { "复制程序文件".into() }
                     else if i < n * 2 / 3 { "创建快捷方式".into() }
                     else if i < n { "登记卸载信息".into() }
                     else { "应用系统集成".into() };
            }
            if let Ok(mut g) = pr.stages.lock() {
                if i > n / 4 { g[0].1 = true; }
                if i > n / 2 { g[1].1 = true; }
                if i > n * 3 / 4 { g[2].1 = true; }
            }
        }
        if let Ok(mut g) = pr.stages.lock() { for s in g.iter_mut() { s.1 = true; } }
        if let Ok(mut g) = pr.phase.lock() { *g = "安装完成".into(); }
        if let Ok(mut g) = done.lock() { *g = Some(Ok((n, b))); }
        pr.finished.store(true, Ordering::Relaxed);
    });
}

pub(super) fn launch(target: &str) {
    let exe = std::path::PathBuf::from(target).join("ZenFile.exe");
    if !exe.exists() { return; }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let _ = std::process::Command::new(&exe)
            .creation_flags(0x0800_0000).spawn();
    }
    #[cfg(not(windows))]
    { let _ = std::process::Command::new(&exe).spawn(); }
}

// ---------------------------------------------------------------------------
// 安装中
// ---------------------------------------------------------------------------

pub(super) fn page(app: &mut Setup, ui: &mut Ui, ctx: &egui::Context, t: &Pal,
                   now: f64) {
    let w = ui.available_width();
    let pr = app.progress.clone();
    let (done, total, bytes_done, bytes_total) = pr.as_ref().map(|x| (
        x.files_done.load(Ordering::Relaxed),
        x.files_total,
        x.bytes_done.load(Ordering::Relaxed),
        x.bytes_total,
    )).unwrap_or((0, 1, 0, 1));
    let frac = (done as f32 / total.max(1) as f32).clamp(0.0, 1.0);
    let shown = smooth(ctx, egui::Id::new("zf-progress"), frac, 9.0);
    let phase = pr.as_ref()
        .and_then(|x| x.phase.lock().ok().map(|g| g.clone()))
        .unwrap_or_else(|| "准备中".into());
    let current = pr.as_ref()
        .and_then(|x| x.current.lock().ok().map(|g| g.clone()))
        .unwrap_or_default();
    let stages = pr.as_ref()
        .and_then(|x| x.stages.lock().ok().map(|g| g.clone()))
        .unwrap_or_default();

    // 大号百分比 + 右侧计数
    ui.horizontal(|ui| {
        ui.label(RichText::new(format!("{:.0}%", (shown * 100.0).round()))
            .size(30.0).color(t.text).strong());
        ui.with_layout(Layout::right_to_left(Align::TOP), |ui| {
            ui.vertical(|ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(RichText::new(format!("{done}/{total} 个文件"))
                        .size(10.5).color(t.text_sub));
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(RichText::new(format!("{} / {}",
                        fmt_size(bytes_done), fmt_size(bytes_total)))
                        .size(9.6).color(t.text_faint));
                });
            });
        });
    });

    ui.add_space(6.0);
    let (bar, _) = ui.allocate_exact_size(vec2(w, 7.0), Sense::hover());
    let p = ui.painter();
    p.rect_filled(bar, CornerRadius::same(4), t.track);
    let fill = Rect::from_min_size(bar.min, vec2(bar.width() * shown, bar.height()));
    if fill.width() > 1.0 {
        p.rect_filled(fill, CornerRadius::same(4), t.accent);
        let ph = ((now as f32 * 0.42) % 1.4) - 0.2;
        let hi = Rect::from_min_size(
            Pos2::new(bar.left() + ph * bar.width(), bar.top()),
            vec2(56.0, bar.height())).intersect(fill);
        if hi.width() > 0.5 {
            p.rect_filled(hi, CornerRadius::same(4), Color32::from_white_alpha(70));
        }
    }

    ui.add_space(6.0);
    ui.horizontal(|ui| {
        ui.label(RichText::new(&phase).size(10.5).color(t.accent));
        if !current.is_empty() {
            ui.add(Label::new(RichText::new(&current).size(9.4)
                .color(t.text_faint)).truncate());
        }
    });

    ui.add_space(10.0);
    carousel(app, ui, t, now, w);

    ui.add_space(10.0);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 16.0;
        for (i, (name, ok)) in stages.iter().enumerate() {
            let (r, _) = ui.allocate_exact_size(vec2(11.0, 11.0), Sense::hover());
            let p = ui.painter();
            if *ok {
                p.circle_filled(r.center(), 5.5, t.ok);
                draw_glyph(p, Rect::from_center_size(r.center(), vec2(8.0, 8.0)),
                           Glyph::Check, Color32::WHITE);
            } else {
                p.circle_stroke(r.center(), 5.0, Stroke::new(1.2_f32,
                    if i == stages.iter().position(|s| !s.1).unwrap_or(usize::MAX) {
                        t.accent
                    } else { t.border_strong }));
            }
            let c = if *ok { t.text_sub } else { t.text_faint };
            ui.label(RichText::new(name).size(9.6).color(c));
        }
    });
}

/// 产品展厅：左图右文，每 3.6s 换一页，底部小圆点指示。
fn carousel(app: &mut Setup, ui: &mut Ui, t: &Pal, now: f64, w: f32) {
    let n = media::SLIDES.len().max(1);
    if now - app.slide_switched > SLIDE_DWELL && !app.demo {
        app.slide_idx = (app.slide_idx + 1) % n;
        app.slide_switched = now;
    } else if now - app.slide_switched > SLIDE_DWELL * 0.7 {
        ui.ctx().request_repaint();
    } else {
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(120));
    }
    let idx = app.slide_idx.min(n - 1);
    let body_h = 132.0;

    Frame::NONE
        .fill(t.bg)
        .stroke(Stroke::new(1.0_f32, t.border))
        .corner_radius(CornerRadius::same(9))
        .inner_margin(egui::Margin::same(10))
        .show(ui, |ui| {
            ui.set_width(w - 20.0);
            let img_w = (w - 20.0) * 0.42;
            ui.horizontal_top(|ui| {
                // 截图
                let (r, _) = ui.allocate_exact_size(vec2(img_w, body_h),
                                                    Sense::hover());
                let p = ui.painter();
                p.rect_filled(r, CornerRadius::same(6), t.surface2);
                if let Some(Some(tex)) = app.media.slides.get(idx) {
                    let sz = tex.size_vec2();
                    let scale = (r.width() / sz.x.max(1.0))
                        .min(r.height() / sz.y.max(1.0));
                    let dst = Rect::from_center_size(
                        r.center(), vec2(sz.x * scale, sz.y * scale));
                    p.image(tex.id(), dst,
                            Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                            Color32::WHITE);
                }
                ui.add_space(12.0);
                ui.vertical(|ui| {
                    ui.set_width(w - 20.0 - img_w - 12.0);
                    let s = &media::SLIDES[idx];
                    ui.label(RichText::new(s.title).size(13.0)
                        .color(t.text).strong());
                    ui.add_space(4.0);
                    ui.add(Label::new(RichText::new(s.desc).size(10.2)
                        .color(t.text_sub)).wrap());
                    ui.add_space(6.0);
                    ui.label(RichText::new(format!("{} / {}", idx + 1, n))
                        .size(9.2).color(t.text_faint));
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 5.0;
                        for i in 0..n {
                            let (d, _) = ui.allocate_exact_size(vec2(6.0, 6.0),
                                                               Sense::hover());
                            let on = i == idx;
                            ui.painter().circle_filled(d.center(), 3.0,
                                if on { t.accent } else { t.border_strong });
                        }
                    });
                });
            });
        });
}

// ---------------------------------------------------------------------------
// 完成
// ---------------------------------------------------------------------------

pub(super) fn done_page(app: &mut Setup, ui: &mut Ui, t: &Pal, now: f64) {
    let ok = app.result.lock().ok().and_then(|g| g.clone())
        .is_none_or(|r| r.is_ok());
    let w = ui.available_width();
    let at = ui.cursor().min + vec2(0.0, 1.0);
    eyebrow(ui.painter(), at, "STEP 05 / 05", if ok { t.ok } else { t.danger });
    ui.add_space(14.0);
    ui.label(title_of(t, if ok { "安装完成" } else { "安装未完成" }));
    ui.add_space(4.0);
    ui.label(sub_of(t, &if ok {
        crate::identity::done_hint()
    } else {
        "可以重试，或更换一个可写的安装位置。".to_owned()
    }));

    ui.add_space(16.0);
    if !ok {
        if let Some(e) = &app.error {
            Frame::NONE
                .fill(t.bg)
                .stroke(Stroke::new(1.0_f32, dim(t.danger, 0.5)))
                .corner_radius(CornerRadius::same(9))
                .inner_margin(egui::Margin::symmetric(14, 11))
                .show(ui, |ui| {
                    ui.set_width(w - 28.0);
                    ui.add(Label::new(RichText::new(e).size(10.5)
                        .color(t.danger)).wrap());
                });
        }
        return;
    }

    let files = app.progress.as_ref().map(|p| p.files_done.load(Ordering::Relaxed))
        .unwrap_or(0);
    let bytes = app.progress.as_ref().map(|p| p.bytes_total).unwrap_or(0);

    Frame::NONE
        .fill(t.bg)
        .stroke(Stroke::new(1.0_f32, t.border))
        .corner_radius(CornerRadius::same(9))
        .inner_margin(egui::Margin::symmetric(14, 12))
        .show(ui, |ui| {
            ui.set_width(w - 28.0);
            kv(ui, t, "安装位置", &super::chrome::short_path(&app.target));
            ui.add_space(7.0);
            kv(ui, t, "写入内容",
               &format!("{files} 个文件 · {}", fmt_size(bytes)));
            ui.add_space(7.0);
            kv(ui, t, "系统集成",
               if app.takeover == 0 && app.assoc == 0 { "未启用"
                } else { "已按选择写入（可随时还原）" });
        });

    ui.add_space(14.0);
    ui.horizontal(|ui| {
        toggle(ui, t, &mut app.launch, "完成后启动 ZenFile");
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.label(RichText::new(format!("用时 {:.1}s",
                now - app.switched_at)).size(9.6).color(t.text_faint));
        });
    });
}

fn kv(ui: &mut Ui, t: &Pal, k: &str, v: &str) {
    ui.horizontal(|ui| {
        ui.label(RichText::new(k).size(10.2).color(t.text_faint));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.label(RichText::new(v).size(10.5).color(t.text));
        });
    });
}
