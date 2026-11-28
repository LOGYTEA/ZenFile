//! 安装器界面：5 步向导（760×580）。
//!
//! 版式对齐产品安装包：顶部 3px 渐变条 → 标题栏 46 → 步骤条 61 →
//! 内容卡片 → 底部操作栏。文字一律交给 egui 的 galley 排版，尺寸自撑。

mod chrome;
mod features;
mod location;
mod progress;
mod welcome;
mod widgets;

use egui::{
    Context, CornerRadius, FontFamily, Id, Painter, Pos2, Rect, RichText, Stroke,
    Ui, ViewportCommand,
};
use std::time::Duration;

use crate::theme::Pal;
use crate::Setup;

pub(crate) const RIBBON_H: f32 = 3.0;
pub(crate) const TITLE_H: f32 = 46.0;
pub(crate) const STEP_H: f32 = 61.0;
pub(crate) const FOOTER_H: f32 = 58.0;
pub(crate) const EDGE: f32 = 24.0;
pub(crate) const CARD_GAP: f32 = 12.0;

pub(crate) const STEP_TITLES: [&str; 5] =
    ["欢迎", "安装位置", "组件与接管", "正在安装", "完成"];

/// 组件卡底部的「包含」行，顺序与 `payload::COMPONENTS` 一致。
pub(crate) const COMP_INCLUDES: [&str; 4] = [
    "主程序 · 界面资源 · 语言包",
    "全盘索引 · 阅读器 · 压缩包引擎 · Shell 接管",
    "音视频缩略图 · 大文件流式解码 · 格式转换",
    "开始菜单入口 · 桌面入口 · 卸载登记",
];

/// 欢迎页三张功能卡：标题 / 说明。
pub(crate) const FEATURES: [(&str, &str); 3] = [
    ("多标签 · 分窗格", "并排、拆分、拖出独立窗口"),
    ("空间分析", "TreeMap 下钻与排行，占用一眼看清"),
    ("全格式预览", "压缩包、文档、图片、影音直接浏览"),
];

pub fn apply_style(ctx: &Context, _t: &Pal) {
    let mut style = (*ctx.style()).clone();
    style.spacing.item_spacing = egui::vec2(6.0, 6.0);
    style.text_styles.insert(egui::TextStyle::Body,
        egui::FontId::new(12.0, FontFamily::Proportional));
    style.text_styles.insert(egui::TextStyle::Button,
        egui::FontId::new(12.0, FontFamily::Proportional));
    style.text_styles.insert(egui::TextStyle::Small,
        egui::FontId::new(10.5, FontFamily::Proportional));
    ctx.set_style(style);
}

pub(crate) fn clamp01(x: f32) -> f32 { x.clamp(0.0, 1.0) }
pub(crate) fn ease_out(x: f32) -> f32 { 1.0 - (1.0 - clamp01(x)).powi(3) }

pub(crate) fn mix(a: egui::Color32, b: egui::Color32, t: f32) -> egui::Color32 {
    let t = clamp01(t);
    egui::Color32::from_rgb(
        (a.r() as f32 + (b.r() as f32 - a.r() as f32) * t) as u8,
        (a.g() as f32 + (b.g() as f32 - a.g() as f32) * t) as u8,
        (a.b() as f32 + (b.b() as f32 - a.b() as f32) * t) as u8)
}

pub(crate) fn dim(c: egui::Color32, a: f32) -> egui::Color32 {
    egui::Color32::from_rgba_unmultiplied(
        c.r(), c.g(), c.b(), (c.a() as f32 * clamp01(a)) as u8)
}

/// 指数逼近的平滑过渡（悬停、选中、步骤推进共用）。
pub(crate) fn smooth(ctx: &Context, key: Id, target: f32, speed: f32) -> f32 {
    let now = ctx.input(|i| i.time);
    let (last_t, last_v): (f64, f32) =
        ctx.data(|m| m.get_temp(key)).unwrap_or((now, 0.0));
    let gap = now - last_t;
    let last_v = if gap > 0.25 { 0.0 } else { last_v };
    let k = 1.0 - (-speed * gap.clamp(0.0, 0.1) as f32).exp();
    let v = last_v + (target - last_v) * k;
    ctx.data_mut(|m| m.insert_temp(key, (now, v)));
    if (target - v).abs() > 0.002 {
        ctx.request_repaint_after(Duration::from_millis(16));
    }
    v
}

pub(crate) fn fmt_size(n: u64) -> String {
    let units = ["B", "KiB", "MiB", "GiB"];
    let mut v = n as f64;
    let mut i = 0;
    while v >= 1024.0 && i < 3 { v /= 1024.0; i += 1; }
    if i == 0 { format!("{v:.0} {}", units[i]) }
    else { format!("{v:.1} {}", units[i]) }
}

/// 单行文字，返回实际矩形。
pub(crate) fn txt(p: &Painter, at: Pos2, s: &str, size: f32,
                  col: egui::Color32) -> Rect {
    let g = p.layout_no_wrap(s.to_owned(),
        egui::FontId::new(size, FontFamily::Proportional), col);
    let r = Rect::from_min_size(at, g.size());
    p.galley(at, g, col);
    r
}

pub(crate) fn galley_w(ctx: &Context, s: &str, size: f32) -> f32 {
    ctx.fonts(|f| f.layout_no_wrap(s.to_owned(),
        egui::FontId::new(size, FontFamily::Proportional),
        egui::Color32::WHITE).size().x)
}

/// 大写眉标：字距 +1.1px（egui 无 letter-spacing，逐字排布）。
pub(crate) fn eyebrow(p: &Painter, at: Pos2, s: &str, col: egui::Color32) {
    let font = egui::FontId::new(9.5, FontFamily::Proportional);
    let mut x = at.x;
    for ch in s.chars() {
        let g = p.layout_no_wrap(ch.to_string(), font.clone(), col);
        p.galley(Pos2::new(x, at.y), g.clone(), col);
        x += g.size().x + 1.1;
    }
}

pub(crate) fn title_of(t: &Pal, s: &str) -> RichText {
    RichText::new(s.to_owned()).size(21.0).color(t.text).strong()
}
pub(crate) fn sub_of(t: &Pal, s: &str) -> RichText {
    RichText::new(s.to_owned()).size(11.5).color(t.text_sub)
}

fn footer_hint(app: &Setup) -> &'static str {
    match app.step {
        0 => "快速安装使用推荐配置；自定义可调整位置与组件。",
        1 => "建议使用空目录；升级安装会覆盖同名文件。",
        2 => "系统集成仅写入当前用户，不需要管理员权限。",
        3 => "安装期间请勿关闭窗口。",
        _ => "设置与接管项都能在 ZenFile 里随时还原。",
    }
}

fn draw_footer(app: &mut Setup, ui: &mut Ui, p: &Painter, t: &Pal, r: Rect,
               now: f64) {
    p.rect_filled(r, CornerRadius::ZERO, t.surface);
    p.line_segment([Pos2::new(r.left(), r.top() + 0.5),
                    Pos2::new(r.right(), r.top() + 0.5)],
                   Stroke::new(1.0_f32, t.border));
    txt(p, Pos2::new(r.left() + EDGE, r.center().y - 7.0),
        footer_hint(app), 10.5, t.text_faint);

    let area = Rect::from_min_max(
        Pos2::new(r.left() + EDGE, r.top() + 12.0),
        Pos2::new(r.right() - EDGE, r.bottom() - 12.0));
    let mut ui = ui.new_child(egui::UiBuilder::new().max_rect(area)
        .layout(egui::Layout::right_to_left(egui::Align::Center)));

    let busy = app.step == 3 && !app.installed;
    match app.step {
        0 => {
            if widgets::primary_btn(&mut ui, t, Some(widgets::Glyph::ArrowRight),
                                    "快速安装", !busy) {
                progress::start_install(app, now);
            }
            if widgets::ghost_btn(&mut ui, t, None, "自定义安装") {
                app.goto(1, now);
            }
        }
        1 => {
            if widgets::primary_btn(&mut ui, t, Some(widgets::Glyph::ArrowRight),
                                    "下一步", true) {
                let need = crate::install::total_bytes(&app.options());
                if app.free_space.is_some_and(|f| f < need + 64 * 1024 * 1024) {
                    app.error = Some("磁盘可用空间不足，请更换安装位置".into());
                } else {
                    app.goto(2, now);
                }
            }
            if widgets::ghost_btn(&mut ui, t, Some(widgets::Glyph::ArrowLeft), "上一步") {
                app.goto(0, now);
            }
        }
        2 => {
            if widgets::primary_btn(&mut ui, t, Some(widgets::Glyph::ArrowRight),
                                    "开始安装", true) {
                progress::start_install(app, now);
            }
            if widgets::ghost_btn(&mut ui, t, Some(widgets::Glyph::ArrowLeft), "上一步") {
                app.goto(1, now);
            }
        }
        3 => {
            let _ = widgets::primary_btn(&mut ui, t, None, "安装中…", false);
        }
        _ => {
            let ok = app.result.lock().ok().and_then(|g| g.clone())
                .is_none_or(|r| r.is_ok());
            if ok {
                if widgets::primary_btn(&mut ui, t, None, "完成", true) {
                    if app.launch && !app.demo {
                        progress::launch(&app.target);
                    }
                    ui.ctx().send_viewport_cmd(ViewportCommand::Close);
                }
            } else if widgets::primary_btn(&mut ui, t, None, "重试", true) {
                app.error = None;
                app.installed = false;
                app.progress = None;
                progress::start_install(app, now);
            }
        }
    }
    if let Some(e) = &app.error {
        if app.step != 4 {
            txt(p, Pos2::new(r.left() + EDGE, r.top() - 18.0),
                &format!("• {e}"), 10.5, t.danger);
        }
    }
}

pub fn draw(app: &mut Setup, ctx: &Context) {
    let now = ctx.input(|i| i.time);
    if app.first_frame {
        app.first_frame = false;
        app.switched_at = now;
        app.theme = crate::theme::ThemeState::new(now);
        chrome::refresh_disk(app);
        app.icon = chrome::load_icon(ctx);
        app.media_rx = Some(crate::media::spawn_loader());
        app.media.ensure_len(crate::media::SLIDES.len());
        if app.demo_auto { progress::start_install(app, now); }
    }
    app.theme.tick(now);
    let t = app.theme.cur;
    apply_style(ctx, &t);

    if let Some(rx) = &app.media_rx {
        while let Ok(msg) = rx.try_recv() { app.media.apply(ctx, msg); }
    }
    progress::poll_finished(app, now);

    // 切页有 0.30s 淡入 + 位移，进度条与展厅也一直在动：稳定按 60fps
    // 出帧，否则首帧不透明度为 0 之后没人再要帧，内容会永久空白。
    ctx.request_repaint_after(Duration::from_millis(16));

    let sr = ctx.screen_rect();
    egui::CentralPanel::default()
        .frame(egui::Frame::NONE)
        .show(ctx, |ui| {
            let p = ui.painter().clone();
            p.rect_filled(sr, CornerRadius::ZERO, t.bg);
            chrome::ribbon(&p, &t, Rect::from_min_size(
                sr.min, egui::vec2(sr.width(), RIBBON_H)));

            let title_r = Rect::from_min_size(
                Pos2::new(sr.left(), sr.top() + RIBBON_H),
                egui::vec2(sr.width(), TITLE_H));
            let step_r = Rect::from_min_size(
                Pos2::new(sr.left(), title_r.bottom()),
                egui::vec2(sr.width(), STEP_H));
            let footer_r = Rect::from_min_max(
                Pos2::new(sr.left(), sr.bottom() - FOOTER_H), sr.max);

            chrome::titlebar(app, ui, &t, title_r);
            chrome::stepper(app, &p, &t, step_r, now);

            let card_r = Rect::from_min_max(
                Pos2::new(sr.left() + EDGE, step_r.bottom() + CARD_GAP),
                Pos2::new(sr.right() - EDGE, footer_r.top() - CARD_GAP));

            let k = ease_out(clamp01((now - app.switched_at) as f32 / 0.30));
            let dir = if app.step >= app.step_from { 1.0 } else { -1.0 };
            let shift = egui::vec2((1.0 - k) * 18.0 * dir, 0.0);

            p.rect_filled(card_r.translate(egui::vec2(0.0, 2.0)),
                          CornerRadius::same(12),
                          egui::Color32::from_black_alpha(26));
            p.rect_filled(card_r, CornerRadius::same(12), t.surface2);
            p.rect_stroke(card_r, CornerRadius::same(12),
                          Stroke::new(1.0_f32, t.border),
                          egui::StrokeKind::Inside);

            let inner = card_r.shrink(22.0).translate(shift);
            ui.scope_builder(
                egui::UiBuilder::new().max_rect(inner)
                    .layout(egui::Layout::top_down(egui::Align::LEFT)),
                |ui| {
                    ui.set_opacity(k.max(0.06));
                    match app.step {
                        0 => welcome::page(app, ui, ctx, &t, now),
                        1 => location::page(app, ui, &t, now),
                        2 => features::page(app, ui, &t, now),
                        3 => progress::page(app, ui, ctx, &t, now),
                        _ => progress::done_page(app, ui, &t, now),
                    }
                });

            draw_footer(app, ui, &p, &t, footer_r, now);
        });
}
