mod common;
mod processes;
mod performance;
mod services;
mod connections;
mod history;
mod misc;

use egui::{Align2, CornerRadius, Rect, Sense, Stroke, Ui, pos2, vec2};

use super::super::{Draw, mono_icon, released_r, text};
use crate::anim;
use common::TasksTab;

const ID_TAB: &str = "argus-tasks-tab";

fn tab(ctx: &egui::Context) -> TasksTab {
    common::temp(ctx, ID_TAB, TasksTab::Processes)
}

pub(in crate::ui) fn draw_nav(d: &mut Draw, ui: &mut Ui) -> bool {
    let rect = ui.max_rect();
    let t = d.theme;
    let p = ui.painter().clone();
    p.rect_filled(rect, CornerRadius::ZERO, t.chrome);
    text(&p, pos2(rect.left() + 16.0, rect.top() + 24.0), Align2::LEFT_CENTER, "任务管理器", 13.0, t.text);
    p.line_segment([pos2(rect.left() + 12.0, rect.top() + 44.0), pos2(rect.right() - 12.0, rect.top() + 44.0)], Stroke::new(1.0_f32, t.border));
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(
        Rect::from_min_max(pos2(rect.left(), rect.top() + 52.0), rect.max)).id_salt("argus-tasks-side-nav"));
    egui::ScrollArea::vertical().id_salt("argus-tasks-side-scroll").auto_shrink([false, false]).show(&mut child, |ui| {
        let current = tab(d.ctx);
        for item in TasksTab::ALL {
            let r = Rect::from_min_size(pos2(rect.left() + 8.0, ui.cursor().top()), vec2(rect.width() - 16.0, 40.0));
            let resp = ui.interact(r, ui.id().with(("argus-tasks-side", item.label())), Sense::click());
            let on = item == current;
            let hv = common::fade(d.ctx, ("argus-tasks-side-h", item.label()), resp.hovered() && !on, anim::HOVER);
            if on || hv > 0.001 {
                p.rect_filled(r, CornerRadius::same(7), anim::mix(anim::dim(t.row_hover, hv), t.row_selected, if on { 1.0 } else { 0.0 }));
            }
            mono_icon(d, &p, item.icon(), Rect::from_center_size(pos2(r.left() + 20.0, r.center().y), vec2(16.0, 16.0)), if on { t.accent } else { t.text_sub });
            text(&p, pos2(r.left() + 38.0, r.center().y), Align2::LEFT_CENTER, item.label(), 11.5, if on { t.text } else { t.text_sub });
            if resp.hovered() { egui::show_tooltip(d.ctx, egui::LayerId::background(), resp.id, |ui| { ui.label(item.shortcut()); }); }
            if released_r(d, &resp) { common::save(d.ctx, ID_TAB, item); }
            ui.allocate_space(vec2(r.width(), 44.0));
        }
    });
    true
}

pub(in crate::ui) fn draw(d: &mut Draw, ui: &mut Ui, rect: Rect) {
    if rect.width() < 320.0 || rect.height() < 200.0 { return; }
    handle_shortcuts(d);
    let t = d.theme;
    let p = ui.painter().clone();
    p.rect_filled(rect, CornerRadius::ZERO, t.list_bg);
    let prefs = crate::taskprefs::get();
    let (content, nav_h) = if prefs.nav_side {
        (rect, 0.0)
    } else {
        let nav = Rect::from_min_size(rect.min, vec2(rect.width(), 44.0));
        draw_top_nav(d, ui, nav);
        (Rect::from_min_max(pos2(rect.left(), rect.top() + 44.0), rect.max), 44.0)
    };
    let _ = nav_h;
    let current = tab(d.ctx);
    match current {
        TasksTab::Processes => processes::draw(d, ui, content),
        TasksTab::Performance => performance::draw(d, ui, content),
        TasksTab::Services => services::draw_services(d, ui, content),
        TasksTab::Startup => services::draw_startup(d, ui, content),
        TasksTab::Connections => connections::draw(d, ui, content),
        TasksTab::History => history::draw(d, ui, content),
        TasksTab::Components => misc::draw_components(d, ui, content),
        TasksTab::Settings => misc::draw_settings(d, ui, content),
        TasksTab::About => misc::draw_about(d, ui, content),
    }
}

fn draw_top_nav(d: &mut Draw, ui: &Ui, r: Rect) {
    let t = d.theme;
    let p = ui.painter();
    p.rect_filled(r, CornerRadius::ZERO, t.chrome);
    p.line_segment([pos2(r.left(), r.bottom() - 0.5), pos2(r.right(), r.bottom() - 0.5)], Stroke::new(1.0_f32, t.border));
    let current = tab(d.ctx);
    let compact = r.width() < 720.0;
    let item_w = if compact { 42.0 } else { 76.0 };
    let mut x = r.left() + 8.0;
    for item in TasksTab::ALL {
        if x + item_w > r.right() - 8.0 { break; }
        let ir = Rect::from_min_size(pos2(x, r.top() + 5.0), vec2(item_w, 34.0));
        let resp = ui.interact(ir, ui.id().with(("argus-tasks-top", item.label())), Sense::click());
        let on = item == current;
        let hv = common::fade(d.ctx, ("argus-tasks-top-h", item.label()), resp.hovered() && !on, anim::HOVER);
        if on || hv > 0.001 {
            p.rect_filled(ir, CornerRadius::same(7), anim::mix(anim::dim(t.row_hover, hv), t.row_selected, if on { 1.0 } else { 0.0 }));
        }
        mono_icon(d, &p, item.icon(), Rect::from_center_size(pos2(if compact { ir.center().x } else { ir.left() + 18.0 }, ir.center().y), vec2(16.0, 16.0)), if on { t.accent } else { t.text_sub });
        if !compact {
            text(&p, pos2(ir.left() + 33.0, ir.center().y), Align2::LEFT_CENTER, item.label(), 11.0, if on { t.text } else { t.text_sub });
        }
        if on {
            p.rect_filled(Rect::from_min_size(pos2(ir.left() + 10.0, r.bottom() - 2.0), vec2(ir.width() - 20.0, 2.0)), CornerRadius::same(1), t.accent);
        }
        if resp.hovered() {
            let tip = if compact { format!("{}  {}", item.label(), item.shortcut()) } else { item.shortcut().into() };
            egui::show_tooltip(d.ctx, egui::LayerId::background(), resp.id, |ui| { ui.label(tip); });
        }
        if released_r(d, &resp) { common::save(d.ctx, ID_TAB, item); }
        x += item_w + 2.0;
    }
    if x < r.right() - 40.0 {
        text(&p, pos2(r.right() - 12.0, r.center().y), Align2::RIGHT_CENTER, "Ctrl+1…9", 9.5, t.text_faint);
    }
}

fn handle_shortcuts(d: &Draw) {
    let nums = [(egui::Key::Num1, TasksTab::Processes), (egui::Key::Num2, TasksTab::Performance),
        (egui::Key::Num3, TasksTab::Services), (egui::Key::Num4, TasksTab::Startup),
        (egui::Key::Num5, TasksTab::Connections), (egui::Key::Num6, TasksTab::History),
        (egui::Key::Num7, TasksTab::Components), (egui::Key::Num8, TasksTab::Settings),
        (egui::Key::Num9, TasksTab::About)];
    for (key, tab) in nums {
        if d.ctx.input(|i| i.modifiers.ctrl && !i.modifiers.shift && i.key_pressed(key)) {
            common::save(d.ctx, ID_TAB, tab);
            d.ctx.request_repaint();
            break;
        }
    }
}
