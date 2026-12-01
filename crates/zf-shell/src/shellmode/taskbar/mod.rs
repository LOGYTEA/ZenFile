//! 任务栏进程：模块化外壳条（固定项 / 窗口列表 / 预览 / 三面板）。

mod launch;
mod layout;
mod panels;
mod pinned;
mod preview;

use egui::{Align2, Color32, FontId, Rect};

use super::appbar::{self, AppBar, Edge};
#[cfg(windows)]
use super::appbar::BarRect;
use super::thumb::ThumbCache;
use super::winlist::{self, Button};
use layout::{Density, PANEL_TRAY_W};
use panels::PanelKind;

const TAKE_OVER_TASKBAR: bool = true;
const SAMPLE_MS: u64 = 500;
const CLOCK_MS: u64 = 1000;

struct BarApp {
    buttons: Vec<Button>,
    pins: Vec<pinned::Pin>,
    density: Density,
    last_sample: std::time::Instant,
    own_pid: u32,
    hover: std::collections::HashMap<String, f32>,
    revealed: bool,
    preview: preview::Hover,
    thumbs: ThumbCache,
    panel: panels::PanelState,
    icons: crate::monoicons::MonoIconCache,
    clock_text: String,
    appbar: Option<AppBar>,
    appbar_pending: Option<BarRect>,
    hwnd: isize,
    bar_rect: (f32, f32, f32, f32),
    diag_logged: bool,
    last_foreground: isize,
}

impl BarApp {
    fn new(hwnd: isize, bar_rect: (f32, f32, f32, f32), appbar_pending: Option<BarRect>) -> Self {
        Self {
            buttons: Vec::new(),
            pins: pinned::load(),
            density: Density::Compact,
            last_sample: std::time::Instant::now() - std::time::Duration::from_secs(1),
            own_pid: std::process::id(),
            hover: std::collections::HashMap::new(),
            revealed: false,
            preview: preview::Hover::default(),
            thumbs: ThumbCache::new(),
            panel: panels::PanelState::default(),
            icons: crate::monoicons::MonoIconCache::default(),
            clock_text: String::new(),
            appbar: None,
            appbar_pending,
            hwnd,
            bar_rect,
            diag_logged: false,
            last_foreground: 0,
        }
    }

    fn sample(&mut self, ctx: &egui::Context) {
        if self.last_sample.elapsed().as_millis() < SAMPLE_MS as u128 { return; }
        self.last_sample = std::time::Instant::now();
        if let Some(fg) = current_foreground() {
            if fg != self.hwnd { self.last_foreground = fg; }
        }
        let recs = winlist::collect(self.own_pid);
        let next = winlist::build_buttons(&recs, self.own_pid);
        if next != self.buttons {
            let alive: Vec<isize> = next.iter().flat_map(|b| b.windows.iter().copied()).collect();
            self.thumbs.retain_alive(&alive);
            self.buttons = next;
            ctx.request_repaint();
        }
        ctx.request_repaint_after(std::time::Duration::from_millis(SAMPLE_MS));
    }
}

impl eframe::App for BarApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if !self.revealed {
            self.revealed = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
            ctx.send_viewport_cmd(egui::ViewportCommand::WindowLevel(egui::WindowLevel::AlwaysOnTop));
        }
        if self.revealed {
            if let Some(monitor) = self.appbar_pending.take() {
                if TAKE_OVER_TASKBAR {
                    match AppBar::install(self.hwnd, Edge::Bottom, self.density.bar_h() as i32, monitor) {
                        Some(bar) => {
                            super::guard::log("taskbar: appbar registered");
                            self.appbar = Some(bar);
                        }
                        None => super::guard::log("taskbar: appbar failed; floating bar"),
                    }
                }
            }
        }
        if !self.diag_logged {
            self.diag_logged = true;
            super::guard::log(&format!("taskbar: first update hwnd={}", self.hwnd));
        }
        self.sample(ctx);

        let t = crate::theme::Theme::load(true, &crate::loader::paths().assets);
        let bg = t.surface;
        let fg = t.text;
        let accent = t.accent;
        let divider = t.divider;

        let now = chrono::Local::now();
        let clock = now.format("%H:%M").to_string();
        if clock != self.clock_text {
            self.clock_text = clock.clone();
            ctx.request_repaint();
        }
        ctx.request_repaint_after(std::time::Duration::from_millis(CLOCK_MS));

        let density = self.density;
        let mut start_rect = Rect::NOTHING;
        let mut slots: Vec<(preview::Target, Rect, String)> = Vec::new();

        egui::TopBottomPanel::bottom("zf-taskbar")
            .exact_height(density.bar_h())
            .frame(egui::Frame::NONE.fill(bg))
            .show(ctx, |ui| {
                let full = ui.max_rect();
                let p = ui.painter();
                p.hline(full.x_range(), full.top(), egui::Stroke::new(1.0_f32, divider));

                start_rect = layout::start_rect(full, density);
                let start_resp = ui.interact(start_rect, ui.id().with("start"), egui::Sense::click());
                draw_hover_bg(ui, start_rect, &mut self.hover, "start", accent, &t);
                draw_icon(ui, &mut self.icons, crate::monoicons::MonoIcon::Apps,
                          density.icon_px(), accent, start_rect.center());
                if start_resp.clicked() { self.panel.toggle(PanelKind::Start); }

                let items = self.buttons.len() + self.pins.len();
                let xs = layout::slot_xs(full, density, items);
                let mut idx = 0;
                let pins = self.pins.clone();
                for (i, pin) in pins.iter().enumerate() {
                    if idx >= xs.len() { break; }
                    let r = layout::slot_rect(full, density, xs[idx]);
                    let key = format!("pin:{i}");
                    let resp = ui.interact(r, ui.id().with(&key), egui::Sense::click());
                    draw_hover_bg(ui, r, &mut self.hover, &key, accent, &t);
                    let icon = icon_for_path(&pin.path);
                    draw_icon(ui, &mut self.icons, icon, density.icon_px(), fg, r.center());
                    if resp.clicked() { launch::open(&pin.path); }
                    if resp.secondary_clicked() {
                        self.pins.retain(|x| x.path != pin.path);
                        pinned::save(&self.pins);
                        ctx.request_repaint();
                    }
                    slots.push((preview::Target::Pin(i), r, pin.label.clone()));
                    idx += 1;
                }
                let buttons = self.buttons.clone();
                for (i, btn) in buttons.iter().enumerate() {
                    if idx >= xs.len() { break; }
                    let r = layout::slot_rect(full, density, xs[idx]);
                    let key = format!("win:{}", btn.pid);
                    let resp = ui.interact(r, ui.id().with(&key), egui::Sense::click());
                    draw_hover_bg(ui, r, &mut self.hover, &key, accent, &t);
                    if is_foreground(btn) {
                        p.rect_filled(Rect::from_min_size(r.min, egui::vec2(2.5, r.height())),
                                      egui::CornerRadius::same(2), accent);
                    }
                    draw_icon(ui, &mut self.icons, crate::monoicons::MonoIcon::Square,
                              density.icon_px(), fg, r.center());
                    if density == Density::Full {
                        p.text(egui::pos2(r.left() + 5.0, r.bottom() - 8.0), Align2::LEFT_CENTER,
                               elide(&btn.title, 10), FontId::proportional(9.0), fg);
                    }
                    if resp.clicked() {
                        if let Some(&hwnd) = btn.windows.first() {
                            toggle_window(hwnd, self.last_foreground);
                        }
                    }
                    slots.push((preview::Target::Window(i), r, btn.title.clone()));
                    idx += 1;
                }

                let clock_r = layout::clock_rect(full);
                p.text(egui::pos2(clock_r.center().x, clock_r.center().y - 5.0),
                       Align2::CENTER_CENTER, &clock, FontId::proportional(11.5), fg);
                let date = now.format("%Y/%m/%d").to_string();
                p.text(egui::pos2(clock_r.center().x, clock_r.center().y + 7.0),
                       Align2::CENTER_CENTER, &date, FontId::proportional(9.0), t.text_sub);

                let tray_r = layout::tray_rect(full);
                for (kind, icon) in [
                    (PanelKind::Notify, crate::monoicons::MonoIcon::Info),
                    (PanelKind::Control, crate::monoicons::MonoIcon::Settings),
                ] {
                    let btn = Rect::from_min_size(
                        egui::pos2(tray_r.left(), tray_r.top() + 4.0),
                        egui::vec2(PANEL_TRAY_W - 4.0, density.bar_h() - 8.0),
                    );
                    let resp = ui.interact(btn, ui.id().with(("tray", kind as u8)), egui::Sense::click());
                    draw_icon(ui, &mut self.icons, icon, density.icon_px(), fg, btn.center());
                    if resp.clicked() { self.panel.toggle(kind); }
                }

                if let Some(r) = self.preview.rect {
                    let title = match self.preview.selected {
                        Some(preview::Target::Pin(i)) => self.pins.get(i)
                            .map(|p| p.label.as_str()).unwrap_or(""),
                        Some(preview::Target::Window(i)) => self.buttons.get(i)
                            .map(|b| b.title.as_str()).unwrap_or(""),
                        None => "",
                    }.to_string();
                    preview::paint(ui, &self.preview, r, &self.pins, &self.buttons,
                                   &mut self.thumbs, self.hwnd, &title, bg, fg, density);
                }
            });

        let hovered = ctx.input(|i| i.pointer.hover_pos()).and_then(|pos| {
            slots.iter().find(|(_, r, _)| r.contains(pos)).map(|(t, r, _)| (*t, *r))
        });
        preview::update(&mut self.preview, ctx, hovered, &self.pins, &self.buttons, self.bar_rect);

        let mut density_change = None;
        let mut pins_changed = false;
        let panel_alive = panels::tick(ctx, &mut self.panel);
        if panel_alive {
            let t = crate::theme::Theme::load(true, &crate::loader::paths().assets);
            panels::show(ctx, &mut self.panel, &t, &mut self.icons, self.bar_rect,
                         density, &mut density_change, &mut self.pins, &mut pins_changed);
        }
        if let Some(d) = density_change {
            if let Some(bar) = self.appbar.as_mut() {
                let mon = appbar::primary_monitor();
                bar.reposition(d.bar_h() as i32, mon);
            }
            self.density = d;
            let mon = appbar::primary_monitor();
            let bar = appbar::bar_rect_for(Edge::Bottom, mon, d.bar_h() as i32);
            ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(
                egui::vec2(bar.width() as f32, d.bar_h())));
            ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(
                egui::pos2(bar.left as f32, bar.top as f32)));
            self.bar_rect = (bar.left as f32, bar.top as f32, bar.width() as f32, d.bar_h());
        }
        if pins_changed { ctx.request_repaint(); }
    }
}

fn draw_hover_bg(ui: &egui::Ui, r: Rect, hover: &mut std::collections::HashMap<String, f32>,
                 key: &str, accent: Color32, theme: &crate::theme::Theme) {
    let resp = ui.interact(r, ui.id().with(("hover", key)), egui::Sense::hover());
    let target = if resp.hovered() { 1.0 } else { 0.0 };
    let cur = hover.entry(key.to_owned()).or_insert(0.0);
    let step = ui.input(|i| i.stable_dt.clamp(0.0, 0.05)) / crate::anim::HOVER;
    if *cur < target { *cur = (*cur + step).min(1.0); }
    if *cur > target { *cur = (*cur - step).max(0.0); }
    if *cur > 0.0 && *cur < 1.0 { ui.ctx().request_repaint(); }
    let r = r.translate(egui::vec2(0.0, -1.0 * *cur));
    let a = 14.0 + 30.0 * *cur;
    ui.painter().rect_filled(r, egui::CornerRadius::same(6),
        Color32::from_rgba_unmultiplied(accent.r(), accent.g(), accent.b(), a as u8));
    let _ = theme;
}

fn draw_icon(ui: &egui::Ui, cache: &mut crate::monoicons::MonoIconCache,
             icon: crate::monoicons::MonoIcon, px: u32, color: Color32, center: egui::Pos2) {
    if let Some(tex) = cache.get(ui.ctx(), icon, px, color) {
        let size = egui::vec2(px as f32, px as f32);
        let r = Rect::from_center_size(center, size);
        let uv = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
        ui.painter().image(tex.id(), r, uv, color);
    }
}

fn icon_for_path(path: &str) -> crate::monoicons::MonoIcon {
    use crate::monoicons::MonoIcon;
    let p = std::path::Path::new(path);
    if p.is_dir() { return MonoIcon::FolderOpen; }
    match p.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase().as_str() {
        "txt" | "md" | "docx" | "pdf" | "log" => MonoIcon::Document,
        "png" | "jpg" | "jpeg" | "gif" | "webp" => MonoIcon::Color,
        "exe" | "msi" | "bat" | "ps1" => MonoIcon::Apps,
        _ => MonoIcon::Document,
    }
}

fn elide(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars { return s.to_owned(); }
    let mut out: String = s.chars().take(max_chars.saturating_sub(1)).collect();
    out.push('…');
    out
}

#[cfg(windows)]
fn is_foreground(btn: &Button) -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::GetForegroundWindow;
    let fg = unsafe { GetForegroundWindow() };
    !fg.is_null() && btn.windows.contains(&(fg as isize))
}

#[cfg(not(windows))]
fn is_foreground(_btn: &Button) -> bool { false }

#[cfg(windows)]
fn toggle_window(hwnd: isize, last_foreground: isize) {
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetForegroundWindow, GetWindowThreadProcessId, IsIconic, SetForegroundWindow, ShowWindow,
        SW_MINIMIZE, SW_RESTORE,
    };
    unsafe {
        let h = hwnd as HWND;
        let fg = GetForegroundWindow();
        let was_active = fg == h || last_foreground == hwnd;
        if was_active && IsIconic(h) == 0 { ShowWindow(h, SW_MINIMIZE); return; }
        if IsIconic(h) != 0 { ShowWindow(h, SW_RESTORE); }
        let me = GetCurrentThreadId();
        let fg_thread = GetWindowThreadProcessId(fg, std::ptr::null_mut());
        let target_thread = GetWindowThreadProcessId(h, std::ptr::null_mut());
        let mut attached: Vec<u32> = Vec::new();
        for th in [fg_thread, target_thread] {
            if th != 0 && th != me && !attached.contains(&th) {
                if AttachThreadInput(me, th, 1) != 0 { attached.push(th); }
            }
        }
        SetForegroundWindow(h);
        if GetForegroundWindow() != h {
            use windows_sys::Win32::UI::Input::KeyboardAndMouse::SetActiveWindow;
            use windows_sys::Win32::UI::WindowsAndMessaging::BringWindowToTop;
            BringWindowToTop(h);
            SetActiveWindow(h);
        }
        for th in attached { AttachThreadInput(me, th, 0); }
    }
}

#[cfg(not(windows))]
fn toggle_window(_hwnd: isize, _last_foreground: isize) {}

#[cfg(windows)]
fn current_foreground() -> Option<isize> {
    use windows_sys::Win32::UI::WindowsAndMessaging::GetForegroundWindow;
    let h = unsafe { GetForegroundWindow() };
    (!h.is_null()).then_some(h as isize)
}

#[cfg(not(windows))]
fn current_foreground() -> Option<isize> { None }

pub fn run() -> eframe::Result<()> {
    let Some(_mutex) = super::guard::claim_mutex(crate::edition::TASKBAR_MUTEX) else {
        super::guard::log("taskbar: another instance is already running");
        return Ok(());
    };
    super::guard::log("taskbar: start");

    struct RestoreOnDrop;
    impl Drop for RestoreOnDrop {
        fn drop(&mut self) {
            super::guard::show_system_taskbars();
            super::guard::log("taskbar: system taskbar restored");
        }
    }
    let _restore = RestoreOnDrop;

    if TAKE_OVER_TASKBAR {
        let n = super::guard::hide_system_taskbars();
        super::guard::log(&format!("taskbar: hid {n} system taskbar(s)"));
    }

    let monitor = appbar::primary_monitor();
    let density = Density::Compact;
    let bar = appbar::bar_rect_for(Edge::Bottom, monitor, density.bar_h() as i32);
    let viewport = egui::ViewportBuilder::default()
        .with_title(crate::edition::TASKBAR_TITLE)
        .with_decorations(false)
        .with_resizable(false)
        .with_taskbar(false)
        .with_always_on_top()
        .with_inner_size([bar.width() as f32, density.bar_h()])
        .with_min_inner_size([bar.width() as f32, density.bar_h()])
        .with_max_inner_size([bar.width() as f32, density.bar_h()])
        .with_position([bar.left as f32, bar.top as f32]);
    let options = eframe::NativeOptions { viewport, ..Default::default() };
    let bar_rect = (bar.left as f32, bar.top as f32, bar.width() as f32, density.bar_h());
    eframe::run_native(
        crate::edition::TASKBAR_TITLE,
        options,
        Box::new(move |cc| {
            crate::theme::configure_fonts(&cc.egui_ctx);
            let hwnd = find_own_window();
            Ok(Box::new(BarApp::new(hwnd, bar_rect, Some(monitor))) as Box<dyn eframe::App>)
        }),
    )
}

#[cfg(windows)]
fn find_own_window() -> isize {
    use windows_sys::Win32::UI::WindowsAndMessaging::FindWindowW;
    let title = super::wide(crate::edition::TASKBAR_TITLE);
    unsafe { FindWindowW(std::ptr::null(), title.as_ptr()) as isize }
}

#[cfg(not(windows))]
fn find_own_window() -> isize { 0 }

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn elides_long_titles() {
        assert_eq!(elide("短", 20), "短");
        assert!(elide(&"长".repeat(30), 8).ends_with('…'));
    }

    #[test]
    fn take_over_is_enabled() {
        assert!(TAKE_OVER_TASKBAR);
    }

    #[test]
    fn density_defaults_to_compact() {
        let d = Density::Compact;
        assert!(d.bar_h() < Density::Full.bar_h());
    }
}
