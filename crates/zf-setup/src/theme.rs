//! 深浅双调色板 + 跟随系统的平滑过渡。
//!
//! 系统偏好每 ~1s 轮询一次（注册表读取极便宜），切换时用 0.3s 插值，
//! 不做硬切。安装器所有绘制都从这里取色。

use egui::Color32;

#[derive(Clone, Copy)]
pub struct Pal {
    pub dark: bool,
    pub bg: Color32,
    pub surface: Color32,
    pub surface2: Color32,
    pub border: Color32,
    pub border_strong: Color32,
    pub text: Color32,
    pub text_sub: Color32,
    pub text_faint: Color32,
    pub accent: Color32,
    pub accent_soft: Color32,
    pub accent2: Color32,
    pub ok: Color32,
    pub ok_soft: Color32,
    pub danger: Color32,
    pub hover: Color32,
    pub track: Color32,
    pub scrim: Color32,
}

pub const LIGHT: Pal = Pal {
    dark: false,
    bg: Color32::from_rgb(0xF5, 0xF7, 0xFA),
    surface: Color32::from_rgb(0xFF, 0xFF, 0xFF),
    surface2: Color32::from_rgb(0xFA, 0xFB, 0xFD),
    border: Color32::from_rgb(0xE2, 0xE7, 0xEF),
    border_strong: Color32::from_rgb(0xCF, 0xD7, 0xE4),
    text: Color32::from_rgb(0x16, 0x1B, 0x26),
    text_sub: Color32::from_rgb(0x5C, 0x67, 0x79),
    text_faint: Color32::from_rgb(0x98, 0xA2, 0xB1),
    accent: Color32::from_rgb(0x25, 0x63, 0xEB),
    accent_soft: Color32::from_rgb(0xEC, 0xF1, 0xFF),
    accent2: Color32::from_rgb(0x7C, 0x3A, 0xED),
    ok: Color32::from_rgb(0x16, 0xA3, 0x4A),
    ok_soft: Color32::from_rgb(0xE9, 0xF7, 0xEE),
    danger: Color32::from_rgb(0xD9, 0x35, 0x35),
    hover: Color32::from_rgb(0xEE, 0xF1, 0xF7),
    track: Color32::from_rgb(0xEA, 0xEE, 0xF5),
    scrim: Color32::from_black_alpha(88),
};

pub const DARK: Pal = Pal {
    dark: true,
    bg: Color32::from_rgb(0x17, 0x19, 0x1E),
    surface: Color32::from_rgb(0x1F, 0x22, 0x29),
    surface2: Color32::from_rgb(0x25, 0x29, 0x31),
    border: Color32::from_rgb(0x30, 0x35, 0x40),
    border_strong: Color32::from_rgb(0x41, 0x48, 0x56),
    text: Color32::from_rgb(0xEC, 0xEF, 0xF5),
    text_sub: Color32::from_rgb(0xA4, 0xAD, 0xBD),
    text_faint: Color32::from_rgb(0x6C, 0x75, 0x86),
    accent: Color32::from_rgb(0x5B, 0x8C, 0xFF),
    accent_soft: Color32::from_rgb(0x22, 0x2C, 0x44),
    accent2: Color32::from_rgb(0x9B, 0x6B, 0xFF),
    ok: Color32::from_rgb(0x3D, 0xC0, 0x6E),
    ok_soft: Color32::from_rgb(0x1D, 0x2E, 0x24),
    danger: Color32::from_rgb(0xF2, 0x6A, 0x6A),
    hover: Color32::from_rgb(0x2C, 0x31, 0x3B),
    track: Color32::from_rgb(0x2A, 0x2F, 0x39),
    scrim: Color32::from_black_alpha(140),
};

fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    Color32::from_rgb(
        (a.r() as f32 + (b.r() as f32 - a.r() as f32) * t) as u8,
        (a.g() as f32 + (b.g() as f32 - a.g() as f32) * t) as u8,
        (a.b() as f32 + (b.b() as f32 - a.b() as f32) * t) as u8,
    )
}

pub fn lerp(a: &Pal, b: &Pal, t: f32) -> Pal {
    Pal {
        dark: if t >= 0.5 { b.dark } else { a.dark },
        bg: mix(a.bg, b.bg, t),
        surface: mix(a.surface, b.surface, t),
        surface2: mix(a.surface2, b.surface2, t),
        border: mix(a.border, b.border, t),
        border_strong: mix(a.border_strong, b.border_strong, t),
        text: mix(a.text, b.text, t),
        text_sub: mix(a.text_sub, b.text_sub, t),
        text_faint: mix(a.text_faint, b.text_faint, t),
        accent: mix(a.accent, b.accent, t),
        accent_soft: mix(a.accent_soft, b.accent_soft, t),
        accent2: mix(a.accent2, b.accent2, t),
        ok: mix(a.ok, b.ok, t),
        ok_soft: mix(a.ok_soft, b.ok_soft, t),
        danger: mix(a.danger, b.danger, t),
        hover: mix(a.hover, b.hover, t),
        track: mix(a.track, b.track, t),
        scrim: mix(a.scrim, b.scrim, t),
    }
}

/// 主题状态：目标（系统偏好）与当前插值值。
pub struct ThemeState {
    pub target: Pal,
    pub cur: Pal,
    pub since: f64,
    pub from: Pal,
    last_poll: f64,
}

impl ThemeState {
    pub fn new(now: f64) -> Self {
        let target = if system_dark() { DARK } else { LIGHT };
        Self { target, cur: target, since: -10.0, from: target, last_poll: now }
    }

    pub fn tick(&mut self, now: f64) {
        if now - self.last_poll > 1.0 {
            self.last_poll = now;
            let want = if system_dark() { DARK } else { LIGHT };
            if want.dark != self.target.dark {
                self.from = self.cur;
                self.target = want;
                self.since = now;
            }
        }
        let t = ((now - self.since) as f32 / 0.30).clamp(0.0, 1.0);
        let e = 1.0 - (1.0 - t).powi(3);
        self.cur = if t >= 1.0 { self.target } else { lerp(&self.from, &self.target, e) };
    }
}

fn system_dark() -> bool {
    #[cfg(windows)]
    { !crate::win::apps_use_light_theme() }
    #[cfg(not(windows))]
    { false }
}
