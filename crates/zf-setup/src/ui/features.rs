//! 第 3 步：组件与系统集成。

use egui::{vec2, Align, CornerRadius, Frame, Label, Layout, Pos2,
           RichText, Sense, Stroke, StrokeKind, Ui};

use super::widgets::{badge, draw_check, toggle};
use super::{eyebrow, fmt_size, mix, smooth, sub_of, title_of, COMP_INCLUDES};
use crate::payload;
use crate::theme::Pal;
use crate::Setup;

pub(super) fn page(app: &mut Setup, ui: &mut Ui, t: &Pal, _now: f64) {
    let w = ui.available_width();
    let at = ui.cursor().min + vec2(0.0, 1.0);
    eyebrow(ui.painter(), at, "STEP 03 / 05", t.accent);
    ui.add_space(14.0);
    ui.label(title_of(t, if crate::identity::WITH_PLUGINS {
        "组件与系统集成"
    } else {
        "安装组件"
    }));
    ui.add_space(4.0);
    ui.label(sub_of(t, if crate::identity::WITH_PLUGINS {
        "点选需要的组件，以及希望 ZenFile 接管的系统入口。"
    } else {
        "点选需要的组件；安装位置与快捷方式可在下一步调整。"
    }));

    ui.add_space(12.0);
    // 精简版没有系统集成实现，标签页整块不出现，安装向导保持单页流程。
    #[cfg(feature = "plugins")]
    {
        tabs(app, ui, t, w);
        ui.add_space(10.0);
    }

    if app.feature_tab == 0 {
        components(app, ui, t, w);
        ui.add_space(10.0);
        ui.horizontal(|ui| {
            ui.label(RichText::new("快捷方式").size(10.5).color(t.text_faint));
            ui.add_space(8.0);
            toggle(ui, t, &mut app.start_shortcut, "开始菜单");
            ui.add_space(10.0);
            toggle(ui, t, &mut app.desktop_shortcut, "桌面");
        });
    } else {
        takeover(app, ui, t, w);
    }
}

fn tabs(app: &mut Setup, ui: &mut Ui, t: &Pal, w: f32) {
    let seg_w = 92.0;
    let seg_h = 26.0;
    let total_w = seg_w * 2.0 + 4.0;
    ui.horizontal(|ui| {
        let (bg_rect, _) = ui.allocate_exact_size(vec2(total_w, seg_h), Sense::hover());
        let p = ui.painter();
        p.rect_filled(bg_rect, CornerRadius::same(7), t.bg);
        p.rect_stroke(bg_rect, CornerRadius::same(7),
                      Stroke::new(1.0_f32, t.border), StrokeKind::Inside);
        let sel = smooth(ui.ctx(), egui::Id::new("zf-tab-sel"),
                         app.feature_tab as f32, 22.0);
        let hi_x = bg_rect.left() + 2.0 + sel * seg_w;
        let hi = egui::Rect::from_min_size(
            Pos2::new(hi_x, bg_rect.top() + 2.0), vec2(seg_w, seg_h - 4.0));
        p.rect_filled(hi, CornerRadius::same(6), t.accent_soft);
        for (i, name) in ["安装组件", "系统集成"].iter().enumerate() {
            let on = app.feature_tab == i;
            let item = egui::Rect::from_min_size(
                Pos2::new(bg_rect.left() + 2.0 + i as f32 * seg_w,
                          bg_rect.top() + 2.0),
                vec2(seg_w, seg_h - 4.0));
            let resp = ui.interact(item, egui::Id::new(("zf-tab", i)), Sense::click());
            let tc = if on { t.accent } else { t.text_sub };
            let gal = p.layout_no_wrap((*name).to_owned(),
                egui::FontId::new(11.5, egui::FontFamily::Proportional), tc);
            p.galley(item.center() - gal.size() * 0.5, gal, tc);
            if resp.clicked() { app.feature_tab = i; }
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.label(RichText::new(format!("预计占用 {}",
                fmt_size(crate::install::total_bytes(&app.options()))))
                .size(10.0).color(t.text_faint));
        });
        let _ = w;
    });
}

fn components(app: &mut Setup, ui: &mut Ui, t: &Pal, w: f32) {
    let gap = 10.0;
    let cw = ((w - gap) / 2.0).floor();
    for row in 0..2 {
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            for col in 0..2 {
                let i = row * 2 + col;
                let Some(c) = payload::COMPONENTS.get(i) else { continue };
                let on = c.required || app.comps.contains(c.key);
                ui.allocate_ui_with_layout(vec2(cw, 86.0),
                    Layout::top_down(Align::LEFT), |ui| {
                        let sel = smooth(ui.ctx(),
                            egui::Id::new(("zf-comp-sel", i)),
                            if on { 1.0 } else { 0.0 }, 18.0);
                        let fr = Frame::NONE
                            .fill(mix(t.bg, t.accent_soft, sel * 0.85))
                            .stroke(Stroke::new(1.0 + sel * 0.4,
                                                mix(t.border, t.accent, sel)))
                            .corner_radius(CornerRadius::same(9))
                            .inner_margin(egui::Margin::symmetric(12, 9));
                        let inner = fr.show(ui, |ui| {
                            ui.set_width(cw - 24.0);
                            ui.horizontal(|ui| {
                                let (boxr, _) = ui.allocate_exact_size(
                                    vec2(16.0, 16.0), Sense::hover());
                                draw_check(ui.painter(), boxr, sel, t);
                                ui.add_space(4.0);
                                ui.label(RichText::new(c.name).size(11.5)
                                    .color(t.text).strong());
                                let tc = if c.required { t.accent }
                                         else if on { t.ok } else { t.text_faint };
                                let right = ui.max_rect().right() - 6.0;
                                badge(ui.painter(),
                                      Pos2::new(right, ui.cursor().min.y + 8.0),
                                      tc, c.tag);
                            });
                            ui.add_space(3.0);
                            ui.add(Label::new(RichText::new(c.desc).size(9.6)
                                .color(t.text_sub)).wrap());
                            ui.add_space(2.0);
                            ui.add(Label::new(RichText::new(
                                format!("包含：{}", COMP_INCLUDES[i]))
                                .size(9.2).color(t.text_faint)).wrap());
                        });
                        let resp = ui.interact(inner.response.rect,
                            egui::Id::new(("zf-comp-card", i)), Sense::click());
                        if resp.clicked() && !c.required {
                            if on { app.comps.remove(c.key); }
                            else { app.comps.insert(c.key.to_owned()); }
                        }
                    });
            }
        });
        if row == 0 { ui.add_space(8.0); }
    }
}

fn takeover(app: &mut Setup, ui: &mut Ui, t: &Pal, w: f32) {
    let gap = 10.0;
    let cw = ((w - gap) / 2.0).floor();
    for row in 0..3 {
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            for col in 0..2 {
                let i = row * 2 + col;
                let Some(tk) = payload::TAKEOVERS.get(i) else { continue };
                let on = app.takeover & tk.bit != 0;
                ui.allocate_ui_with_layout(vec2(cw, 40.0),
                    Layout::top_down(Align::LEFT), |ui| {
                        let sel = smooth(ui.ctx(),
                            egui::Id::new(("zf-take-sel", i)),
                            if on { 1.0 } else { 0.0 }, 18.0);
                        let fr = Frame::NONE
                            .fill(mix(t.bg, t.accent_soft, sel * 0.85))
                            .stroke(Stroke::new(1.0 + sel * 0.4,
                                                mix(t.border, t.accent, sel)))
                            .corner_radius(CornerRadius::same(8))
                            .inner_margin(egui::Margin::symmetric(11, 7));
                        let inner = fr.show(ui, |ui| {
                            ui.set_width(cw - 22.0);
                            ui.horizontal(|ui| {
                                let (boxr, _) = ui.allocate_exact_size(
                                    vec2(13.0, 13.0), Sense::hover());
                                draw_check(ui.painter(), boxr, sel, t);
                                ui.add_space(4.0);
                                ui.label(RichText::new(tk.name).size(10.8)
                                    .color(t.text));
                            });
                            ui.add(Label::new(RichText::new(tk.desc).size(9.2)
                                .color(t.text_faint)).truncate());
                        });
                        let resp = ui.interact(inner.response.rect,
                            egui::Id::new(("zf-take-card", i)), Sense::click());
                        if resp.clicked() { app.takeover ^= tk.bit; }
                    });
            }
        });
        if row < 2 { ui.add_space(8.0); }
    }

    ui.add_space(10.0);
    ui.label(RichText::new("文件类型关联（可多选）").size(10.2).color(t.text_faint));
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        for (i, (name, _)) in payload::ASSOC_GROUPS.iter().enumerate() {
            let on = app.assoc & (1 << i) != 0;
            let sel = smooth(ui.ctx(), egui::Id::new(("zf-assoc-sel", i)),
                             if on { 1.0 } else { 0.0 }, 20.0);
            let (r, resp) = ui.allocate_exact_size(vec2(82.0, 24.0), Sense::click());
            let p = ui.painter();
            p.rect_filled(r, CornerRadius::same(7),
                          mix(t.bg, t.accent_soft, sel));
            p.rect_stroke(r, CornerRadius::same(7),
                          Stroke::new(1.0_f32, mix(t.border, t.accent, sel)),
                          StrokeKind::Inside);
            let tc = mix(t.text_sub, t.accent, sel);
            let gal = p.layout_no_wrap((*name).to_owned(),
                egui::FontId::new(10.2, egui::FontFamily::Proportional), tc);
            p.galley(r.center() - gal.size() * 0.5, gal, tc);
            if resp.clicked() { app.assoc ^= 1 << i; }
        }
    });
}
