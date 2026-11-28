//! Win11 shell palette, metrics and Fluent icon font wiring.
//!
//! The window is undecorated: every chrome pixel is painted by egui. No acrylic,
//! no blur, no offscreen buffers - flat layers only, per the memory red line.

use egui::{Color32, Context, FontData, FontDefinitions, FontFamily, FontId, Stroke};
use std::sync::Arc;

pub const TITLE_H: f32 = 40.0;
pub const COMMAND_H: f32 = 46.0;
pub const ADDRESS_H: f32 = 44.0;
pub const STATUS_H: f32 = 28.0;
pub const NAV_W: f32 = 224.0;
pub const PREVIEW_W: f32 = 288.0;
pub const ROW_H: f32 = 30.0;
pub const HEADER_H: f32 = 30.0;
pub const TAB_MIN_W: f32 = 108.0;
pub const TAB_MAX_W: f32 = 212.0;
pub const WINBTN_W: f32 = 46.0;
pub const SASH_W: f32 = 6.0;
/// Properties is a real, fixed-size OS viewport - never a floating egui window.
pub const PROP_W: f32 = 560.0;
/// 660 -> 760 -> 800: 常规 tab gained a 132 pt 文件校验 card
/// (MD5 / SHA-1 / SHA-256). The
/// other three tabs use top-anchored fixed-height cards, so extra room only
/// lengthens their bottom gutter and never shifts any control.
///
/// 800 -> 912: 驱动器「常规」tab 的「硬盘信息」卡从单行 76 pt 改为
/// 两行类别 chip 102 pt（+26）。属性页内容区不可滚动，窗口同步 +26，
/// 保持下方「磁盘占用」卡高度不变；其它 tab 只增加底部留白。
pub const PROP_H: f32 = 912.0;
pub const PROP_TITLE_H: f32 = 40.0;
pub const PROP_TAB_H: f32 = 38.0;
pub const PROP_FOOT_H: f32 = 60.0;
/// 空间占用分析：独立的 TreeMap 视窗，宽到足以并排放排行侧栏。
pub const SPACE_W: f32 = 1120.0;
pub const SPACE_H: f32 = 720.0;
/// 格式化向导：独立视窗。
pub const FORMAT_W: f32 = 520.0;
pub const FORMAT_H: f32 = 560.0;
/// Rename-failure feedback: a compact, real OS viewport (not an egui Area).
pub const RENAME_FAIL_W: f32 = 520.0;
pub const RENAME_FAIL_H: f32 = 288.0;
/// Transfer-progress viewport - compact and sized to its content. `OPS_H` is
/// the upper cap; `draw_operations_window` derives a smaller, per-task height
/// from `OPS_MIN_H` + `OPS_TASK_H` so a single task leaves no dead space.
pub const OPS_W: f32 = 520.0;
pub const OPS_H: f32 = 460.0;
/// Minimum viewport height (chrome + empty state) and the per-task card height.
/// Kept public so the operations dialog can size the window to the task count.
pub const OPS_MIN_H: f32 = 236.0;
pub const OPS_TASK_H: f32 = 104.0;
/// 文件操作窗口：每个任务一个固定尺寸。进度与速度视图共用同一高度，
/// 切换视图只换图表内容，窗口不再跳变。
pub const OP_W: f32 = 480.0;
pub const OP_H_BAR: f32 = 408.0;
pub const OP_H_SPEED: f32 = 408.0;

/// Segoe MDL2 Assets / Segoe Fluent Icons PUA glyphs (Win10/Win11 share these).
pub mod ic {
    pub const MENU: char = '\u{E700}';
    pub const CHEVRON_DOWN: char = '\u{E70D}';
    pub const CHEVRON_UP: char = '\u{E70E}';
    pub const EDIT: char = '\u{E70F}';
    pub const ADD: char = '\u{E710}';
    pub const CANCEL: char = '\u{E711}';
    pub const MORE: char = '\u{E712}';
    pub const SETTING: char = '\u{E713}';
    pub const FILTER: char = '\u{E71C}';
    pub const SEARCH: char = '\u{E721}';
    pub const FORWARD: char = '\u{E72A}';
    pub const BACK: char = '\u{E72B}';
    pub const REFRESH: char = '\u{E72C}';
    pub const SHARE: char = '\u{E72D}';
    pub const STAR: char = '\u{E734}';
    pub const REMOVE: char = '\u{E738}';
    pub const UP: char = '\u{E74A}';
    pub const DELETE: char = '\u{E74D}';
    pub const SAVE: char = '\u{E74E}';
    pub const CHEVRON_LEFT: char = '\u{E76B}';
    pub const CHEVRON_RIGHT: char = '\u{E76C}';
    pub const PASTE: char = '\u{E77F}';
    pub const CONTACT: char = '\u{E77B}';
    pub const GLOBE: char = '\u{E774}';
    pub const CLOUD: char = '\u{E753}';
    pub const PACKAGE: char = '\u{E7B8}';
    pub const BROWSE_PHOTOS: char = '\u{E7C5}';
    pub const PAGE: char = '\u{E7C3}';
    pub const SDCARD: char = '\u{E7F1}';
    pub const OPEN_PANE: char = '\u{E8A0}';
    pub const DOCUMENT: char = '\u{E8A5}';
    pub const RENAME: char = '\u{E8AC}';
    pub const FOLDER: char = '\u{E8B7}';
    pub const CUT: char = '\u{E8C6}';
    pub const COPY: char = '\u{E8C8}';
    pub const SORT: char = '\u{E8CB}';
    pub const AUDIO: char = '\u{E8D6}';
    pub const FOLDER_FILL: char = '\u{E8D5}';
    pub const TAG: char = '\u{E8EC}';
    pub const NEW_FOLDER: char = '\u{E8F4}';
    pub const PREVIEW: char = '\u{E8FF}';
    pub const GROUP: char = '\u{E902}';
    pub const INFO: char = '\u{E946}';
    pub const NETWORK: char = '\u{E968}';
    pub const PC1: char = '\u{E977}';
    pub const VIEW: char = '\u{E890}';
    pub const CLOSE_PANE: char = '\u{E89F}';
    pub const DOWNLOAD: char = '\u{E896}';
    pub const PHOTO: char = '\u{E91B}';
    pub const CHROME_CLOSE: char = '\u{E8BB}';
    pub const CHROME_MIN: char = '\u{E921}';
    pub const CHROME_MAX: char = '\u{E922}';
    pub const CHROME_RESTORE: char = '\u{E923}';
    pub const HOME: char = '\u{E80F}';
    pub const FOLDER_OPEN: char = '\u{E838}';
    pub const VIDEO: char = '\u{E714}';
    pub const CHECK: char = '\u{E73E}';
    pub const PIN: char = '\u{E718}';
    pub const HISTORY: char = '\u{E81C}';
    pub const ALIGN_LEFT: char = '\u{E8E4}';
    pub const CLOCK: char = '\u{E81C}';
    pub const LINK: char = '\u{E71B}';
}

pub fn icon_font(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(Arc::from("fluent")))
}

pub fn icon_font_id() -> FontFamily {
    FontFamily::Name(Arc::from("fluent"))
}

/// A single flat semantic palette. Kept `Copy` so draw code never borrows `self`.
#[derive(Clone, Copy, Debug)]
pub struct Theme {
    pub dark: bool,
    pub titlebar: Color32,
    pub tab_active: Color32,
    pub tab_hover: Color32,
    pub tab_inactive: Color32,
    pub tab_active_border: Color32,
    pub chrome: Color32,
    pub surface: Color32,
    pub list_bg: Color32,
    pub row_hover: Color32,
    pub row_selected: Color32,
    pub row_selected_unfocused: Color32,
    pub control_bg: Color32,
    pub control_border: Color32,
    pub control_hover: Color32,
    pub border: Color32,
    pub divider: Color32,
    pub text: Color32,
    pub text_sub: Color32,
    pub text_faint: Color32,
    pub accent: Color32,
    pub on_accent: Color32,
    pub popup: Color32,
    pub popup_hover: Color32,
    pub danger: Color32,
    pub shadow: Color32,
}

fn parse_hex(s: &str) -> Option<Color32> {
    let s = s.trim().trim_start_matches('#');
    let byte = |a: usize, b: usize| u8::from_str_radix(&s[a..b], 16).ok();
    match s.len() {
        6 => Some(Color32::from_rgb(byte(0, 2)?, byte(2, 4)?, byte(4, 6)?)),
        8 => Some(Color32::from_rgba_unmultiplied(
            byte(0, 2)?, byte(2, 4)?, byte(4, 6)?, byte(6, 8)?,
        )),
        _ => None,
    }
}

impl Theme {
    /// Blend two palettes so a theme switch cross-fades instead of blinking.
    pub fn lerp(from: Theme, to: Theme, t: f32) -> Theme {
        use crate::anim::mix;
        macro_rules! c { ($f:ident) => { mix(from.$f, to.$f, t) }; }
        Theme {
            dark: to.dark,
            titlebar: c!(titlebar),
            tab_active: c!(tab_active),
            tab_hover: c!(tab_hover),
            tab_inactive: c!(tab_inactive),
            tab_active_border: c!(tab_active_border),
            chrome: c!(chrome),
            surface: c!(surface),
            list_bg: c!(list_bg),
            row_hover: c!(row_hover),
            row_selected: c!(row_selected),
            row_selected_unfocused: c!(row_selected_unfocused),
            control_bg: c!(control_bg),
            control_border: c!(control_border),
            control_hover: c!(control_hover),
            border: c!(border),
            divider: c!(divider),
            text: c!(text),
            text_sub: c!(text_sub),
            text_faint: c!(text_faint),
            accent: c!(accent),
            on_accent: c!(on_accent),
            popup: c!(popup),
            popup_hover: c!(popup_hover),
            danger: c!(danger),
            shadow: c!(shadow),
        }
    }

    /// Loads the palette from assets/themes/*.json; built-in defaults remain as
    /// a fallback when the theme resources are missing.
    pub fn load(dark: bool, assets: &std::path::Path) -> Theme {
        let mut t = if dark { Theme::dark() } else { Theme::light() };
        let file = assets.join("themes").join(if dark { "dark.json" } else { "light.json" });
        if let Ok(text) = std::fs::read_to_string(file) {
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) {
                macro_rules! col {
                    ($name:literal, $field:ident) => {
                        if let Some(x) = v.get($name).and_then(|x| x.as_str()) {
                            if let Some(c) = parse_hex(x) { t.$field = c; }
                        }
                    };
                }
                col!("titlebar", titlebar);
                col!("tab_active", tab_active);
                col!("tab_hover", tab_hover);
                col!("tab_inactive", tab_inactive);
                col!("tab_active_border", tab_active_border);
                col!("chrome", chrome);
                col!("surface", surface);
                col!("list_bg", list_bg);
                col!("row_hover", row_hover);
                col!("row_selected", row_selected);
                col!("row_selected_unfocused", row_selected_unfocused);
                col!("control_bg", control_bg);
                col!("control_border", control_border);
                col!("control_hover", control_hover);
                col!("border", border);
                col!("divider", divider);
                col!("text", text);
                col!("text_sub", text_sub);
                col!("text_faint", text_faint);
                col!("accent", accent);
                col!("on_accent", on_accent);
                col!("popup", popup);
                col!("popup_hover", popup_hover);
                col!("danger", danger);
                col!("shadow", shadow);
            }
        }
        t
    }

    pub fn light() -> Self {
        Self {
            dark: false,
            titlebar: c(0xF2, 0xF2, 0xF2),
            tab_active: c(0xFC, 0xFC, 0xFC),
            tab_hover: c(0xE8, 0xE8, 0xE8),
            tab_inactive: Color32::TRANSPARENT,
            tab_active_border: c(0xE3, 0xE3, 0xE3),
            chrome: c(0xF9, 0xF9, 0xF9),
            surface: c(0xFF, 0xFF, 0xFF),
            list_bg: c(0xFF, 0xFF, 0xFF),
            row_hover: c(0xF2, 0xF2, 0xF2),
            row_selected: c(0xDB, 0xEC, 0xFA),
            row_selected_unfocused: c(0xEE, 0xEE, 0xEE),
            control_bg: c(0xFF, 0xFF, 0xFF),
            control_border: c(0xD9, 0xD9, 0xD9),
            control_hover: c(0xF0, 0xF0, 0xF0),
            border: c(0xE4, 0xE4, 0xE4),
            divider: c(0xEA, 0xEA, 0xEA),
            text: c(0x1A, 0x1A, 0x1A),
            text_sub: c(0x60, 0x60, 0x60),
            text_faint: c(0x9A, 0x9A, 0x9A),
            accent: c(0x00, 0x67, 0xC0),
            on_accent: c(0xFF, 0xFF, 0xFF),
            popup: c(0xFB, 0xFB, 0xFB),
            popup_hover: c(0xEC, 0xEC, 0xEC),
            danger: c(0xC4, 0x2B, 0x1C),
            shadow: Color32::from_black_alpha(18),
        }
    }

    pub fn dark() -> Self {
        Self {
            dark: true,
            titlebar: c(0x1B, 0x1B, 0x1B),
            tab_active: c(0x30, 0x30, 0x30),
            tab_hover: c(0x28, 0x28, 0x28),
            tab_inactive: Color32::TRANSPARENT,
            tab_active_border: c(0x3A, 0x3A, 0x3A),
            chrome: c(0x25, 0x25, 0x25),
            surface: c(0x1E, 0x1E, 0x1E),
            list_bg: c(0x1C, 0x1C, 0x1C),
            row_hover: c(0x2C, 0x2C, 0x2C),
            row_selected: c(0x2E, 0x4B, 0x6B),
            row_selected_unfocused: c(0x33, 0x33, 0x33),
            control_bg: c(0x2B, 0x2B, 0x2B),
            control_border: c(0x42, 0x42, 0x42),
            control_hover: c(0x36, 0x36, 0x36),
            border: c(0x39, 0x39, 0x39),
            divider: c(0x33, 0x33, 0x33),
            text: c(0xF5, 0xF5, 0xF5),
            text_sub: c(0xB4, 0xB4, 0xB4),
            text_faint: c(0x80, 0x80, 0x80),
            accent: c(0x60, 0xCD, 0xFF),
            on_accent: c(0x00, 0x1A, 0x28),
            popup: c(0x2C, 0x2C, 0x2C),
            popup_hover: c(0x3A, 0x3A, 0x3A),
            danger: c(0xFF, 0x99, 0x91),
            shadow: Color32::from_black_alpha(70),
        }
    }

    pub fn hairline(&self) -> Stroke {
        Stroke::new(1.0_f32, self.border)
    }
}

const fn c(r: u8, g: u8, b: u8) -> Color32 {
    Color32::from_rgb(r, g, b)
}

fn font_data(bytes: Vec<u8>) -> Arc<FontData> {
    Arc::new(FontData::from_owned(bytes))
}

/// Installs the three subset fonts shipped in `assets/fonts`.
/// The full Microsoft YaHei TTC (19 MiB) is never loaded - the subset covers
/// GB2312 plus every UI string, so resident font data stays under 2 MiB.
pub fn configure_fonts(ctx: &Context) {
    let mut defs = FontDefinitions::default();
    let dir = crate::loader::asset("fonts");
    let win = std::env::var("WINDIR")
        .unwrap_or_else(|_| "C:\\Windows".into()).replace('\\', "/");
    let mut installed = false;
    for (key, file) in [
        ("zf-latin", "ZenSans-Latin.ttf"),
        ("zf-cjk", "ZenSans-CJK.ttf"),
        ("zf-icons", "ZenIcons.ttf"),
    ] {
        if let Ok(bytes) = std::fs::read(dir.join(file)) {
            defs.font_data.insert(key.into(), font_data(bytes));
            installed = true;
        }
    }
    if !installed {
        // The subsets are generated locally from the host's Windows fonts and
        // are not redistributable. On a machine without them, fall back to the
        // system fonts directly (larger, but always available and licensed).
        for (key, file) in [
            ("zf-latin", "Fonts/segoeui.ttf"),
            ("zf-cjk", "Fonts/msyh.ttc"),
            ("zf-icons", "Fonts/segmdl2.ttf"),
        ] {
            if let Ok(bytes) = std::fs::read(format!("{win}/{file}")) {
                defs.font_data.insert(key.into(), font_data(bytes));
                installed = true;
            }
        }
        if !installed { return; }
    }

    // 子集字体不含数学符号（∫ √ ∑ ∞ π α…），阅读器渲染 LaTeX 时会显示成
    // 缺字方框。追加系统 Segoe UI Symbol 作为最后的字形回退，常规文字仍
    // 由体积更小的 ZenSans 子集提供。
    let math_ok = std::fs::read(format!("{win}/Fonts/seguisym.ttf")).ok()
        .map(|bytes| {
            defs.font_data.insert("zf-math".into(), font_data(bytes));
        }).is_some();
    // 两套文字字体同源（同一份微软雅黑），先拉丁后中文只是为了让 ASCII
    // 走体积更小的子集。内置字体排在最后：它们只在两套子集都缺该字形时
    // 才兜底，否则同一句里的中英文会被拆成不同家族，肉眼就是"字体不一样"。
    let builtin = defs.families
        .get(&FontFamily::Proportional)
        .cloned()
        .unwrap_or_default();
    let mut chain = vec!["zf-latin".to_owned(), "zf-cjk".to_owned()];
    if math_ok { chain.push("zf-math".to_owned()); }
    chain.extend(builtin);
    defs.families.insert(FontFamily::Proportional, chain);
    defs.families.insert(
        FontFamily::Monospace,
        vec!["zf-latin".to_owned(), "zf-cjk".to_owned()],
    );
    if defs.font_data.contains_key("zf-icons") {
        defs.families.insert(icon_font_id(), vec!["zf-icons".to_owned()]);
    }
    ctx.set_fonts(defs);

    let mut style = (*ctx.style()).clone();
    style.text_styles.insert(
        egui::TextStyle::Body,
        FontId::new(13.5, FontFamily::Proportional),
    );
    style.text_styles.insert(
        egui::TextStyle::Button,
        FontId::new(13.0, FontFamily::Proportional),
    );
    style.text_styles.insert(
        egui::TextStyle::Small,
        FontId::new(11.5, FontFamily::Proportional),
    );
    style.spacing.item_spacing = egui::vec2(4.0, 4.0);
    style.spacing.window_margin = egui::Margin::same(0);
    style.spacing.scroll = egui::style::ScrollStyle::solid();
    // 无边框窗口最外 8pt 是缩放命中带，滚动条不能压进去（会被同帧的
    // BeginResize 抢走）。但也不能推太远：20pt 让所有列表的滚动条都明显
    // 偏左。9pt = 8pt 命中带 + 1pt 余量，视觉上贴着右缘，仍不重叠。
    style.spacing.scroll.bar_outer_margin = 9.0;
    style.visuals.dark_mode = ctx.style().visuals.dark_mode;
    ctx.set_style(style);
}

pub fn apply_visuals(ctx: &Context, theme: Theme) {
    let mut v = if theme.dark {
        egui::Visuals::dark()
    } else {
        egui::Visuals::light()
    };
    v.window_fill = theme.popup;
    v.panel_fill = theme.surface;
    v.extreme_bg_color = theme.list_bg;
    v.faint_bg_color = theme.row_hover;
    v.widgets.noninteractive.bg_fill = Color32::TRANSPARENT;
    v.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, theme.text);
    // No implicit panel/window outlines (they showed up as a bright vertical
    // line next to the details pane).
    v.widgets.noninteractive.bg_stroke = Stroke::NONE;
    v.widgets.hovered.bg_fill = theme.control_hover;
    v.widgets.active.bg_fill = theme.row_selected;
    v.selection.bg_fill = theme.row_selected;
    v.selection.stroke = Stroke::new(1.0_f32, Color32::TRANSPARENT);
    v.window_shadow = egui::epaint::Shadow::NONE;
    v.popup_shadow = egui::epaint::Shadow::NONE;
    v.widgets.noninteractive.corner_radius = egui::CornerRadius::same(4);
    v.widgets.hovered.corner_radius = egui::CornerRadius::same(4);
    v.widgets.active.corner_radius = egui::CornerRadius::same(4);
    ctx.set_visuals(v);
}

#[cfg(test)]
mod tests {
    

    /// 从 TTF 的 name 表里取家族名（nameID 1）。文件是可信任的本地素材，
    /// 这里只做最小解析：够用来比较两套子集是否同源。
    fn family_name(path: &std::path::Path) -> String {
        let b = std::fs::read(path).expect("字体子集缺失，先跑 tools/build_fonts.py");
        let u16_at = |o: usize| u16::from_be_bytes([b[o], b[o + 1]]) as usize;
        let mut count = 0usize;
        let tables = u16_at(4);
        for i in 0..tables {
            let rec = 12 + i * 16;
            if &b[rec..rec + 4] != b"name" { continue; }
            count = u16_at(rec + 12);
            let start = u32::from_be_bytes([b[rec + 8], b[rec + 9], b[rec + 10], b[rec + 11]]) as usize;
            let n = u16_at(start + 2);
            // name 表按平台各存一份；优先取 Windows / Unicode 的英文名
            // （platform 3），否则拿到的是 Mac 那条（可能是别的字体名）。
            for want_win in [true, false] {
                for j in 0..n {
                    let r = start + 6 + j * 12;
                    let platform = u16_at(r);
                    if u16_at(r + 6) != 1 { continue; }
                    if want_win && platform != 3 { continue; }
                    if !want_win && platform == 3 { continue; }
                    let len = u16_at(r + 8);
                    let off = u16_at(r + 10);
                    let s = start + off;
                    return String::from_utf16_lossy(
                        &(0..len / 2)
                            .map(|k| u16::from_be_bytes([b[s + k * 2], b[s + k * 2 + 1]]))
                            .collect::<Vec<u16>>());
                }
            }
        }
        panic!("{} 没有 name 表（tables={count}）", path.display());
    }

    /// 两套文字子集必须同源：否则同一句里的中英文会画成两种风格。
    /// 曾经拉丁取 Segoe UI、中文取微软雅黑，`1` 一个 15 点一个 11 点，
    /// 界面看起来就像「字体不一样」。
    #[test]
    fn latin_and_cjk_subsets_share_one_typeface() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/fonts");
        let latin = family_name(&dir.join("ZenSans-Latin.ttf"));
        let cjk = family_name(&dir.join("ZenSans-CJK.ttf"));
        assert!(!latin.is_empty());
        assert_eq!(latin, cjk, "拉丁子集与中文子集来自不同字体家族");
    }
}
