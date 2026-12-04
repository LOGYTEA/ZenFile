//! Fluent UI System Icons - monochrome (regular) variant.
//!
//! Used for the command bar, the status bar and the tab strip. The official
//! SVGs ship with a fixed dark fill (#212121); before rasterising we rewrite
//! every quoted colour to the current theme foreground, so one asset set works
//! for both light and dark palettes. Textures are cached by (icon, size, colour)
//! under a small byte budget.

use egui::{Color32, ColorImage, Context, TextureHandle, TextureOptions};
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MonoIcon {
    Add, Subtract, Cut, Copy, Paste, Rename, Share, Delete,
    Sort, View, More, Grid, AppsList, AppsListDetail, ChevronDown,
    Open, Refresh, Info,
    /// 通知中心铃铛。
    Alert,
    /// 控制中心推子。
    Options,
    ChevronRight, FolderAdd,
    /// 勾选标记：表示已启用，不表示收藏。
    Checkmark,
    FolderOpen, Settings, Dismiss, Document, Clock, Tag, Filter, Link, Pin,
    PanelLeft, PanelRight, Navigation, Text, NumberRow, Apps, Question,
    Shield, Puzzle, Color, Moon, Sun, Eye, EyeOff, HardDrive, Cloud,
    ArrowLeft, ArrowRight, ArrowUp, ChevronUp, Search, Maximize, Square,
    Keyboard,
    /// Windows 徽标。
    WinLogo,
    /// 收藏星标：空心 = 未收藏，实心 = 已收藏（行内按钮与导航窗格共用）。
    Star, StarFill,
    Spark,
    /// 语音输入。
    Mic,
    /// 设置页语义图标。
    Speaker2, SpeakerMute, Wifi1, Bluetooth, Print, Camera, Desktop,
    Battery10, PlugConnected, Cursor, XboxController, Accessibility, Location,
    Image, LockClosed, Person, People, History, Pause, ZoomIn, Globe, Megaphone,
    Calendar, Video, Key, Record,
    /// 处理器 / 主板。
    Board,
    /// 数据曲线、清空回收站、发布、关机。
    DataLine, BinFull, Rocket, Power,
    /// 逆时针箭头：撤销、恢复。
    ArrowCounterclockwise,
    /// 品牌标志（模型提供商目录用）。
    BrandDeepseek, BrandOllama, BrandOpenrouter, BrandAnthropic, BrandQwen,
    BrandKimi, BrandMinimax, BrandMistral, BrandBaidu, BrandBytedance,
    BrandModelscope, BrandAlibaba, BrandTencent, BrandLmStudio, BrandVllm,
    BrandGemini, BrandPerplexity,
}

impl MonoIcon {
    const ALL: &'static [(MonoIcon, &'static str)] = &[
        (MonoIcon::Add, "add"),
        (MonoIcon::Subtract, "subtract"),
        (MonoIcon::Cut, "cut"),
        (MonoIcon::Copy, "copy"),
        (MonoIcon::Paste, "paste"),
        (MonoIcon::Rename, "rename"),
        (MonoIcon::Share, "share"),
        (MonoIcon::Delete, "delete"),
        (MonoIcon::Sort, "sort"),
        (MonoIcon::View, "view"),
        (MonoIcon::More, "more"),
        (MonoIcon::Grid, "grid"),
        (MonoIcon::AppsList, "apps_list"),
        (MonoIcon::AppsListDetail, "apps_list_detail"),
        (MonoIcon::ChevronDown, "chevron_down"),
        (MonoIcon::Open, "open"),
        (MonoIcon::Refresh, "refresh"),
        (MonoIcon::Info, "info"),
        (MonoIcon::Alert, "alert"),
        (MonoIcon::Options, "options"),
        (MonoIcon::ChevronRight, "chevron_right"),
        (MonoIcon::FolderAdd, "folder_add"),
        (MonoIcon::Checkmark, "checkmark"),
        (MonoIcon::FolderOpen, "folder_open"),
        (MonoIcon::Settings, "settings"),
        (MonoIcon::Dismiss, "dismiss"),
        (MonoIcon::Document, "document"),
        (MonoIcon::Clock, "clock"),
        (MonoIcon::Tag, "tag"),
        (MonoIcon::Filter, "filter"),
        (MonoIcon::Link, "link"),
        (MonoIcon::Pin, "pin"),
        (MonoIcon::PanelLeft, "panel_left"),
        (MonoIcon::PanelRight, "panel_right"),
        (MonoIcon::Navigation, "navigation"),
        (MonoIcon::Text, "text"),
        (MonoIcon::NumberRow, "number_row"),
        (MonoIcon::Apps, "apps"),
        (MonoIcon::Question, "question"),
        (MonoIcon::Shield, "shield"),
        (MonoIcon::Puzzle, "puzzle"),
        (MonoIcon::Color, "color"),
        (MonoIcon::Moon, "moon"),
        (MonoIcon::Sun, "sun"),
        (MonoIcon::Eye, "eye"),
        (MonoIcon::EyeOff, "eye_off"),
        (MonoIcon::HardDrive, "hard_drive"),
        (MonoIcon::Cloud, "cloud"),
        (MonoIcon::ArrowLeft, "arrow_left"),
        (MonoIcon::ArrowRight, "arrow_right"),
        (MonoIcon::ArrowUp, "arrow_up"),
        (MonoIcon::ChevronUp, "chevron_up"),
        (MonoIcon::Search, "search"),
        (MonoIcon::Maximize, "maximize"),
        (MonoIcon::Square, "square"),
        (MonoIcon::Keyboard, "keyboard"),
        (MonoIcon::WinLogo, "ft-win"),
        (MonoIcon::Star, "star"),
        (MonoIcon::StarFill, "star_fill"),
        (MonoIcon::Spark, "spark"),
        (MonoIcon::Mic, "mic"),
        (MonoIcon::Speaker2, "speaker_2"),
        (MonoIcon::SpeakerMute, "speaker_mute"),
        (MonoIcon::Wifi1, "wifi_1"),
        (MonoIcon::Bluetooth, "bluetooth"),
        (MonoIcon::Print, "print"),
        (MonoIcon::Camera, "camera"),
        (MonoIcon::Desktop, "desktop"),
        (MonoIcon::Battery10, "battery_10"),
        (MonoIcon::PlugConnected, "plug_connected"),
        (MonoIcon::Cursor, "cursor"),
        (MonoIcon::XboxController, "xbox_controller"),
        (MonoIcon::Accessibility, "accessibility"),
        (MonoIcon::Location, "location"),
        (MonoIcon::Image, "image"),
        (MonoIcon::LockClosed, "lock_closed"),
        (MonoIcon::Person, "person"),
        (MonoIcon::People, "people"),
        (MonoIcon::History, "history"),
        (MonoIcon::Pause, "pause"),
        (MonoIcon::ZoomIn, "zoom_in"),
        (MonoIcon::Globe, "globe"),
        (MonoIcon::Megaphone, "megaphone"),
        (MonoIcon::Calendar, "calendar"),
        (MonoIcon::Video, "video"),
        (MonoIcon::Key, "key"),
        (MonoIcon::Record, "record"),
        (MonoIcon::Board, "board"),
        (MonoIcon::DataLine, "data_line"),
        (MonoIcon::BinFull, "bin_full"),
        (MonoIcon::Rocket, "rocket"),
        (MonoIcon::Power, "power"),
        (MonoIcon::ArrowCounterclockwise, "arrow_counterclockwise"),
        (MonoIcon::BrandDeepseek, "deepseek"),
        (MonoIcon::BrandOllama, "ollama"),
        (MonoIcon::BrandOpenrouter, "openrouter"),
        (MonoIcon::BrandAnthropic, "anthropic"),
        (MonoIcon::BrandQwen, "qwen"),
        (MonoIcon::BrandKimi, "kimi"),
        (MonoIcon::BrandMinimax, "minimax"),
        (MonoIcon::BrandMistral, "mistralai"),
        (MonoIcon::BrandBaidu, "baidu"),
        (MonoIcon::BrandBytedance, "bytedance"),
        (MonoIcon::BrandModelscope, "modelscope"),
        (MonoIcon::BrandAlibaba, "alibabacloud"),
        (MonoIcon::BrandTencent, "tencenthy"),
        (MonoIcon::BrandLmStudio, "lmstudio"),
        (MonoIcon::BrandVllm, "vllm"),
        (MonoIcon::BrandGemini, "googlegemini"),
        (MonoIcon::BrandPerplexity, "perplexity"),
    ];

    pub fn key(self) -> &'static str {
        Self::ALL.iter().find(|(i, _)| *i == self).map(|(_, k)| *k).unwrap_or("add")
    }

    /// 按资源键反查图标（品牌图标表用的是字符串键）。
    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.iter().find(|(_, k)| *k == key).map(|(i, _)| *i)
    }

    fn svg(self) -> Option<Vec<u8>> {
        static CACHE: OnceLock<Mutex<HashMap<&'static str, Vec<u8>>>> = OnceLock::new();
        let key = self.key();
        let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
        if let Ok(g) = cache.lock() {
            if let Some(v) = g.get(key) { return Some(v.clone()); }
        }
        // Windows 徽标在分格式资源目录，其余图标在单色集。
        let dir = if key == "ft-win" { "filetypes" } else { "fluent-mono" };
        let path = crate::loader::asset(dir).join(format!("{key}.svg"));
        let mut data = std::fs::read(path).ok()?;
        // 去掉彩色底板与渐变，四个窗格交给 recolor 上单色。
        if key == "ft-win" {
            let mut s = String::from_utf8_lossy(&data).into_owned();
            s = s.replace("url(#win-base)", "none")
                 .replace("url(#win-base-shade)", "none");
            for n in 1..=4 {
                s = s.replace(&format!("url(#win-pane{n})"), "#212121");
            }
            data = s.into_bytes();
        }
        if let Ok(mut g) = cache.lock() { g.insert(key, data.clone()); }
        Some(data)
    }
}

/// Replace every quoted hex colour (and `currentColor`) with the theme colour.
fn recolor(svg: &str, hex: &str) -> String {
    let mut out = String::with_capacity(svg.len() + 32);
    for (i, part) in svg.split('"').enumerate() {
        if i > 0 { out.push('"'); }
        let is_hex = part.len() == 7 || part.len() == 9;
        if (part.starts_with('#') && is_hex && part[1..].bytes().all(|b| b.is_ascii_hexdigit()))
            || part == "currentColor"
        {
            out.push_str(hex);
        } else {
            out.push_str(part);
        }
    }
    out
}

const MONO_BUDGET: usize = 512 * 1024;

type MonoIconItems = HashMap<(MonoIcon, u32, [u8; 4]), (TextureHandle, usize, u64)>;

#[derive(Default)]
pub struct MonoIconCache {
    items: MonoIconItems,
    used: usize,
    clock: u64,
}

impl MonoIconCache {
    pub fn get(
        &mut self, ctx: &Context, icon: MonoIcon, px: u32, color: Color32,
    ) -> Option<TextureHandle> {
        let px = px.clamp(10, 64);
        let key = (icon, px, color.to_array());
        self.clock += 1;
        if let Some((tex, _, stamp)) = self.items.get_mut(&key) {
            *stamp = self.clock;
            return Some(tex.clone());
        }
        let raw = icon.svg()?;
        let svg = String::from_utf8_lossy(&raw);
        let hex = format!("#{:02X}{:02X}{:02X}", color.r(), color.g(), color.b());
        let painted = recolor(&svg, &hex);
        let (rgba, w, h) = crate::loader::icon_render(painted.as_bytes(), px)?;
        if rgba.len() < (w as usize) * (h as usize) * 4 { return None; }
        let pixels: Vec<Color32> = rgba.as_chunks::<4>().0.iter()
            .map(|c| Color32::from_rgba_unmultiplied(c[0], c[1], c[2], c[3]))
            .collect();
        let bytes = pixels.len() * 4;
        let image = ColorImage { size: [w as usize, h as usize], pixels };
        while self.used.saturating_add(bytes) > MONO_BUDGET && !self.items.is_empty() {
            let victim = self.items.iter().min_by_key(|(_, (_, _, s))| *s).map(|(k, _)| *k);
            if let Some(k) = victim {
                if let Some((_, b, _)) = self.items.remove(&k) {
                    self.used = self.used.saturating_sub(b);
                }
            } else { break; }
        }
        let tex = ctx.load_texture(
            format!("fluent-mono-{}-{}-{}", icon.key(), px, hex),
            image,
            TextureOptions::LINEAR,
        );
        self.used = self.used.saturating_add(bytes);
        self.items.insert(key, (tex.clone(), bytes, self.clock));
        Some(tex)
    }

    /// 单色图标缓存占用字节；状态栏统计暂未接入读取方。
    #[allow(dead_code)]
    pub fn used_bytes(&self) -> usize { self.used }
}

#[cfg(test)]
mod tests {
    use super::{recolor, MonoIcon};

    /// 只替换 6 位色值；8 位带 alpha 的色值会被压成 6 位，资源里不许出现。
    #[test]
    fn recolor_replaces_only_supported_colours() {
        let src = r##"<path fill="#FF0000" stroke="currentColor" data="#12345" opacity="#ABCDEF10"/>"##;
        let expected = r##"<path fill="#112233" stroke="#112233" data="#12345" opacity="#112233"/>"##;
        assert_eq!(recolor(src, "#112233"), expected);
    }

    /// 资源缺失时 svg() 静默返回 None，图标会画成空白，只能靠这条测试兜住。
    #[test]
    fn every_registered_icon_has_its_asset() {
        let root = crate::loader::asset("fluent-mono");
        assert!(root.is_dir(), "图标资源目录不存在: {}", root.display());
        for (icon, key) in MonoIcon::ALL {
            let dir = if *key == "ft-win" { "filetypes" } else { "fluent-mono" };
            let path = crate::loader::asset(dir).join(format!("{key}.svg"));
            assert!(path.is_file(), "{icon:?} 缺少资源 {}", path.display());
        }
    }
}
