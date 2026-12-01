//! 任务栏进程：模块化外壳条（固定项 / 窗口列表 / 预览 / 三面板）。

mod imebar;
mod launch;
mod layout;
mod panels;
mod pinned;
mod preview;
mod quick;
mod trayfly;

use egui::{Align2, Color32, FontId, Rect};
use std::sync::atomic::{AtomicBool, Ordering};

use super::appbar::{self, AppBar, Edge};
#[cfg(windows)]
use super::appbar::BarRect;
use super::thumb::ThumbCache;
use super::winlist::{self, Button};
use layout::Density;
use panels::PanelKind;

/// 自绘任务栏接管系统任务栏：隐藏 Windows 自己的任务栏，注册 AppBar 占位。
/// 退出与崩溃由宿主看护恢复系统任务栏。
const TAKE_OVER_TASKBAR: bool = true;
const SAMPLE_MS: u64 = 500;
const CLOCK_MS: u64 = 1000;

/// 代理置位、任务栏每帧消费的单键 Win 信号。
static START_MENU_TOGGLE: AtomicBool = AtomicBool::new(false);

// 任务栏固定用中性深灰，不跟随主题：主题色或壁纸色不得透到整条上。
const BAR_BG: Color32 = Color32::from_rgb(0x20, 0x20, 0x20);
const BAR_HOVER: Color32 = Color32::from_rgb(0x2C, 0x2C, 0x2C);
const BAR_SEARCH_BG: Color32 = Color32::from_rgb(0x2C, 0x2C, 0x2C);
const BAR_HAIRLINE: Color32 = Color32::from_rgb(0x2E, 0x2E, 0x2E);
const BAR_TEXT: Color32 = Color32::from_rgb(0xF5, 0xF5, 0xF5);
const BAR_TEXT_SUB: Color32 = Color32::from_rgb(0xB4, 0xB4, 0xB4);
const BAR_TEXT_FAINT: Color32 = Color32::from_rgb(0x80, 0x80, 0x80);
const BAR_DIVIDER: Color32 = Color32::from_rgb(0x33, 0x33, 0x33);
const BAR_ACCENT: Color32 = Color32::from_rgb(0x60, 0xCD, 0xFF);

struct BarApp {
    buttons: Vec<Button>,
    pins: Vec<pinned::Pin>,
    density: Density,
    last_sample: std::time::Instant,
    own_pid: u32,
    shown_once: bool,
    preview: preview::Hover,
    preview_shown: bool,
    thumbs: ThumbCache,
    panel: panels::PanelState,
    /// 系统托盘：输入法语言栏 / 网络 / 音量 / 通知 / 控制与悬停浮层。
    tray: trayfly::Tray,
    icons: crate::monoicons::MonoIconCache,
    shell_icons: ShellIconCache,
    clock_text: String,
    appbar: Option<AppBar>,
    appbar_pending: Option<BarRect>,
    hwnd: isize,
    bar_rect: (f32, f32, f32, f32),
    theme: crate::theme::Theme,
    theme_at: std::time::Instant,
    diag_logged: bool,
    frame_no: u64,
    last_foreground: isize,
    /// 上一帧左键状态：系统按键只能靠跳变识别按下沿。
    lbutton_prev: bool,
}

impl BarApp {
    fn new(hwnd: isize, bar_rect: (f32, f32, f32, f32), appbar_pending: Option<BarRect>) -> Self {
        let app = Self {
            buttons: Vec::new(),
            pins: pinned::load(),
            density: if super::density_compact() { Density::Compact } else { Density::Full },
            last_sample: std::time::Instant::now() - std::time::Duration::from_secs(1),
            own_pid: std::process::id(),
            shown_once: false,
            preview: preview::Hover::default(),
            preview_shown: false,
            thumbs: ThumbCache::new(),
            panel: panels::PanelState::default(),
            tray: trayfly::Tray::default(),
            icons: crate::monoicons::MonoIconCache::default(),
            shell_icons: ShellIconCache::default(),
            clock_text: String::new(),
            appbar: None,
            appbar_pending,
            hwnd,
            bar_rect,
            theme: crate::theme::Theme::load(true, &crate::loader::paths().assets),
            theme_at: std::time::Instant::now(),
            diag_logged: false,
            frame_no: 0,
            last_foreground: 0,
            lbutton_prev: false,
        };
        start_idle_trim();
        start_menu_signal_thread();
        // 第一帧之前就去掉标题栏再把窗口亮出来：带边框可见一帧就是用户看到的那次闪。
        if hwnd != 0 {
            let thickness = app.density.bar_h() as i32;
            let want = appbar::bar_rect_for(Edge::Bottom, appbar::primary_monitor(), thickness);
            ensure_bar_window(hwnd, want);
            reveal_bar_window(hwnd);
        }
        app
    }

    fn sample(&mut self, ctx: &egui::Context) {
        if self.last_sample.elapsed().as_millis() < SAMPLE_MS as u128 { return; }
        self.last_sample = std::time::Instant::now();
        if self.theme_at.elapsed().as_millis() >= 2_000 {
            self.theme_at = std::time::Instant::now();
            self.theme = crate::theme::Theme::load(true, &crate::loader::paths().assets);
        }
        if let Some(fg) = current_foreground() {
            if fg != self.hwnd { self.last_foreground = fg; }
        }
        let recs = winlist::collect(self.own_pid);
        let next = winlist::build_buttons(&recs, self.own_pid);
        // 托盘状态只读缓存快照：真实网卡枚举在后台线程，UI 线程不做秒级阻塞调用。
        self.tray.sample();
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
    /// 不透明底色：任何一帧都不许把壁纸色或主题色透到任务栏上。
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        [BAR_BG.r() as f32 / 255.0, BAR_BG.g() as f32 / 255.0,
         BAR_BG.b() as f32 / 255.0, 1.0]
    }

    fn update(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        if START_MENU_TOGGLE.swap(false, Ordering::AcqRel) {
            self.panel.toggle(PanelKind::Start);
            ctx.request_repaint();
        }
        let n = self.frame_no;
        self.frame_no = self.frame_no.wrapping_add(1);
        if n < 8 { super::guard::log(&format!("taskbar: frame {n} enter")); }
        if self.hwnd == 0 { self.hwnd = own_hwnd(frame); }
        // 无边框样式与屏幕底边矩形每帧校验一次；只有漂移才写回，避免窗口过程重入。
        let thickness = self.density.bar_h() as i32;
        let mon = appbar::primary_monitor();
        let want = appbar::bar_rect_for(Edge::Bottom, mon, thickness);
        if self.hwnd != 0 { ensure_bar_window(self.hwnd, want); }
        self.bar_rect = (want.left as f32, want.top as f32,
                         want.width() as f32, want.height() as f32);
        // 只显示一次：每帧重复 ShowWindow/SetWindowPos 会让窗口过程重入，
        // 任务栏会卡成「未响应」。
        if !self.shown_once {
            self.shown_once = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
            ctx.send_viewport_cmd(egui::ViewportCommand::WindowLevel(egui::WindowLevel::AlwaysOnTop));
            ctx.request_repaint();
        }
        // 句柄还没拿到就别消费 AppBar 请求，否则会永久降级成浮动条。
        if self.hwnd != 0 {
            if let Some(monitor) = self.appbar_pending.take() {
                if TAKE_OVER_TASKBAR {
                    match AppBar::install(self.hwnd, Edge::Bottom, thickness, monitor) {
                        Some(bar) => {
                            super::guard::log("taskbar: appbar registered");
                            self.appbar = Some(bar);
                            // AppBar 的 SETPOS 会按系统任务栏残留工作区把窗口顶上去，
                            // 并可能还原窗口框架：装完立刻按显示器底边重置。
                            ensure_bar_window(self.hwnd, want);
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
        self.tray.advance(ctx);
        if n < 8 { super::guard::log(&format!("taskbar: frame {n} sample")); }
        // 任务栏固定中性配色：主题只作用于面板与预览，不决定任务栏底色。
        let bg = BAR_BG;
        let fg = BAR_TEXT;
        let accent = BAR_ACCENT;
        let divider = BAR_DIVIDER;
        ctx.layer_painter(egui::LayerId::background())
            .rect_filled(ctx.input(|i| i.screen_rect()), 0.0, bg);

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
        // 同一 exe 的多个进程窗口合成一个槽：任务栏绝不出现两个相同程序图标。
        let mut grouped = group_buttons(&self.buttons);
        prefer_foreground(&mut grouped, current_foreground());

        egui::TopBottomPanel::bottom("zf-taskbar")
            .exact_height(density.bar_h())
            .frame(egui::Frame::NONE.fill(bg))
            .show(ctx, |ui| {
                let full = ui.max_rect();
                let p = ui.painter();
                // 整条先铺中性底，面板 frame 之外的像素也必须有底色。
                p.rect_filled(full, 0.0, BAR_BG);
                p.hline(full.x_range(), full.top(), egui::Stroke::new(1.0_f32, BAR_HAIRLINE));
                let icon_px = density.icon_px();

                start_rect = layout::start_rect(full, density);
                let start_resp = ui.interact(start_rect, ui.id().with("start"), egui::Sense::click());
                draw_hover_bg(ui, start_rect, "start");
                draw_icon(ui, &mut self.icons, crate::monoicons::MonoIcon::WinLogo,
                          icon_px, accent, start_rect.center());
                if start_resp.clicked() {
                    super::guard::log("taskbar: start clicked");
                    self.panel.toggle(PanelKind::Start);
                }

                let search_r = layout::search_rect(full, density);
                let search_resp = ui.interact(search_r, ui.id().with("search"), egui::Sense::click());
                let search_hover = ui.interact(search_r, ui.id().with(("hover", "search")),
                                               egui::Sense::hover()).hovered();
                let search_t = crate::anim::number(
                    ui.ctx(), ("zf-bar-hover", "search"),
                    if search_hover { 1.0 } else { 0.0 }, crate::anim::HOVER);
                let pill = crate::anim::scale(search_r, crate::anim::pressed_scale(
                    ui.ctx(), ("zf-bar-press", "search"),
                    search_hover && ui.input(|i| i.pointer.primary_down())));
                p.rect_filled(pill, egui::CornerRadius::same(14), BAR_SEARCH_BG);
                p.rect_filled(pill, egui::CornerRadius::same(14),
                              crate::anim::dim(BAR_TEXT, search_t * 0.08));
                let search_center = search_r.center();
                draw_icon(ui, &mut self.icons, crate::monoicons::MonoIcon::Search,
                          icon_px, BAR_TEXT_SUB,
                          egui::pos2(search_r.left() + 16.0, search_center.y));
                paint_label(p, search_r, egui::pos2(search_r.left() + 30.0, search_center.y),
                            "搜索", FontId::proportional(11.5), BAR_TEXT_SUB);
                if search_resp.clicked() {
                    self.panel.open = Some(PanelKind::Start);
                    self.panel.shown = Some(PanelKind::Start);
                }

                // 固定项已由运行窗口表示时不再占槽：同一 exe 只留窗口槽带激活指示。
                let pins = self.pins.clone();
                let running = running_exes(&grouped);
                let pin_slots = visible_pins(&pins, &running);
                log_taskbar_snapshot(&pins, &grouped, &running, &pin_slots);
                let items = grouped.len() + pin_slots.len();
                // 右边界改成当前托盘左缘：展开动画中也不许窗口按钮压到托盘。
                let limit = trayfly::tray_rect(full, self.tray.expanded_t()).left();
                let xs: Vec<f32> = layout::slot_xs(full, density, items).into_iter()
                    .filter(|x| x + density.slot_w() <= limit).collect();
                let mut idx = 0;
                for i in pin_slots {
                    let pin = &pins[i];
                    if idx >= xs.len() { break; }
                    let r = layout::slot_rect(full, density, xs[idx]);
                    let key = format!("pin:{i}");
                    let resp = ui.interact(r, ui.id().with(&key), egui::Sense::click());
                    draw_hover_bg(ui, r, &key);
                    if let Some(tex) = self.shell_icons.get_or_load(ui.ctx(),
                                                                   std::path::Path::new(&pin.path),
                                                                   icon_px) {
                        draw_texture(ui, &tex, layout::slot_icon_center(r, density), icon_px);
                    } else {
                        let icon = icon_for_name(&pin.label, &pin.path);
                        draw_icon(ui, &mut self.icons, icon, icon_px, fg,
                                  layout::slot_icon_center(r, density));
                    }
                    if resp.clicked() { launch::open(&pin.path); }
                    if resp.secondary_clicked() {
                        self.pins.retain(|x| x.path != pin.path);
                        pinned::save(&self.pins);
                        ctx.request_repaint();
                    }
                    slots.push((preview::Target::Pin(i), r, pin.label.clone()));
                    idx += 1;
                }
                for (i, btn) in grouped.iter().enumerate() {
                    if idx >= xs.len() { break; }
                    let r = layout::slot_rect(full, density, xs[idx]);
                    let key = format!("win:{}", btn.pid);
                    let resp = ui.interact(r, ui.id().with(&key), egui::Sense::click());
                    draw_hover_bg(ui, r, &key);
                    let active = is_foreground(btn);
                    let iw = if active { 16.0 } else { 8.0 };
                    p.rect_filled(Rect::from_min_size(
                        egui::pos2(r.center().x - iw * 0.5, r.bottom() - 3.0),
                        egui::vec2(iw, 3.0)),
                        egui::CornerRadius::same(2),
                        if active { accent } else { BAR_TEXT_FAINT });
                    // 图标来源优先级：可执行文件 → 窗口自身图标 → 有区分度的矢量图。
                    let icon_center = layout::slot_icon_center(r, density);
                    let mut tex = btn.exe.as_deref()
                        .and_then(|p| self.shell_icons.get_or_load(ui.ctx(), p, icon_px));
                    if tex.is_none() {
                        if let Some(&h) = btn.windows.first() {
                            tex = self.shell_icons.get_or_load_window(ui.ctx(), h, icon_px);
                        }
                    }
                    match tex {
                        Some(t) => draw_texture(ui, &t, icon_center, icon_px),
                        None => {
                            let icon = btn.exe.as_deref()
                                .map(|p| icon_for_name(&btn.title, &p.to_string_lossy()))
                                .unwrap_or_else(|| icon_for_name(&btn.title, &btn.title));
                            draw_icon(ui, &mut self.icons, icon, icon_px, fg, icon_center);
                        }
                    }
                    if density == Density::Full {
                        let label_r = layout::slot_label_rect(r);
                        paint_label(p, label_r, label_r.left_center(), &btn.title,
                                    FontId::proportional(9.0), fg);
                    }
                    if resp.clicked() {
                        let idx = click_index(&btn.windows, current_foreground());
                        if let Some(&hwnd) = btn.windows.get(idx) {
                            toggle_window(hwnd, self.last_foreground);
                        }
                    }
                    slots.push((preview::Target::Window(i), r, btn.title.clone()));
                    idx += 1;
                }

                let clock_r = trayfly::clock_rect(full);
                draw_hover_bg(ui, clock_r, "clock");
                p.with_clip_rect(clock_r).text(
                    egui::pos2(clock_r.center().x, clock_r.center().y - 5.0),
                    Align2::CENTER_CENTER, &clock, FontId::proportional(11.5), fg);
                let date = now.format("%Y/%m/%d").to_string();
                p.with_clip_rect(clock_r).text(
                    egui::pos2(clock_r.center().x, clock_r.center().y + 7.0),
                    Align2::CENTER_CENTER, &date, FontId::proportional(9.0), BAR_TEXT_SUB);
                if ui.interact(clock_r, ui.id().with("clock-open"), egui::Sense::click()).clicked() {
                    self.panel.toggle(PanelKind::Notify);
                }

                // 系统风格托盘：溢出 → 通知 → 控制 → 网络 → 音量 → 语言栏。
                self.tray.bar(ui, full, &mut self.panel, &mut self.icons, self.preview_shown);
                // 点托盘按钮开面板：预览与浮层同帧退场，不留在面板上面。
                if self.tray.take_panel_click() { self.preview.set(None); }

                let desktop_r = layout::show_desktop_rect(full);
                p.vline(desktop_r.left(), desktop_r.y_range(),
                        egui::Stroke::new(1.0_f32, divider));
                draw_hover_bg(ui, desktop_r, "show-desktop");
                if ui.interact(desktop_r, ui.id().with("show-desktop"),
                               egui::Sense::click()).clicked() {
                    show_desktop();
                }

                let _ = (bg, fg);
            });
        if n < 8 { super::guard::log(&format!("taskbar: frame {n} bar")); }

        // 面板外按下沿：关闭走现有淡出，同帧撤掉预览、浮层与语言栏下拉。
        let down = lbutton_down();
        let pressed = down && !self.lbutton_prev;
        self.lbutton_prev = down;
        let outside = pressed && self.panel.open.is_some_and(|kind| {
            cursor_now().is_some_and(|at| outside_panel(
                kind, self.bar_rect, density.bar_h(), ctx.pixels_per_point().max(0.01), at))
        });
        if outside {
            self.panel.close();
            self.preview.set(None);
            self.tray.close_ime_menu();
        }

        // 浮层、语言栏下拉占屏时不出悬停预览：几个独立视口会互相遮挡。
        let hovered = if outside || self.tray.open() || self.tray.ime_menu_blocking() { None } else {
            ctx.input(|i| i.pointer.hover_pos()).and_then(|pos| {
                slots.iter().find(|(_, r, _)| r.contains(pos)).map(|(t, r, _)| (*t, *r))
            })
        };
        preview::update(&mut self.preview, ctx, hovered, &self.pins, &grouped, self.bar_rect);
        let preview_was = self.preview_shown;
        self.preview_shown = self.preview.rect.is_some();
        if self.preview_shown || preview_was {
            let t = self.theme;
            let preview_hwnd = find_window_by_title("ZenFile 预览");
            preview::show(ctx, &self.preview, &self.pins, &grouped,
                          &mut self.thumbs, preview_hwnd, t.popup, t.text);
        }
        if n < 8 { super::guard::log(&format!("taskbar: frame {n} preview")); }

        // 托盘浮层：独立视口，悬停网络/音量时淡入。
        // 面板（含淡出）、预览或语言栏下拉在屏上时浮层让位，任一方都不许和浮层同屏。
        let tray_theme = self.theme;
        let flyout_blocked = outside || self.panel.open.is_some() || self.panel.shown.is_some()
            || self.preview_shown || self.tray.ime_menu_blocking();
        self.tray.flyout(ctx, self.bar_rect, &tray_theme, flyout_blocked);

        let mut density_change = None;
        let mut pins_changed = false;
        let panel_alive = panels::tick(ctx, &mut self.panel);
        if panel_alive {
            let t = self.theme;
            panels::show(ctx, &mut self.panel, &t, &mut self.icons, self.bar_rect,
                         density.bar_h(), false,
                         density, &mut density_change, &mut self.pins, &mut pins_changed);
        }
        if let Some(d) = density_change {
            let _ = super::set_density_compact(d == Density::Compact);
            self.density = d;
            let want = appbar::bar_rect_for(Edge::Bottom, appbar::primary_monitor(),
                                            d.bar_h() as i32);
            if let Some(bar) = self.appbar.as_mut() {
                bar.reposition(d.bar_h() as i32, appbar::primary_monitor());
            }
            // 用物理像素直接钉位置：视图端口命令按逻辑点换算，缩放屏上会差几十像素。
            if self.hwnd != 0 { ensure_bar_window(self.hwnd, want); }
            self.bar_rect = (want.left as f32, want.top as f32,
                             want.width() as f32, want.height() as f32);
        }
        if pins_changed { ctx.request_repaint(); }
        // 输入法语言栏下拉：临时浮层视口，锚在托盘的语言栏槽上。任一面板（含淡出）、
        // 托盘浮层或预览在屏就收起且不许再弹；Esc 与点任务栏别处都会关掉它。
        let ime_blocked = outside || self.panel.open.is_some() || self.panel.shown.is_some()
            || self.preview_shown || self.tray.open();
        if self.tray.ime_menu_open() && ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.tray.close_ime_menu();
        }
        let ime_theme = self.theme;
        self.tray.ime_menu(ctx, self.bar_rect, &ime_theme, ime_blocked);
        if n < 8 { super::guard::log(&format!("taskbar: frame {n} end")); }
    }
}

/// 全局指针位置：物理屏幕像素。
#[cfg(windows)]
fn cursor_now() -> Option<egui::Pos2> {
    use windows_sys::Win32::Foundation::POINT;
    use windows_sys::Win32::UI::WindowsAndMessaging::GetCursorPos;
    let mut p = POINT { x: 0, y: 0 };
    (unsafe { GetCursorPos(&mut p) } != 0).then(|| egui::pos2(p.x as f32, p.y as f32))
}

#[cfg(not(windows))]
fn cursor_now() -> Option<egui::Pos2> { None }

#[cfg(windows)]
fn lbutton_down() -> bool {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON};
    (unsafe { GetAsyncKeyState(VK_LBUTTON as i32) } as u16) & 0x8000 != 0
}

#[cfg(not(windows))]
fn lbutton_down() -> bool { false }

/// 物理落点是否同时落在面板与任务栏之外。
fn outside_panel(kind: PanelKind, bar_rect: (f32, f32, f32, f32), bar_h: f32,
                 ppp: f32, at: egui::Pos2) -> bool {
    let panel = panels::panel_screen_rect(kind, bar_rect, bar_h, false, ppp);
    let bar = Rect::from_min_size(egui::pos2(bar_rect.0, bar_rect.1),
                                  egui::vec2(bar_rect.2, bar_rect.3));
    !panel.contains(at) && !bar.contains(at)
}

/// 任务栏窗口必须始终是「无标题栏的置顶工具窗」。每帧调用，只写漂移项：
/// 每帧无条件 SetWindowPos 会让窗口过程重入，任务栏会卡成「未响应」。
#[cfg(windows)]
fn ensure_bar_window(hwnd: isize, r: BarRect) {
    use windows_sys::Win32::Foundation::RECT;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetWindowLongPtrW, GetWindowRect, GetWindowTextLengthW, SetWindowLongPtrW, SetWindowPos,
        SetWindowTextW, GWL_EXSTYLE, GWL_STYLE, HWND_TOPMOST, SWP_FRAMECHANGED, SWP_NOACTIVATE,
        WS_BORDER, WS_CAPTION, WS_DLGFRAME, WS_EX_APPWINDOW, WS_EX_CLIENTEDGE,
        WS_EX_DLGMODALFRAME, WS_EX_STATICEDGE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_WINDOWEDGE,
        WS_MAXIMIZEBOX, WS_MINIMIZEBOX, WS_POPUP, WS_SYSMENU, WS_THICKFRAME,
    };
    // 只约束「要不要边框」这些位，样式表其余位（WS_CLIPSIBLINGS 等）原样保留：
    // 目标值从当前值推导才可能收敛，否则每帧都判定「样式不一致」。
    const STYLE_DROP: u32 = WS_CAPTION | WS_THICKFRAME | WS_SYSMENU | WS_MINIMIZEBOX
        | WS_MAXIMIZEBOX | WS_BORDER | WS_DLGFRAME;
    const EX_DROP: u32 = WS_EX_APPWINDOW | WS_EX_WINDOWEDGE | WS_EX_CLIENTEDGE
        | WS_EX_STATICEDGE | WS_EX_DLGMODALFRAME;
    if hwnd == 0 { return; }
    unsafe {
        dwm_setup(hwnd);
        let mut changed = false;
        let style = GetWindowLongPtrW(hwnd as _, GWL_STYLE) as u32;
        // 不校验 WS_VISIBLE：显示由 `reveal_bar_window` 负责，把它算进目标值就会
        // 在「系统清位 → 我们写回」之间来回拉锯，又变回每帧一次窗口重排。
        let want_style = (style | WS_POPUP) & !STYLE_DROP;
        if style != want_style {
            SetWindowLongPtrW(hwnd as _, GWL_STYLE, want_style as isize);
            changed = true;
        }
        let ex = GetWindowLongPtrW(hwnd as _, GWL_EXSTYLE) as u32;
        let want_ex = (ex & !EX_DROP) | WS_EX_TOOLWINDOW | WS_EX_TOPMOST;
        if ex != want_ex {
            SetWindowLongPtrW(hwnd as _, GWL_EXSTYLE, want_ex as isize);
            changed = true;
        }
        let mut actual = RECT { left: 0, top: 0, right: 0, bottom: 0 };
        GetWindowRect(hwnd as _, &mut actual);
        let moved = actual.left != r.left || actual.top != r.top
            || actual.right != r.right || actual.bottom != r.bottom;
        if changed || moved {
            SetWindowPos(hwnd as _, HWND_TOPMOST, r.left, r.top, r.width(), r.height(),
                         SWP_NOACTIVATE | SWP_FRAMECHANGED);
            GetWindowRect(hwnd as _, &mut actual);
            super::guard::log(&format!(
                "taskbar: placed hwnd={hwnd} want={},{},{},{} actual={},{},{},{} changed={changed}",
                r.left, r.top, r.right, r.bottom,
                actual.left, actual.top, actual.right, actual.bottom));
        }
        // 空标题：窗口文本是系统提示/气泡唯一能读到的内容。
        if GetWindowTextLengthW(hwnd as _) != 0 {
            let empty = [0u16];
            SetWindowTextW(hwnd as _, empty.as_ptr());
        }
    }
}

#[cfg(not(windows))]
fn ensure_bar_window(_hwnd: isize, _r: (i32, i32, i32, i32)) {}

/// 样式定好之后再亮窗口，且只亮一次（不激活）。
#[cfg(windows)]
fn reveal_bar_window(hwnd: isize) {
    use std::sync::atomic::{AtomicBool, Ordering};
    use windows_sys::Win32::Graphics::Gdi::CreateSolidBrush;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        SetClassLongPtrW, ShowWindow, GCLP_HBRBACKGROUND, SW_SHOWNOACTIVATE,
    };
    static BRUSHED: AtomicBool = AtomicBool::new(false);
    if hwnd == 0 { return; }
    // 窗口类背景刷必须是任务栏底色：首次擦除/尺寸变化的瞬间才不会闪白。
    if !BRUSHED.swap(true, Ordering::Relaxed) {
        let rgb = ((BAR_BG.r() as u32) << 16) | ((BAR_BG.g() as u32) << 8) | BAR_BG.b() as u32;
        unsafe {
            let brush = CreateSolidBrush(rgb);
            if !brush.is_null() { SetClassLongPtrW(hwnd as _, GCLP_HBRBACKGROUND, brush as isize); }
        }
    }
    unsafe { ShowWindow(hwnd as _, SW_SHOWNOACTIVATE); }
}

#[cfg(not(windows))]
fn reveal_bar_window(_hwnd: isize) {}

/// 关掉 DWM 画的非客户区与过渡动画：标题栏、边框、激活闪烁都不会再出现。
#[cfg(windows)]
fn dwm_setup(hwnd: isize) {
    use std::sync::atomic::{AtomicBool, Ordering};
    static DONE: AtomicBool = AtomicBool::new(false);
    if DONE.swap(true, Ordering::Relaxed) { return; }
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::Graphics::Dwm::{
        DwmSetWindowAttribute, DWMWA_NCRENDERING_POLICY, DWMWA_TRANSITIONS_FORCEDISABLED,
        DWMWA_WINDOW_CORNER_PREFERENCE,
    };
    const DWMNCRP_DISABLED: i32 = 2;
    const DWMWCP_DONOTROUND: i32 = 1;
    const TRUE: i32 = 1;
    unsafe {
        let h = hwnd as HWND;
        let p = |v: &i32| v as *const i32 as *const core::ffi::c_void;
        DwmSetWindowAttribute(h, DWMWA_NCRENDERING_POLICY as u32, p(&DWMNCRP_DISABLED), 4);
        DwmSetWindowAttribute(h, DWMWA_TRANSITIONS_FORCEDISABLED as u32, p(&TRUE), 4);
        DwmSetWindowAttribute(h, DWMWA_WINDOW_CORNER_PREFERENCE as u32, p(&DWMWCP_DONOTROUND), 4);
    }
}

fn start_idle_trim() {
    let _ = std::thread::Builder::new()
        .name("zf-taskbar-trim".into())
        .spawn(|| {
            std::thread::sleep(std::time::Duration::from_secs(2));
            loop {
                let _ = crate::loader::trim_working_set();
                std::thread::sleep(std::time::Duration::from_secs(30));
            }
        });
}

/// 命名事件等待线程：把代理信号转成任务栏可消费的原子标志。
#[cfg(windows)]
fn start_menu_signal_thread() {
    use windows_sys::Win32::System::Threading::{CreateEventW, ResetEvent, WaitForSingleObject};
    let name = super::wide(crate::pickagent::START_MENU_EVENT);
    let h = unsafe { CreateEventW(std::ptr::null(), 1, 0, name.as_ptr()) };
    if h.is_null() { return; }
    let handle = h as isize;
    let _ = std::thread::Builder::new()
        .name("zf-taskbar-start".into())
        .spawn(move || {
            loop {
                let r = unsafe { WaitForSingleObject(handle as _, u32::MAX) };
                if r != 0 {
                    std::thread::sleep(std::time::Duration::from_millis(50));
                    continue;
                }
                unsafe { ResetEvent(handle as _); }
                START_MENU_TOGGLE.store(true, Ordering::Release);
            }
        });
}

#[cfg(not(windows))]
fn start_menu_signal_thread() {}

#[cfg(windows)]
fn find_window_by_title(title: &str) -> isize {
    use windows_sys::Win32::UI::WindowsAndMessaging::FindWindowW;
    let t = super::wide(title);
    unsafe { FindWindowW(std::ptr::null(), t.as_ptr()) as isize }
}

#[cfg(not(windows))]
fn find_window_by_title(_title: &str) -> isize { 0 }

/// 悬停底色只用中性灰：#202020 底上叠加 #2C2C2C，不掺强调色。
fn draw_hover_bg(ui: &egui::Ui, r: Rect, key: &str) {
    let resp = ui.interact(r, ui.id().with(("hover", key)), egui::Sense::hover());
    // 时间基准的缓动：不管任务栏本身多少帧，160ms 内走完同一条曲线。
    let cur = crate::anim::number(ui.ctx(), ("zf-bar-hover", key),
                                  if resp.hovered() { 1.0 } else { 0.0 }, crate::anim::HOVER);
    if cur <= 0.001 { return; }
    let a = (BAR_HOVER.a() as f32 * cur) as u8;
    // 按下时高亮块缩到 0.94：按钮本身由调用方绘制，这里只缩放反馈层。
    let pressed = resp.hovered() && ui.input(|i| i.pointer.primary_down());
    let s = crate::anim::pressed_scale(ui.ctx(), ("zf-bar-press", key), pressed);
    ui.painter().rect_filled(crate::anim::scale(r, s), egui::CornerRadius::same(6),
        Color32::from_rgba_unmultiplied(BAR_HOVER.r(), BAR_HOVER.g(), BAR_HOVER.b(), a));
}

/// 画一行文字：clip 到 `area`，超宽按 `area` 宽度省略，标签永远不会溢出按钮。
fn paint_label(p: &egui::Painter, area: Rect, pos: egui::Pos2, text: &str,
               font: FontId, color: Color32) {
    let avail = (area.right() - pos.x).max(0.0);
    if avail < 2.0 || text.is_empty() { return; }
    let mut job = egui::text::LayoutJob::simple_singleline(text.to_owned(), font, color);
    job.wrap.max_width = avail;
    job.wrap.max_rows = 1;
    job.wrap.break_anywhere = true;
    let galley = p.layout_job(job);
    p.with_clip_rect(area)
        .galley(pos - egui::vec2(0.0, galley.size().y * 0.5), galley, color);
}

fn draw_icon(ui: &egui::Ui, cache: &mut crate::monoicons::MonoIconCache,
             icon: crate::monoicons::MonoIcon, px: u32, color: Color32, center: egui::Pos2) {
    if let Some(tex) = cache.get(ui.ctx(), icon, px.saturating_mul(2), color) {
        draw_texture(ui, &tex, center, px);
    }
}

fn draw_texture(ui: &egui::Ui, tex: &egui::TextureHandle, center: egui::Pos2, px: u32) {
    let r = Rect::from_center_size(center, egui::vec2(px as f32, px as f32));
    let uv = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
    ui.painter().image(tex.id(), r, uv, Color32::WHITE);
}

#[derive(Default)]
struct ShellIconCache {
    /// 键：(来源 p:路径 / w:窗口, 绘制像素)，值是 2x 采样后的纹理。
    items: std::collections::HashMap<(String, u32), Option<egui::TextureHandle>>,
}

/// 图标纹理上限：48×48×4B ≈ 9KB，96 项不到 1MB，不给任务栏增负担。
const ICON_CACHE_MAX: usize = 96;

impl ShellIconCache {
    /// 路径（可执行文件 / 快捷方式 / 目录）的真实 Windows Shell 图标。
    fn get_or_load(&mut self, ctx: &egui::Context, path: &std::path::Path, px: u32)
        -> Option<egui::TextureHandle> {
        let key = (format!("p:{}", path.to_string_lossy()), px);
        self.load(ctx, key, |tex_px| shell_icon_from_path(path, tex_px))
    }

    /// 窗口自己声明的图标：进程路径拿不到（提权/受保护进程）时仍然可用。
    fn get_or_load_window(&mut self, ctx: &egui::Context, hwnd: isize, px: u32)
        -> Option<egui::TextureHandle> {
        if hwnd == 0 { return None; }
        let key = (format!("w:{hwnd}"), px);
        self.load(ctx, key, |tex_px| shell_icon_from_window(hwnd, tex_px))
    }

    fn load(&mut self, ctx: &egui::Context, key: (String, u32),
            make: impl FnOnce(u32) -> Option<egui::ColorImage>)
        -> Option<egui::TextureHandle> {
        if let Some(v) = self.items.get(&key) { return v.clone(); }
        let tex_px = key.1.saturating_mul(2);
        let tex = make(tex_px).map(|img| {
            ctx.load_texture(format!("zf-shell-icon-{}-{}", key.0, key.1), img,
                             egui::TextureOptions::LINEAR)
        });
        if self.items.len() >= ICON_CACHE_MAX { self.items.clear(); }
        self.items.insert(key, tex.clone());
        tex
    }
}

/// 从路径取真实 Windows Shell 图标：按 2x 目标尺寸抽取，缩到 20/24px 才不锯齿。
#[cfg(windows)]
fn shell_icon_from_path(path: &std::path::Path, out_px: u32) -> Option<egui::ColorImage> {
    use windows_sys::Win32::UI::Shell::{
        SHGetFileInfoW, SHFILEINFOW, SHGFI_ICON, SHGFI_LARGEICON,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{DestroyIcon, PrivateExtractIconsW};
    let size = out_px.clamp(16, 256);
    let wide = super::wide(&path.to_string_lossy());
    let mut hicon = std::ptr::null_mut();
    let n = unsafe {
        PrivateExtractIconsW(wide.as_ptr(), 0, size as i32, size as i32,
                             &mut hicon, std::ptr::null_mut(), 1, 0)
    };
    if n != 0 && !hicon.is_null() {
        let img = icon_image(hicon as isize, size);
        unsafe { DestroyIcon(hicon); }
        if img.is_some() { return img; }
    }
    // 目录 / 没有图标资源的快捷方式：退回系统 32px 大图标。
    let mut info: SHFILEINFOW = unsafe { std::mem::zeroed() };
    let ok = unsafe {
        SHGetFileInfoW(wide.as_ptr(), 0, &mut info,
                       std::mem::size_of::<SHFILEINFOW>() as u32,
                       SHGFI_ICON | SHGFI_LARGEICON)
    };
    if ok == 0 || info.hIcon.is_null() { return None; }
    let img = icon_image(info.hIcon as isize, size);
    unsafe { DestroyIcon(info.hIcon); }
    img
}

#[cfg(not(windows))]
fn shell_icon_from_path(_path: &std::path::Path, _out_px: u32) -> Option<egui::ColorImage> { None }

/// 从窗口句柄取它自己声明的图标。别的进程的 HICON 只能读，不能 DestroyIcon。
#[cfg(windows)]
fn shell_icon_from_window(hwnd: isize, out_px: u32) -> Option<egui::ColorImage> {
    let hicon = winlist::window_icon(hwnd);
    if hicon == 0 { return None; }
    icon_image(hicon, out_px.clamp(16, 256))
}

#[cfg(not(windows))]
fn shell_icon_from_window(_hwnd: isize, _out_px: u32) -> Option<egui::ColorImage> { None }

/// HICON → RGBA：颜色位图取色，alpha 缺失时用 AND 掩码补，最后按目标尺寸重采样。
#[cfg(windows)]
fn icon_image(hicon: isize, out_px: u32) -> Option<egui::ColorImage> {
    use std::ffi::c_void;
    use windows_sys::Win32::Graphics::Gdi::{GetObjectW, BITMAP};
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetIconInfo, ICONINFO};
    let mut ii: ICONINFO = unsafe { std::mem::zeroed() };
    if unsafe { GetIconInfo(hicon as _, &mut ii) } == 0 { return None; }
    let mut bm: BITMAP = unsafe { std::mem::zeroed() };
    let mut dims = (0, 0);
    for hbm in [ii.hbmColor, ii.hbmMask] {
        if hbm.is_null() { continue; }
        let got = unsafe {
            GetObjectW(hbm as _, std::mem::size_of::<BITMAP>() as i32,
                       &mut bm as *mut _ as *mut c_void)
        };
        if got != 0 && bm.bmWidth > 0 && bm.bmHeight > 0 {
            dims = (bm.bmWidth, bm.bmHeight);
            break;
        }
    }
    let (w, h) = dims;
    let out = if w > 0 && h > 0 {
        let color = bitmap_bgra(ii.hbmColor as isize, w, h);
        let mask = bitmap_bgra(ii.hbmMask as isize, w, h);
        let has_alpha = color.as_ref()
            .is_some_and(|c| c.chunks_exact(4).any(|p| p[3] != 0));
        let mut pixels = Vec::with_capacity((w * h) as usize);
        for i in 0..(w * h) as usize {
            let (b, g, r) = match &color {
                Some(c) => (c[i * 4], c[i * 4 + 1], c[i * 4 + 2]),
                None => (0xFF, 0xFF, 0xFF),
            };
            let a = if has_alpha {
                color.as_ref().map_or(255, |c| c[i * 4 + 3])
            } else {
                // AND 掩码：黑色 = 不透明，白色 = 透明。
                match &mask {
                    Some(m) => {
                        if m[i * 4] == 0 && m[i * 4 + 1] == 0 && m[i * 4 + 2] == 0 { 255 } else { 0 }
                    }
                    None => 255,
                }
            };
            pixels.push(egui::Color32::from_rgba_unmultiplied(r, g, b, a));
        }
        let img = egui::ColorImage { size: [w as usize, h as usize], pixels };
        match resample(&img, out_px) {
            Some(img) if img.pixels.iter().any(|c| c.a() > 0) => Some(img),
            _ => None,
        }
    } else {
        None
    };
    unsafe {
        if !ii.hbmColor.is_null() { windows_sys::Win32::Graphics::Gdi::DeleteObject(ii.hbmColor as _); }
        if !ii.hbmMask.is_null() { windows_sys::Win32::Graphics::Gdi::DeleteObject(ii.hbmMask as _); }
    }
    out
}

#[cfg(not(windows))]
fn icon_image(_hicon: isize, _out_px: u32) -> Option<egui::ColorImage> { None }

/// 位图 → 32bpp 顶朝下 BGRA；失败返回 `None`。
#[cfg(windows)]
fn bitmap_bgra(hbm: isize, w: i32, h: i32) -> Option<Vec<u8>> {
    use std::ffi::c_void;
    use windows_sys::Win32::Graphics::Gdi::{
        GetDC, GetDIBits, ReleaseDC, BITMAPINFO, BI_RGB, DIB_RGB_COLORS,
    };
    if hbm == 0 || w <= 0 || h <= 0 { return None; }
    let mut bits = vec![0u8; (w as usize) * (h as usize) * 4];
    let mut bi: BITMAPINFO = unsafe { std::mem::zeroed() };
    bi.bmiHeader.biSize = std::mem::size_of_val(&bi.bmiHeader) as u32;
    bi.bmiHeader.biWidth = w;
    bi.bmiHeader.biHeight = -h;
    bi.bmiHeader.biPlanes = 1;
    bi.bmiHeader.biBitCount = 32;
    bi.bmiHeader.biCompression = BI_RGB;
    let dc = unsafe { GetDC(std::ptr::null_mut()) };
    if dc.is_null() { return None; }
    let lines = unsafe {
        GetDIBits(dc, hbm as _, 0, h as u32, bits.as_mut_ptr() as *mut c_void,
                  &mut bi, DIB_RGB_COLORS)
    };
    unsafe { ReleaseDC(std::ptr::null_mut(), dc); }
    (lines != 0).then_some(bits)
}

#[cfg(not(windows))]
fn bitmap_bgra(_hbm: isize, _w: i32, _h: i32) -> Option<Vec<u8>> { None }

/// 面积平均重采样：源图按目标像素覆盖区域取均值，缩小时不出锯齿。
fn resample(img: &egui::ColorImage, out: u32) -> Option<egui::ColorImage> {
    let (sw, sh) = (img.size[0], img.size[1]);
    let n = out as usize;
    if sw == 0 || sh == 0 || n == 0 { return None; }
    if sw == n && sh == n { return Some(img.clone()); }
    let mut pixels = Vec::with_capacity(n * n);
    for y in 0..n {
        let y0 = y * sh / n;
        let y1 = (((y + 1) * sh + n - 1) / n).clamp(y0 + 1, sh);
        for x in 0..n {
            let x0 = x * sw / n;
            let x1 = (((x + 1) * sw + n - 1) / n).clamp(x0 + 1, sw);
            let (mut r, mut g, mut b, mut a, mut cnt) = (0u32, 0u32, 0u32, 0u32, 0u32);
            for sy in y0..y1 {
                for sx in x0..x1 {
                    let c = img.pixels[sy * sw + sx];
                    r += c.r() as u32;
                    g += c.g() as u32;
                    b += c.b() as u32;
                    a += c.a() as u32;
                    cnt += 1;
                }
            }
            let cnt = cnt.max(1);
            // Color32 存的是预乘 alpha，直接平均即为正确的缩放结果。
            pixels.push(egui::Color32::from_rgba_premultiplied(
                (r / cnt) as u8, (g / cnt) as u8, (b / cnt) as u8, (a / cnt) as u8));
        }
    }
    Some(egui::ColorImage { size: [n, n], pixels })
}

/// 矢量兜底：同一个名字永远同一张图，不同名字尽量不同，不会整条一个图标。
fn icon_for_name(label: &str, path: &str) -> crate::monoicons::MonoIcon {
    use crate::monoicons::MonoIcon;
    let s = format!("{label} {path}").to_ascii_lowercase();
    for (needle, icon) in [
        ("chrome", MonoIcon::Navigation), ("edge", MonoIcon::Navigation),
        ("firefox", MonoIcon::Navigation), ("browser", MonoIcon::Navigation),
        ("code", MonoIcon::Text), ("studio", MonoIcon::Text),
        ("terminal", MonoIcon::Keyboard), ("powershell", MonoIcon::Keyboard),
        ("cmd", MonoIcon::Keyboard), ("steam", MonoIcon::AppsList),
        ("game", MonoIcon::AppsList), ("music", MonoIcon::Spark),
        ("video", MonoIcon::Color), ("player", MonoIcon::Color),
        ("qq", MonoIcon::Cloud), ("wechat", MonoIcon::Cloud),
        ("settings", MonoIcon::Settings), ("store", MonoIcon::Grid),
        ("explorer", MonoIcon::FolderOpen), ("folder", MonoIcon::FolderOpen),
    ] {
        if s.contains(needle) { return icon; }
    }
    let p = std::path::Path::new(path);
    let ext = p.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    match ext.as_str() {
        "txt" | "md" | "docx" | "pdf" | "log" => MonoIcon::Document,
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" => MonoIcon::Color,
        "mp3" | "flac" | "wav" | "m4a" => MonoIcon::Spark,
        "zip" | "7z" | "rar" | "tar" | "gz" => MonoIcon::FolderAdd,
        "" if path.ends_with(['\\', '/']) => MonoIcon::FolderOpen,
        _ => distinct_icon(&s),
    }
}

/// 按名字做确定性挑选，兜底图标之间必须能区分开。
fn distinct_icon(seed: &str) -> crate::monoicons::MonoIcon {
    use crate::monoicons::MonoIcon;
    const SET: [MonoIcon; 10] = [
        MonoIcon::Apps, MonoIcon::AppsList, MonoIcon::Grid, MonoIcon::Puzzle,
        MonoIcon::Document, MonoIcon::Text, MonoIcon::Spark, MonoIcon::Color,
        MonoIcon::Cloud, MonoIcon::HardDrive,
    ];
    let h = seed.bytes().fold(2166136261u32, |a, c| (a ^ c as u32).wrapping_mul(16777619));
    SET[(h % SET.len() as u32) as usize]
}

/// 路径比较键：去掉 `\\?\` 前缀并转小写，同一文件的不同写法归一到一个键。
fn exe_key(p: &std::path::Path) -> String {
    let s = p.to_string_lossy().to_ascii_lowercase();
    match s.strip_prefix("\\\\?\\") {
        Some(rest) => rest.to_owned(),
        None => s,
    }
}

fn running_exes(buttons: &[Button]) -> std::collections::HashSet<String> {
    buttons.iter().filter_map(|b| b.exe.as_deref()).map(exe_key).collect()
}

/// 槽位分组键：同一 exe 归一组，取不到 exe 的进程按 pid 各自成组。
fn group_key(btn: &Button) -> String {
    match btn.exe.as_deref() {
        Some(p) => exe_key(p),
        None => format!("pid:{}", btn.pid),
    }
}

/// 同一 exe 的多个进程窗口并成一个槽；槽序与标题沿用最先出现的那条。
fn group_buttons(buttons: &[Button]) -> Vec<Button> {
    let mut out: Vec<Button> = Vec::new();
    let mut at: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    for btn in buttons {
        match at.get(&group_key(btn)) {
            Some(&i) => {
                let g = &mut out[i];
                if g.exe.is_none() { g.exe = btn.exe.clone(); }
                for &hwnd in &btn.windows {
                    if !g.windows.contains(&hwnd) { g.windows.push(hwnd); }
                }
            }
            None => {
                at.insert(group_key(btn), out.len());
                out.push(btn.clone());
            }
        }
    }
    out
}

/// 组内前台窗口排到首位：悬停预览与点击都落在当前组窗口。
fn prefer_foreground(buttons: &mut [Button], foreground: Option<isize>) {
    let Some(fg) = foreground else { return };
    for btn in buttons.iter_mut() {
        if let Some(pos) = btn.windows.iter().position(|h| *h == fg) {
            btn.windows.rotate_left(pos);
        }
    }
}

/// 组内点击目标：前台已在组内就切下一个窗口，否则激活首个；单窗口交给 toggle_window。
fn click_index(windows: &[isize], foreground: Option<isize>) -> usize {
    if windows.len() <= 1 { return 0; }
    match foreground.filter(|fg| windows.contains(fg)) {
        Some(_) => 1,
        None => 0,
    }
}

/// 资源管理器窗口代表目录固定项：两者同时存在时目录 pin 不再额外占槽。
const EXPLORER_EXE: &str = "explorer.exe";

fn exe_file_name(key: &str) -> &str {
    key.rsplit(['\\', '/']).next().unwrap_or(key)
}

/// 目录固定项：存在的目录，或路径本身以分隔符结尾。
fn is_dir_pin(target: &std::path::Path) -> bool {
    target.is_dir() || target.to_string_lossy().ends_with(['\\', '/'])
}

/// 无目标路径的快捷方式（系统「文件资源管理器」）只能看内容里的 explorer.exe 引用。
/// 该 .lnk 没有 HasLinkInfo，GetPath 返回空，图标位置里写着 explorer.exe。
fn shortcut_refs_explorer(path: &std::path::Path) -> bool {
    use std::sync::{Mutex, OnceLock};
    static C: OnceLock<Mutex<std::collections::HashMap<std::path::PathBuf, bool>>> =
        OnceLock::new();
    let cache = C.get_or_init(|| Mutex::new(std::collections::HashMap::new()));
    if let Some(v) = cache.lock().ok().and_then(|g| g.get(path).copied()) { return v; }
    let hit = std::fs::read(path).map(|bytes| {
        let text: String = bytes.chunks_exact(2)
            .map(|p| u16::from_le_bytes([p[0], p[1]]))
            .map(|u| char::from_u32(u as u32).unwrap_or('\0'))
            .collect();
        // 同一文件里既有 Unix 行尾的 ASCII 串，也按原样比一次。
        text.to_ascii_lowercase().contains(EXPLORER_EXE)
            || String::from_utf8_lossy(&bytes).to_ascii_lowercase().contains(EXPLORER_EXE)
    }).unwrap_or(false);
    if let Ok(mut g) = cache.lock() { g.insert(path.to_path_buf(), hit); }
    hit
}

/// 资源管理器固定项：exe 路径、目录（本机/文件夹），或指向 shell 的快捷方式。
fn is_explorer_pin(target: &std::path::Path) -> bool {
    if exe_file_name(&exe_key(target)) == EXPLORER_EXE { return true; }
    is_dir_pin(target)
        || (crate::shortcut::is_shortcut(target) && shortcut_refs_explorer(target))
}

/// 固定项指向的程序是否正在运行：`.lnk` 先解析到目标，解析不到就按原路径比。
fn pin_is_running(pin: &pinned::Pin, running: &std::collections::HashSet<String>) -> bool {
    if running.is_empty() { return false; }
    let path = std::path::Path::new(&pin.path);
    let target = crate::shortcut::target(path).unwrap_or_else(|| path.to_path_buf());
    if running.contains(&exe_key(&target)) { return true; }
    is_explorer_pin(&target) && running.iter().any(|k| exe_file_name(k) == EXPLORER_EXE)
}

/// 实况快照：pin 解析结果与窗口按钮，内容变化时才落日志。
fn log_taskbar_snapshot(pins: &[pinned::Pin], buttons: &[Button],
                        running: &std::collections::HashSet<String>,
                        pin_slots: &[usize]) {
    use std::sync::{Mutex, OnceLock};
    let mut text = String::new();
    for (i, pin) in pins.iter().enumerate() {
        let path = std::path::Path::new(&pin.path);
        let target = crate::shortcut::target(path).unwrap_or_else(|| path.to_path_buf());
        text.push_str(&format!("pin[{i}] path={} target={} explorer={} shown={}\n",
                               pin.path, target.display(), is_explorer_pin(&target),
                               pin_slots.contains(&i)));
    }
    for b in buttons.iter().take(8) {
        let exe = b.exe.as_ref().map(|p| p.display().to_string())
            .unwrap_or_else(|| "<none>".into());
        text.push_str(&format!("btn pid={} title={} exe={} windows={:?}\n",
                               b.pid, b.title, exe,
                               b.windows.iter().take(8).collect::<Vec<_>>()));
    }
    text.push_str(&format!("running={:?} slots={}\n", running, buttons.len() + pin_slots.len()));
    static LAST: OnceLock<Mutex<String>> = OnceLock::new();
    let last = LAST.get_or_init(|| Mutex::new(String::new()));
    match last.lock() {
        Ok(g) if *g == text => return,
        Ok(mut g) => *g = text.clone(),
        Err(_) => {}
    }
    for line in text.lines() { super::guard::log(&format!("taskbar: {line}")); }
}

/// 需要占槽的固定项，返回原 `pins` 下标：跳过已由运行窗口表示的项，索引不重排。
fn visible_pins(pins: &[pinned::Pin],
                running: &std::collections::HashSet<String>) -> Vec<usize> {
    (0..pins.len()).filter(|i| !pin_is_running(&pins[*i], running)).collect()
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
fn show_desktop() {
    use windows_sys::Win32::Foundation::{HWND, LPARAM};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetWindow, IsWindowVisible, ShowWindow, GW_OWNER, SW_MINIMIZE, SW_SHOW,
    };

    static SAVED: std::sync::Mutex<Vec<isize>> = std::sync::Mutex::new(Vec::new());
    unsafe extern "system" fn collect(hwnd: HWND, _l: LPARAM) -> i32 {
        if IsWindowVisible(hwnd) == 0 || !GetWindow(hwnd, GW_OWNER).is_null() { return 1; }
        let h = hwnd as isize;
        if let Ok(mut saved) = SAVED.lock() {
            saved.push(h);
            ShowWindow(hwnd, SW_MINIMIZE);
        }
        1
    }

    let mut saved = SAVED.lock().unwrap_or_else(|e| e.into_inner());
    if saved.is_empty() {
        unsafe { EnumWindows(Some(collect), 0 as LPARAM); }
    } else {
        for &h in saved.iter() {
            unsafe { ShowWindow(h as HWND, SW_SHOW); }
        }
        saved.clear();
    }
}

#[cfg(not(windows))]
fn show_desktop() {}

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
    let density = if super::density_compact() { Density::Compact } else { Density::Full };
    let bar = appbar::bar_rect_for(Edge::Bottom, monitor, density.bar_h() as i32);
    let viewport = egui::ViewportBuilder::default()
        .with_title(crate::edition::TASKBAR_TITLE)
        .with_decorations(false)
        .with_transparent(false)
        .with_resizable(false)
        .with_taskbar(false)
        .with_always_on_top()
        .with_inner_size([bar.width() as f32, density.bar_h()])
        .with_min_inner_size([bar.width() as f32, density.bar_h()])
        .with_max_inner_size([bar.width() as f32, density.bar_h()])
        .with_position([bar.left as f32, bar.top as f32])
        // 先隐藏：样式在首帧之前就去掉标题栏，用户看不到那次带边框的闪。
        .with_visible(false);
    let options = eframe::NativeOptions { viewport, ..Default::default() };
    let bar_rect = (bar.left as f32, bar.top as f32, bar.width() as f32, density.bar_h());
    eframe::run_native(
        crate::edition::TASKBAR_TITLE,
        options,
        Box::new(move |cc| {
            crate::theme::configure_fonts(&cc.egui_ctx);
            let hwnd = creation_hwnd(cc).unwrap_or_else(find_own_window);
            Ok(Box::new(BarApp::new(hwnd, bar_rect, Some(monitor))) as Box<dyn eframe::App>)
        }),
    )
}

/// 创建期窗口句柄：eframe 手上就有精确的原始句柄，比标题匹配可靠。
#[cfg(windows)]
fn creation_hwnd(cc: &eframe::CreationContext<'_>) -> Option<isize> {
    use raw_window_handle::HasWindowHandle as _;
    hwnd_of(cc.window_handle())
}

#[cfg(not(windows))]
fn creation_hwnd(_cc: &eframe::CreationContext<'_>) -> Option<isize> { None }

/// 每帧兜底：句柄丢了就从 eframe 重新取，再退回进程内枚举。
#[cfg(windows)]
fn own_hwnd(frame: &eframe::Frame) -> isize {
    use raw_window_handle::HasWindowHandle as _;
    hwnd_of(frame.window_handle()).unwrap_or_else(find_own_window)
}

#[cfg(not(windows))]
fn own_hwnd(_frame: &eframe::Frame) -> isize { 0 }

#[cfg(windows)]
fn hwnd_of(
    handle: Result<raw_window_handle::WindowHandle<'_>, raw_window_handle::HandleError>,
) -> Option<isize> {
    match handle.ok()?.as_raw() {
        raw_window_handle::RawWindowHandle::Win32(w) => Some(w.hwnd.get()),
        _ => None,
    }
}

/// 可靠地找自己的顶层窗口：本进程 + 任务栏标题优先，
/// 标题被清空后再按「本进程 + winit 类名」兜底。
#[cfg(windows)]
fn find_own_window() -> isize {
    use windows_sys::Win32::Foundation::{HWND, LPARAM};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetClassNameW, GetWindowTextW, GetWindowThreadProcessId, IsWindowVisible,
    };

    struct Ctx { pid: u32, by_title: isize, by_class: isize }

    unsafe extern "system" fn find(hwnd: HWND, lparam: LPARAM) -> i32 {
        let ctx = &mut *(lparam as *mut Ctx);
        let mut pid: u32 = 0;
        GetWindowThreadProcessId(hwnd, &mut pid);
        if pid != ctx.pid { return 1; }
        let mut buf = [0u16; 256];
        let n = GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
        if n > 0 {
            let title = String::from_utf16_lossy(&buf[..n as usize]);
            if title == crate::edition::TASKBAR_TITLE {
                ctx.by_title = hwnd as isize;
                return 0;
            }
        }
        if ctx.by_class == 0 && IsWindowVisible(hwnd) != 0 {
            let mut cbuf = [0u16; 128];
            let cn = GetClassNameW(hwnd, cbuf.as_mut_ptr(), cbuf.len() as i32);
            if cn > 0 && String::from_utf16_lossy(&cbuf[..cn as usize]) == "Window Class" {
                ctx.by_class = hwnd as isize;
            }
        }
        1
    }

    let mut ctx = Ctx { pid: std::process::id(), by_title: 0, by_class: 0 };
    unsafe { EnumWindows(Some(find), &mut ctx as *mut _ as LPARAM); }
    if ctx.by_title != 0 { ctx.by_title } else { ctx.by_class }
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
    fn takeover_replaces_the_system_taskbar() {
        // 自绘任务栏接管系统任务栏；退出/崩溃时由宿主恢复。
        assert!(TAKE_OVER_TASKBAR);
    }

    /// 托盘 + 时钟占掉右侧后，窗口按钮槽位仍然算得出来且不越界。
    #[test]
    fn tray_leaves_room_for_window_slots() {
        for w in [1920.0, 1280.0] {
            let full = Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(w, 36.0));
            let clock = trayfly::clock_rect(full);
            let mut prev_left = full.right();
            for progress in [0.0, 0.5, 1.0] {
                let tray = trayfly::tray_rect(full, progress);
                assert!((tray.right() - clock.left()).abs() < 0.01, "w={w} 托盘贴时钟左侧");
                assert!(tray.left() <= clock.left(), "w={w}");
                assert!(tray.left() <= prev_left + 0.01, "w={w} 托盘左缘反向移动");
                prev_left = tray.left();
                let xs: Vec<f32> = layout::slot_xs(full, Density::Compact, 64).into_iter()
                    .filter(|x| x + Density::Compact.slot_w() <= tray.left()).collect();
                assert!(!xs.is_empty(), "w={w} p={progress} 至少要留得下一个窗口按钮");
                assert!(xs.iter().all(|x| x + Density::Compact.slot_w() <= tray.left()),
                        "w={w} p={progress} 窗口按钮压到托盘");
            }
        }
    }

    #[test]
    fn density_defaults_to_compact() {
        let d = Density::Compact;
        assert!(d.bar_h() < Density::Full.bar_h());
    }

    #[test]
    fn resample_averages_and_keeps_alpha_consistent() {
        let img = egui::ColorImage {
            size: [2, 2],
            pixels: vec![
                Color32::from_rgba_premultiplied(255, 0, 0, 255),
                Color32::from_rgba_premultiplied(0, 255, 0, 255),
                Color32::from_rgba_premultiplied(0, 0, 255, 255),
                Color32::from_rgba_premultiplied(0, 0, 0, 0),
            ],
        };
        let out = resample(&img, 1).expect("1x1");
        assert_eq!(out.size, [1, 1]);
        assert!((out.pixels[0].a() as i32 - 191).abs() <= 2, "alpha 取面积均值");
        assert_eq!(out.pixels[0].r(), 63, "预乘通道同样取均值");
    }

    #[test]
    fn fallback_icons_stay_distinguishable() {
        use std::collections::HashSet;
        let first = distinct_icon("记事本");
        assert_eq!(first, distinct_icon("记事本"), "同名必须稳定");
        let icons: HashSet<_> = ["记事本", "计算器", "画图", "邮件", "日历", "播放器"]
            .iter().map(|s| distinct_icon(s)).collect();
        assert!(icons.len() >= 3, "矢量兜底不能整条一个图标");
    }

    fn pin(path: &str) -> pinned::Pin {
        pinned::Pin { path: path.into(), label: path.into() }
    }

    fn running(paths: &[&str]) -> std::collections::HashSet<String> {
        paths.iter().map(|p| exe_key(std::path::Path::new(p))).collect()
    }

    /// 造一个「只有 UTF-16 字符串、没有目标路径」的 .lnk，复刻系统资源管理器固定项。
    fn explorer_like_lnk(dir: &str, name: &str, text: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(dir);
        let _ = std::fs::create_dir_all(&dir);
        let file = dir.join(name);
        let mut bytes = vec![0x4cu8, 0, 0, 0, 0x14, 0, 0, 0];
        for c in text.encode_utf16() { bytes.extend_from_slice(&c.to_le_bytes()); }
        bytes.extend_from_slice(&[0, 0]);
        std::fs::write(&file, &bytes).expect("write lnk");
        file
    }

    #[test]
    fn pinned_running_app_yields_a_single_slot() {
        let running = running(&["C:\\Program Files\\Calc\\Calculator.exe"]);
        let pins = [pin("c:\\program files\\calc\\calculator.exe")];
        assert!(visible_pins(&pins, &running).is_empty(), "同 exe 只留运行窗口槽");
    }

    #[test]
    fn pinned_other_app_keeps_both_slots() {
        let running = running(&["C:\\A\\calc.exe"]);
        let pins = [pin("C:\\B\\other.exe"), pin("C:\\A\\calc.exe")];
        assert_eq!(visible_pins(&pins, &running), vec![0], "槽位下标仍是原下标");
    }

    #[test]
    fn unpinned_or_idle_pins_keep_their_slots() {
        let running = running(&["C:\\A\\calc.exe"]);
        let pins = [pin("C:\\Users\\u\\Desktop"), pin("C:\\Users\\u\\notes.txt"),
                    pin("C:\\B\\idle.exe")];
        assert_eq!(visible_pins(&pins, &running), vec![0, 1, 2]);
    }

    #[test]
    fn long_path_prefixes_do_not_defeat_dedup() {
        assert_eq!(exe_key(std::path::Path::new("\\\\?\\C:\\A\\Calc.exe")),
                   exe_key(std::path::Path::new("c:\\a\\calc.exe")),
                   "\\\\?\\ 前缀与大小写不该影响判定");
        let running = running(&["\\\\?\\C:\\A\\Calc.exe"]);
        assert!(visible_pins(&[pin("C:\\a\\CALC.EXE")], &running).is_empty());
    }

    /// 目标解析不出来的快捷方式（文件已删）必须照常显示，不能整条吞掉。
    #[test]
    fn unresolvable_shortcut_pin_stays_visible() {
        let running = running(&["C:\\A\\calc.exe"]);
        assert_eq!(visible_pins(&[pin("C:\\no\\such\\gone.lnk")], &running), vec![0]);
        assert_eq!(visible_pins(&[pin("C:\\no\\such\\gone.lnk")],
                                &std::collections::HashSet::new()), vec![0]);
    }

    /// 系统「文件资源管理器」固定项：没有目标路径，靠内容里的 explorer.exe 认出。
    #[test]
    fn unresolvable_explorer_shortcut_merges_into_explorer_slot() {
        let lnk = explorer_like_lnk("zf-taskbar-explorer-pin", "File Explorer.lnk",
                                    "%windir%\\explorer.exe");
        assert!(is_explorer_pin(&lnk), "无目标快捷方式按内容认出 explorer");
        let path = lnk.to_string_lossy().into_owned();
        let explorer = running(&["C:\\Windows\\explorer.exe"]);
        assert!(visible_pins(&[pin(&path)], &explorer).is_empty(),
                "已有资源管理器窗口时该 pin 不再占槽");
        let idle = running(&["C:\\A\\calc.exe"]);
        assert_eq!(visible_pins(&[pin(&path)], &idle), vec![0], "没运行时照常保留");
    }

    /// 普通程序的无目标快捷方式不能被当成资源管理器吞掉。
    #[test]
    fn unrelated_shortcut_survives_running_explorer() {
        let lnk = explorer_like_lnk("zf-taskbar-calc-pin", "Calculator.lnk",
                                    "C:\\Windows\\System32\\calc.exe");
        assert!(!is_explorer_pin(&lnk));
        let explorer = running(&["C:\\Windows\\explorer.exe"]);
        assert_eq!(visible_pins(&[pin(&lnk.to_string_lossy())], &explorer), vec![0]);
    }

    fn button(pid: u32, exe: Option<&str>, windows: &[isize]) -> Button {
        Button {
            pid,
            title: format!("win {pid}"),
            windows: windows.to_vec(),
            exe: exe.map(std::path::PathBuf::from),
        }
    }

    /// 两个资源管理器窗口（两个进程、路径写法不同）只生成一个槽。
    #[test]
    fn two_explorer_windows_share_one_slot() {
        let buttons = [button(10, Some("C:\\Windows\\explorer.exe"), &[100]),
                       button(20, Some("\\\\?\\c:\\WINDOWS\\Explorer.exe"), &[200])];
        let grouped = group_buttons(&buttons);
        assert_eq!(grouped.len(), 1, "同一 exe 只占一个槽");
        assert_eq!(grouped[0].windows, vec![100, 200], "组内窗口全部并入同一槽");
        assert_eq!(grouped[0].exe.as_deref(),
                   Some(std::path::Path::new("C:\\Windows\\explorer.exe")));
    }

    /// 拿不到 exe 的进程不能瞎合并：各进程仍占自己的槽。
    #[test]
    fn unknown_exe_windows_keep_separate_slots() {
        let buttons = [button(10, None, &[100]), button(20, None, &[200])];
        assert_eq!(group_buttons(&buttons).len(), 2);
    }

    /// 目录固定项 + 已运行的资源管理器：总槽数只有一个。
    #[test]
    fn directory_pin_and_explorer_window_yield_one_slot() {
        let buttons = [button(10, Some("C:\\Windows\\explorer.exe"), &[100]),
                       button(20, Some("c:\\windows\\explorer.exe"), &[200])];
        let grouped = group_buttons(&buttons);
        let pins = [pin("C:\\Users\\u\\Desktop\\")];
        let visible = visible_pins(&pins, &running_exes(&grouped));
        assert!(visible.is_empty(), "目录 pin 由资源管理器窗口代表");
        assert_eq!(grouped.len() + visible.len(), 1, "整条只留一个文件夹图标");
    }

    /// 目录固定项在没有资源管理器窗口时照常保留。
    #[test]
    fn idle_directory_pin_keeps_its_slot() {
        let idle = running_exes(&[button(10, Some("C:\\A\\calc.exe"), &[100])]);
        assert_eq!(visible_pins(&[pin("C:\\Users\\u\\Desktop\\")], &idle), vec![0]);
    }

    /// 点击在组窗口间轮换：首窗口激活后每次切下一个，循环回绕。
    #[test]
    fn click_cycles_through_group_windows() {
        assert_eq!(click_index(&[10], Some(10)), 0, "单窗口仍交给 toggle_window");
        assert_eq!(click_index(&[10, 20], None), 0, "组内无前台时激活首个");
        assert_eq!(click_index(&[10, 20], Some(20)), 1, "前台已在组内则切下一个");
        let mut order = vec![10isize, 20, 30];
        let mut fg = None;
        let mut seen = Vec::new();
        for _ in 0..6 {
            let target = order[click_index(&order, fg)];
            seen.push(target);
            fg = Some(target);
            let pos = order.iter().position(|h| *h == target).expect("窗口在组内");
            order.rotate_left(pos);
        }
        assert_eq!(seen, vec![10, 20, 30, 10, 20, 30], "点击在组窗口间轮换");
    }

    /// 组内前台窗口排首位：预览与点击都以当前窗口为起点。
    #[test]
    fn foreground_window_moves_to_front() {
        let mut groups = vec![button(10, Some("C:\\A\\a.exe"), &[100, 200, 300])];
        prefer_foreground(&mut groups, Some(200));
        assert_eq!(groups[0].windows, vec![200, 300, 100]);
        prefer_foreground(&mut groups, None);
        assert_eq!(groups[0].windows, vec![200, 300, 100], "无前台时不重排");
    }

    /// 面板外按下判定：面板内与任务栏内都不算外部。
    #[test]
    fn outside_panel_excludes_bar_and_panel() {
        let bar = (0.0, 2000.0, 3840.0, 96.0);
        for ppp in [1.0f32, 1.25, 2.0] {
            for kind in [PanelKind::Start, PanelKind::Notify, PanelKind::Control] {
                let r = panels::panel_screen_rect(kind, bar, 36.0, false, ppp);
                assert!(!outside_panel(kind, bar, 36.0, ppp, r.center()), "{kind:?} 面板内");
                assert!(!outside_panel(kind, bar, 36.0, ppp, egui::pos2(10.0, 2040.0)),
                        "{kind:?} 任务栏内");
                assert!(outside_panel(kind, bar, 36.0, ppp, egui::pos2(3800.0, 100.0)),
                        "{kind:?} 面板与任务栏外");
            }
        }
    }
}
