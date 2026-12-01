//! 自制开始菜单 / 通知中心 / 控制中心：独立视口，共用入场动效。

use egui::{Align2, Color32, FontId, Pos2, Rect, Vec2};

use super::launch::{self, AppEntry};
use super::layout::Density;
use super::pinned::{self, Pin};
use crate::monoicons::{MonoIcon, MonoIconCache};
use crate::theme::Theme;

pub const PANEL_W: f32 = 400.0;
pub const PANEL_H: f32 = 520.0;
const ROW_H: f32 = 32.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PanelKind { Start, Notify, Control }

impl PanelKind {
    const fn title(self) -> &'static str {
        match self { PanelKind::Start => "开始", PanelKind::Notify => "通知中心", PanelKind::Control => "控制中心" }
    }
}

#[derive(Default)]
pub struct PanelState {
    pub open: Option<PanelKind>,
    pub shown: Option<PanelKind>,
    pub alpha: f32,
    pub search: String,
    pub new_pin: String,
    pub apps: Vec<AppEntry>,
    pub apps_loaded: bool,
}

impl PanelState {
    pub fn toggle(&mut self, kind: PanelKind) {
        self.open = if self.open == Some(kind) { None } else { Some(kind) };
        if let Some(k) = self.open { self.shown = Some(k); }
    }

    pub fn close(&mut self) { self.open = None; }

    fn ensure_apps(&mut self) {
        if self.apps_loaded { return; }
        self.apps_loaded = true;
        self.apps = launch::scan_apps();
    }
}

/// 每帧推进开合动画；返回面板视口本帧是否应存在。
pub fn tick(ctx: &egui::Context, st: &mut PanelState) -> bool {
    let want = st.open.is_some();
    let t = crate::anim::fade(ctx, "zf-taskbar-panel", want, crate::anim::NORMAL);
    st.alpha = t;
    if !want && t < 0.01 { st.shown = None; }
    if st.open == Some(PanelKind::Start) { st.ensure_apps(); }
    st.shown.is_some() || want
}

fn builder(kind: PanelKind, bar_rect: (f32, f32, f32, f32), visible: bool) -> egui::ViewportBuilder {
    let ppp = 1.0_f32;
    let x = bar_rect.0 / ppp;
    let y = (bar_rect.1 - PANEL_H * ppp) / ppp;
    egui::ViewportBuilder::default()
        .with_title(kind.title())
        .with_decorations(false)
        .with_resizable(false)
        .with_inner_size([PANEL_W, PANEL_H])
        .with_min_inner_size([PANEL_W, PANEL_H])
        .with_max_inner_size([PANEL_W, PANEL_H])
        .with_position([x, y])
        .with_always_on_top()
        .with_taskbar(false)
        .with_active(false)
        .with_visible(visible)
}

/// 从任务栏根视口调用，绘制当前面板。
#[allow(clippy::too_many_arguments)]
pub fn show(
    ctx: &egui::Context,
    st: &mut PanelState,
    theme: &Theme,
    icons: &mut MonoIconCache,
    bar_rect: (f32, f32, f32, f32),
    density: Density,
    on_density: &mut Option<Density>,
    pins: &mut Vec<Pin>,
    pins_changed: &mut bool,
) {
    let Some(kind) = st.shown else { return };
    let gate = crate::popup::frame(ctx, "zf-taskbar-panel", st.open.is_some() || st.alpha > 0.01);
    let alpha = st.alpha;
    *on_density = None;
    let mut close = false;
    let mut launch_target: Option<String> = None;
    let mut add_pin = false;
    let mut remove_pin: Option<String> = None;
    let mut quick: Option<&'static str> = None;

    let state = &mut *st;
    let pins_ref = &mut *pins;
    let density_ref = density;
    let density_out = &mut *on_density;
    let close_ref = &mut close;
    let launch_ref = &mut launch_target;
    let add_ref = &mut add_pin;
    let remove_ref = &mut remove_pin;
    let quick_ref = &mut quick;
    let search_ref = &mut state.search;
    let new_pin_ref = &mut state.new_pin;
    let apps_ref = &state.apps;
    let alpha_ref = alpha;

    ctx.show_viewport_immediate(
        egui::ViewportId::from_hash_of(("zf-taskbar-panel", kind as u8)),
        builder(kind, bar_rect, gate.visible),
        move |vctx, class| {
            if class == egui::ViewportClass::Embedded { return; }
            vctx.set_style(ctx.style());
            let t = alpha_ref;
            egui::CentralPanel::default()
                .frame(egui::Frame::NONE)
                .show(vctx, |ui| {
                    let full = ui.max_rect();
                    let body = crate::anim::rise(full, t, 12.0);
                    let bg = crate::anim::dim(theme.popup, t);
                    ui.painter().rect_filled(body, egui::CornerRadius::same(10), bg);
                    ui.painter().rect_stroke(
                        body, egui::CornerRadius::same(10),
                        egui::Stroke::new(1.0_f32, crate::anim::dim(theme.divider, t)),
                        egui::StrokeKind::Inside,
                    );
                    let inner = body.shrink(12.0);
                    ui.allocate_rect(body, egui::Sense::hover());
                    ui.style_mut().visuals.widgets.inactive.bg_fill = Color32::TRANSPARENT;
                    ui.set_min_width(inner.width());

                    ui.vertical(|ui| {
                        header(ui, kind, theme, icons, t, close_ref);
                        ui.add_space(8.0);
                        match kind {
                            PanelKind::Start => start_body(
                                ui, search_ref, apps_ref, pins_ref, new_pin_ref,
                                add_ref, remove_ref, launch_ref, theme, t,
                            ),
                            PanelKind::Notify => notify_body(ui, launch_ref, quick_ref, theme, t),
                            PanelKind::Control => control_body(
                                ui, density_ref, density_out, quick_ref, theme, t,
                            ),
                        }
                    });
                });
        },
    );

    if close { st.close(); }
    if let Some(target) = launch_target { launch::open(&target); st.close(); }
    if let Some(path) = remove_pin {
        pins.retain(|p| p.path != path);
        pinned::save(pins);
        *pins_changed = true;
    }
    if add_pin && !st.new_pin.trim().is_empty() {
        let raw = st.new_pin.trim().to_string();
        let path = std::path::Path::new(&raw);
        let label = path.file_name().map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| raw.clone());
        pins.insert(0, Pin { path: raw, label });
        *pins = pinned::normalize(std::mem::take(pins));
        pinned::save(pins);
        st.new_pin.clear();
        *pins_changed = true;
    }
    if let Some(uri) = quick { launch::open(uri); st.close(); }
}

fn icon_tex(icons: &mut MonoIconCache, vctx: &egui::Context, icon: MonoIcon, px: u32, c: Color32)
    -> Option<egui::TextureHandle> {
    icons.get(vctx, icon, px, c)
}

fn header(
    ui: &mut egui::Ui, kind: PanelKind, theme: &Theme, icons: &mut MonoIconCache,
    t: f32, close: &mut bool,
) {
    let r = ui.available_rect_before_wrap();
    let h = Rect::from_min_size(r.min, Vec2::new(r.width(), 30.0));
    let fg = crate::anim::dim(theme.text, t);
    ui.painter().text(
        Pos2::new(h.left() + 6.0, h.center().y), Align2::LEFT_CENTER, kind.title(),
        FontId::proportional(14.0), fg,
    );
    let close_r = Rect::from_min_size(
        Pos2::new(h.right() - 28.0, h.top() + 3.0), Vec2::new(24.0, 24.0),
    );
    if icon_tex(icons, ui.ctx(), MonoIcon::Dismiss, 16, fg).is_some() {
        if ui.interact(close_r, ui.id().with("panel-close"), egui::Sense::click()).clicked() {
            *close = true;
        }
    }
    ui.allocate_rect(h, egui::Sense::hover());
}

fn start_body(
    ui: &mut egui::Ui, search: &mut String, apps: &[AppEntry], pins: &[Pin],
    new_pin: &mut String, add_pin: &mut bool, remove_pin: &mut Option<String>,
    launch: &mut Option<String>, theme: &Theme, t: f32,
) {
    let fg = crate::anim::dim(theme.text, t);
    let sub = crate::anim::dim(theme.text_sub, t);
    ui.add(egui::TextEdit::singleline(search).hint_text("搜索应用").desired_width(f32::INFINITY));
    ui.add_space(6.0);
    ui.label(egui::RichText::new("固定项").color(sub).size(11.0));
    egui::ScrollArea::vertical().max_height(140.0).show(ui, |ui| {
        for pin in pins.iter().take(pinned::MAX_PINS) {
            let row = ui.available_rect_before_wrap();
            let rr = Rect::from_min_size(row.min, Vec2::new(row.width(), ROW_H));
            let resp = ui.interact(rr, ui.id().with(("pin", &pin.path)), egui::Sense::click());
            ui.painter().text(Pos2::new(rr.left() + 6.0, rr.center().y), Align2::LEFT_CENTER,
                              elide(&pin.label, 30), FontId::proportional(12.0), fg);
            if resp.clicked() { *launch = Some(pin.path.clone()); }
            if resp.secondary_clicked() { *remove_pin = Some(pin.path.clone()); }
            ui.allocate_rect(rr, egui::Sense::hover());
        }
    });
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        ui.add(egui::TextEdit::singleline(new_pin).hint_text("文件或文件夹路径").desired_width(240.0));
        if ui.button("固定").clicked() { *add_pin = true; }
    });
    ui.add_space(6.0);
    ui.label(egui::RichText::new("所有应用").color(sub).size(11.0));
    let list = launch::matches(apps, search);
    egui::ScrollArea::vertical().show(ui, |ui| {
        for app in list.iter().take(300) {
            let row = ui.available_rect_before_wrap();
            let rr = Rect::from_min_size(row.min, Vec2::new(row.width(), ROW_H));
            let resp = ui.interact(rr, ui.id().with(("app", &app.target)), egui::Sense::click());
            if resp.hovered() {
                ui.painter().rect_filled(rr, egui::CornerRadius::same(4),
                    crate::anim::dim(theme.row_hover, t));
            }
            ui.painter().text(Pos2::new(rr.left() + 6.0, rr.center().y), Align2::LEFT_CENTER,
                              elide(&app.label, 30), FontId::proportional(12.0), fg);
            if resp.clicked() { *launch = Some(app.target.clone()); }
            ui.allocate_rect(rr, egui::Sense::hover());
        }
    });
}

fn notify_body(ui: &mut egui::Ui, launch: &mut Option<String>, quick: &mut Option<&'static str>,
               theme: &Theme, t: f32) {
    let fg = crate::anim::dim(theme.text, t);
    let sub = crate::anim::dim(theme.text_sub, t);
    let now = chrono::Local::now();
    ui.label(egui::RichText::new(now.format("%Y年%m月%d日").to_string()).color(fg).size(20.0));
    ui.label(egui::RichText::new(now.format("%H:%M:%S").to_string()).color(sub).size(13.0));
    ui.add_space(10.0);
    ui.label(egui::RichText::new("通知接管未启用（外壳层 P3 阶段）").color(sub).size(11.0));
    ui.add_space(10.0);
    quick_grid(ui, &[
        ("网络", "ms-settings:network-wifi"),
        ("蓝牙", "ms-settings:bluetooth"),
        ("显示", "ms-settings:display"),
        ("声音", "ms-settings:sound"),
    ], quick, theme, t);
    let _ = launch;
}

fn control_body(ui: &mut egui::Ui, density: Density, density_out: &mut Option<Density>,
                quick: &mut Option<&'static str>, theme: &Theme, t: f32) {
    ui.label(egui::RichText::new("快速设置").color(crate::anim::dim(theme.text_sub, t)).size(11.0));
    quick_grid(ui, &[
        ("网络", "ms-settings:network-wifi"),
        ("蓝牙", "ms-settings:bluetooth"),
        ("个性化", "ms-settings:personalization"),
        ("系统", "ms-settings:system"),
    ], quick, theme, t);
    ui.add_space(14.0);
    ui.label(egui::RichText::new("任务栏布局").color(crate::anim::dim(theme.text_sub, t)).size(11.0));
    ui.horizontal(|ui| {
        for d in [Density::Compact, Density::Full] {
            let label = match d { Density::Compact => "小图标", Density::Full => "标准" };
            let selected = density == d;
            if ui.selectable_label(selected, label).clicked() { *density_out = Some(d); }
        }
    });
}

fn quick_grid(ui: &mut egui::Ui, items: &[(&str, &'static str)],
              out: &mut Option<&'static str>, theme: &Theme, t: f32) {
    let w = (ui.available_width() - 8.0) / 2.0;
    for pair in items.chunks(2) {
        ui.horizontal(|ui| {
            for (label, uri) in pair {
                let rr = Rect::from_min_size(
                    Pos2::new(ui.cursor().left(), ui.cursor().top()), Vec2::new(w, 44.0));
                let resp = ui.interact(rr, ui.id().with(("quick", *uri)), egui::Sense::click());
                let c = crate::anim::dim(theme.control_bg, t);
                ui.painter().rect_filled(resp.rect, egui::CornerRadius::same(8), c);
                ui.painter().text(resp.rect.center(), Align2::CENTER_CENTER,
                                  *label, FontId::proportional(12.0),
                                  crate::anim::dim(theme.text, t));
                if resp.clicked() { *out = Some(*uri); }
            }
        });
        ui.add_space(4.0);
    }
}

fn elide(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars { return s.to_owned(); }
    let mut out: String = s.chars().take(max_chars.saturating_sub(1)).collect();
    out.push('…');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toggle_closes_same_panel() {
        let mut s = PanelState::default();
        s.toggle(PanelKind::Start);
        assert_eq!(s.open, Some(PanelKind::Start));
        s.toggle(PanelKind::Start);
        assert_eq!(s.open, None);
    }

    #[test]
    fn toggle_switches_panel() {
        let mut s = PanelState::default();
        s.toggle(PanelKind::Start);
        s.toggle(PanelKind::Control);
        assert_eq!(s.open, Some(PanelKind::Control));
        assert_eq!(s.shown, Some(PanelKind::Control));
    }

    #[test]
    fn elides_long_labels() {
        let s = "很长的标题".repeat(10);
        assert!(elide(&s, 12).ends_with('…'));
    }
}
