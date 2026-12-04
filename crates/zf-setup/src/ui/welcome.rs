//! 第 1 步：欢迎页。

use egui::{vec2, Align, Color32, Context, CornerRadius, Frame, Label, Layout,
           Pos2, Rect, RichText, Sense, Stroke, Ui};

use super::{dim, eyebrow, fmt_size, sub_of, title_of, FEATURES};
use crate::payload;
use crate::theme::Pal;
use crate::Setup;

fn accent_of(i: usize) -> Color32 {
    match i {
        0 => Color32::from_rgb(0x5B, 0x8C, 0xFF),
        1 => Color32::from_rgb(0x9B, 0x6B, 0xFF),
        _ => Color32::from_rgb(0x3D, 0xC0, 0x6E),
    }
}

pub(super) fn page(app: &mut Setup, ui: &mut Ui, _ctx: &Context, t: &Pal, _now: f64) {
    let w = ui.available_width();
    let icon_sz = 86.0;

    // 右上角产品大图标（画在固定位置，不参与排版）。
    let icon_r = Rect::from_min_size(
        Pos2::new(ui.max_rect().right() - icon_sz, ui.max_rect().top() + 2.0),
        vec2(icon_sz, icon_sz));
    if let Some(icon) = &app.icon {
        ui.painter().image(icon.id(), icon_r,
            Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
    }

    let text_w = w - icon_sz - 16.0;

    let at = ui.cursor().min + vec2(0.0, 1.0);
    eyebrow(ui.painter(), at, &format!("ZENFILE SETUP / {}", crate::VERSION), t.accent);
    ui.add_space(16.0);
    ui.label(title_of(t, "把文件管理，还给直觉。"));
    ui.add_space(6.0);
    ui.allocate_ui_with_layout(vec2(text_w, 36.0),
        Layout::top_down(Align::LEFT), |ui| {
            ui.add(Label::new(sub_of(t,
                "一份安装包，装好全部能力：多标签与分窗格、空间占用分析、全格式预览，\
                 以及可选的系统集成接管。无需管理员权限，随时可以还原。")).wrap());
        });

    ui.add_space(18.0);

    // 三张功能卡。
    let gap = 10.0;
    let cw = ((w - gap * 2.0) / 3.0).floor();
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = gap;
        for (i, (name, desc)) in FEATURES.iter().enumerate() {
            let accent = accent_of(i);
            ui.allocate_ui_with_layout(vec2(cw, 104.0),
                Layout::top_down(Align::LEFT), |ui| {
                    Frame::NONE
                        .fill(t.surface)
                        .stroke(Stroke::new(1.0_f32, t.border))
                        .corner_radius(CornerRadius::same(10))
                        .inner_margin(egui::Margin::symmetric(12, 10))
                        .show(ui, |ui| {
                            ui.set_width(cw - 24.0);
                            ui.set_min_height(84.0);
                            ui.horizontal(|ui| {
                                let (r, _) = ui.allocate_exact_size(
                                    vec2(18.0, 18.0), Sense::hover());
                                let p = ui.painter();
                                p.rect_filled(r, CornerRadius::same(5),
                                              dim(accent, 0.18));
                                p.circle_filled(r.center(), 4.2, accent);
                                ui.with_layout(Layout::right_to_left(Align::Center),
                                    |ui| {
                                        ui.label(RichText::new(format!("{:02}", i + 1))
                                            .size(14.0).color(accent).strong());
                                    });
                            });
                            ui.add_space(8.0);
                            ui.label(RichText::new(*name).size(11.5)
                                .color(t.text).strong());
                            ui.add_space(2.0);
                            ui.add(Label::new(RichText::new(*desc).size(9.8)
                                .color(t.text_faint)).wrap());
                        });
                });
        }
    });

    ui.add_space(16.0);

    // 安装信息条：左侧强调竖条 + 两行说明。
    let files = payload::files().len();
    let bytes: u64 = payload::files().iter().map(|f| f.raw_len).sum();
    Frame::NONE
        .fill(t.bg)
        .stroke(Stroke::new(1.0_f32, t.border))
        .corner_radius(CornerRadius::same(9))
        .inner_margin(egui::Margin::symmetric(14, 10))
        .show(ui, |ui| {
            ui.set_width(w - 28.0);
            let bar = Rect::from_min_size(
                Pos2::new(ui.cursor().min.x, ui.cursor().min.y + 1.0),
                vec2(2.5, 30.0));
            ui.painter().rect_filled(bar, CornerRadius::same(2), t.accent);
            ui.horizontal(|ui| {
                ui.add_space(10.0);
                ui.vertical(|ui| {
                    ui.label(RichText::new(
                        "默认安装到当前用户目录，不写入系统盘；所有接管项仅影响当前用户。")
                        .size(10.8).color(t.text_sub));
                    ui.label(RichText::new(format!(
                        "内嵌 {files} 个文件 · {} · 版本 {}", fmt_size(bytes), crate::VERSION))
                        .size(9.6).color(t.text_faint));
                });
            });
        });

}
