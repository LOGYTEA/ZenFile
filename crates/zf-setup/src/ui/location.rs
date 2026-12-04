//! 第 2 步：安装位置。

use egui::{vec2, Align, Color32, CornerRadius, Frame, Layout, RichText,
           Stroke, Ui};

use super::widgets::{ghost_btn, Glyph};
use super::{eyebrow, fmt_size, sub_of, title_of};
use crate::install;
use crate::theme::Pal;
use crate::Setup;

pub(super) fn page(app: &mut Setup, ui: &mut Ui, t: &Pal, _now: f64) {
    let w = ui.available_width();
    let at = ui.cursor().min + vec2(0.0, 1.0);
    eyebrow(ui.painter(), at, "STEP 02 / 05", t.accent);
    ui.add_space(14.0);
    ui.label(title_of(t, "选择安装位置"));
    ui.add_space(4.0);
    ui.label(sub_of(t, &crate::identity::location_hint()));
    ui.add_space(16.0);

    path_row(app, ui, t, w);
    ui.add_space(12.0);
    disk_panel(app, ui, t, w);
    ui.add_space(12.0);
    shortcuts(app, ui, t, w);

    if let Some(e) = &app.error {
        ui.add_space(8.0);
        ui.label(RichText::new(e).size(10.5).color(t.danger));
    }
}

fn path_row(app: &mut Setup, ui: &mut Ui, t: &Pal, w: f32) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        let browse_w = 84.0;
        let field_w = w - browse_w - 8.0;
        Frame::NONE
            .fill(t.bg)
            .stroke(Stroke::new(1.0_f32, t.border_strong))
            .corner_radius(CornerRadius::same(8))
            .inner_margin(egui::Margin::symmetric(2, 2))
            .show(ui, |ui| {
                let resp = ui.add_sized([field_w - 4.0, 30.0],
                    egui::TextEdit::singleline(&mut app.target)
                        .font(egui::FontId::new(12.0, egui::FontFamily::Proportional))
                        .text_color(t.text)
                        .frame(false)
                        .margin(egui::Margin::symmetric(9, 6)));
                if resp.changed() {
                    app.target_edited = true;
                    super::chrome::refresh_disk(app);
                }
            });
        if ghost_btn(ui, t, Some(Glyph::Folder), "浏览…") {
            if let Some(dir) = crate::win::browse_for_folder(
                "选择 ZenFile 的安装位置", &app.target)
            {
                app.target = dir.to_string_lossy().into_owned();
                app.target_edited = true;
                super::chrome::refresh_disk(app);
            }
        }
    });
}

fn disk_panel(app: &Setup, ui: &mut Ui, t: &Pal, w: f32) {
    Frame::NONE
        .fill(t.bg)
        .stroke(Stroke::new(1.0_f32, t.border))
        .corner_radius(CornerRadius::same(9))
        .inner_margin(egui::Margin::symmetric(14, 11))
        .show(ui, |ui| {
            ui.set_width(w - 28.0);
            let need = install::total_bytes(&app.options());
            row(ui, t, "所需空间", &fmt_size(need), t.text);
            ui.add_space(6.0);
            let free_s = match app.free_space {
                Some(f) => fmt_size(f),
                None => "读取中…".to_owned(),
            };
            let ok = app.free_space.is_none_or(|f| f >= need + (64 << 20));
            row(ui, t, "可用空间", &free_s,
                if ok { t.text } else { t.danger });
            ui.add_space(6.0);
            row(ui, t, "安装模式", "当前用户 · 无需管理员权限", t.text);
        });
}

fn shortcuts(app: &mut Setup, ui: &mut Ui, t: &Pal, w: f32) {
    Frame::NONE
        .fill(t.bg)
        .stroke(Stroke::new(1.0_f32, t.border))
        .corner_radius(CornerRadius::same(9))
        .inner_margin(egui::Margin::symmetric(14, 10))
        .show(ui, |ui| {
            ui.set_width(w - 28.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new("快捷位置").size(10.5).color(t.text_sub));
                ui.add_space(8.0);
                let def = install::default_target().to_string_lossy().into_owned();
                if ghost_btn(ui, t, None, "默认目录") {
                    app.target = def;
                    super::chrome::refresh_disk(app);
                }
                if let Some(alt) = install::alt_target() {
                    let label = alt.components().next()
                        .map(|c| c.as_os_str().to_string_lossy()
                             .trim_end_matches('\\').to_owned())
                        .unwrap_or_default();
                    if ghost_btn(ui, t, None, &label) {
                        app.target = alt.to_string_lossy().into_owned();
                        super::chrome::refresh_disk(app);
                    }
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(RichText::new(super::chrome::short_path(&app.target))
                        .size(9.6).color(t.text_faint));
                });
            });
        });
}

fn row(ui: &mut Ui, t: &Pal, k: &str, v: &str, c: Color32) {
    ui.horizontal(|ui| {
        ui.label(RichText::new(k).size(10.5).color(t.text_faint));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.label(RichText::new(v).size(10.8).color(c));
        });
    });
}
