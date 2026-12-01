//! Fluent UI System Icons (Color variant) - runtime asset layer.
//!
//! The SVG sources are shipped as loose files in `assets/fluent-color/` and
//! rasterised by `zenfile_media.dll` on first use. Only textures actually drawn
//! by the viewport are kept, under a byte budget; the SVG bytes are cached once.
//!
//! There are TWO icon sources, kept in separate directories:
//!  * `assets/fluent-color/` - vendored Fluent UI colour glyphs (MIT,
//!    Microsoft Corporation) for shell chrome, navigation, folders, drives
//!    and the file families the per-format set does not cover.
//!  * `assets/filetypes/` - a dedicated per-format Fluent Color set supplied
//!    for ZenFile. `format_icons.rs` maps every supported extension to one
//!    of these; audio is always `ft-wav`, archives are always `ft-zip`.
//!
//! `filetype_map.rs` holds the legacy extension -> category classification
//! and now only serves as a fallback. See the SOURCES.txt in each asset
//! directory for provenance.

use egui::{Color32, ColorImage, Context, TextureHandle, TextureOptions};
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Mutex, OnceLock};

use zenfile_core::model::{archive_source, FileKind, VIRTUAL_NETWORK, VIRTUAL_PC, VIRTUAL_SETTINGS};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ColorIcon {
    Folder, Image, Video, Audio, Document, Text, Code, App, Archive, Drive,
    ThisPc, Home, Network, Cloud, Star, History, Settings, Table, Book,
    Plugin, Library, Desktop, Downloads, Work, Help, Warning, Clock, Pin,
    Link, Search, Options, Notes, Mail, Calendar, Paint, DocAdd, Shield,
    Pdf, Database, Font, Disc,
    /// Physical device glyphs used by the "此电脑" page.
    Usb, Floppy, Phone, Camera,
    /// An indexed entry of the local extension taxonomy. The payload is a
    /// category index into `filetype_map::SHORT`; `key()` resolves it to a
    /// general-set glyph name in `filetype_map::KEYS`.
    FileType(u16),
    /// A dedicated per-format glyph from `assets/filetypes/`. The payload is
    /// the asset key (`ft-*`); `svg()` reads that file from the second,
    /// product-specific icon directory.
    Format(&'static str),
}

impl ColorIcon {
    const ALL: &'static [(ColorIcon, &'static str)] = &[
        (ColorIcon::Folder, "folder"), (ColorIcon::Image, "image"),
        (ColorIcon::Video, "video"), (ColorIcon::Audio, "audio"),
        (ColorIcon::Document, "document"), (ColorIcon::Text, "text"),
        (ColorIcon::Code, "code"), (ColorIcon::App, "app"),
        (ColorIcon::Archive, "archive"), (ColorIcon::Drive, "harddrive"),
        (ColorIcon::ThisPc, "thispc"), (ColorIcon::Home, "home"),
        (ColorIcon::Network, "network"), (ColorIcon::Cloud, "cloud"),
        (ColorIcon::Star, "star"), (ColorIcon::History, "history"),
        (ColorIcon::Settings, "settings"), (ColorIcon::Table, "table"),
        (ColorIcon::Book, "book"), (ColorIcon::Plugin, "plugin"),
        (ColorIcon::Library, "library"), (ColorIcon::Desktop, "desktop"),
        (ColorIcon::Downloads, "downloads"), (ColorIcon::Work, "work"),
        (ColorIcon::Help, "help"), (ColorIcon::Warning, "warning"),
        (ColorIcon::Clock, "clock"), (ColorIcon::Pin, "pin"),
        (ColorIcon::Link, "link"), (ColorIcon::Search, "search"),
        (ColorIcon::Options, "options"), (ColorIcon::Notes, "notes"),
        (ColorIcon::Mail, "mail"), (ColorIcon::Calendar, "calendar"),
        (ColorIcon::Paint, "paint"), (ColorIcon::DocAdd, "docadd"),
        (ColorIcon::Shield, "shield"),
        (ColorIcon::Pdf, "pdf"), (ColorIcon::Database, "database"),
        (ColorIcon::Font, "font"), (ColorIcon::Disc, "disc"),
        (ColorIcon::Usb, "usb"), (ColorIcon::Floppy, "floppy"),
        (ColorIcon::Phone, "phone"), (ColorIcon::Camera, "camera"),
    ];

    pub fn key(self) -> &'static str {
        if let ColorIcon::FileType(i) = self {
            return crate::filetype_map::KEYS
                .get(i as usize)
                .copied()
                .unwrap_or("document");
        }
        if let ColorIcon::Format(k) = self { return k; }
        Self::ALL.iter().find(|(i, _)| *i == self).map(|(_, k)| *k).unwrap_or("folder")
    }

    /// Assets live in one of two directories: the general Fluent UI colour
    /// glyphs, or the per-format set. Keys never collide (`ft-` prefix).
    fn asset_dir(self) -> &'static str {
        if matches!(self, ColorIcon::Format(_)) { "filetypes" } else { "fluent-color" }
    }

    /// Reads the SVG from the install directory (cached after first read).
    pub fn svg(self) -> Option<Vec<u8>> {
        static CACHE: OnceLock<Mutex<HashMap<&'static str, Vec<u8>>>> = OnceLock::new();
        let key = self.key();
        let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
        if let Ok(g) = cache.lock() {
            if let Some(v) = g.get(key) { return Some(v.clone()); }
        }
        let path = crate::loader::asset(self.asset_dir()).join(format!("{key}.svg"));
        let data = std::fs::read(path).ok()?;
        if let Ok(mut g) = cache.lock() { g.insert(key, data.clone()); }
        Some(data)
    }

    pub fn for_kind(kind: FileKind) -> Self {
        // Coarse classification is only the last fallback, but it still has
        // to agree with the per-format set (notably: every audio extension is
        // the WAV glyph, every archive is the ZIP glyph).
        match kind {
            FileKind::Folder => ColorIcon::Folder,
            FileKind::Drive => ColorIcon::Drive,
            FileKind::Image => ColorIcon::Image,
            FileKind::Video => ColorIcon::Format("ft-video"),
            FileKind::Audio => ColorIcon::Format("ft-wav"),
            FileKind::Document => ColorIcon::Format("ft-doc"),
            FileKind::Archive => ColorIcon::Format("ft-zip"),
            FileKind::Code => ColorIcon::Code,
            FileKind::App => ColorIcon::Format("ft-win"),
            FileKind::Text => ColorIcon::Text,
            FileKind::Other => ColorIcon::Format("ft-doc"),
        }
    }

    /// Best colour icon for a file extension, or `None` when the extension is
    /// unknown (so callers can fall back to `classify`/`for_kind`).
    /// `ext` may be mixed-case and may include a leading dot.
    ///
    /// Two layers: a small curated table for the file families ZenFile has
    /// always handled itself, then the locally maintained extension
    /// classification in `filetype_map.rs`. Every resolved glyph is one of the
    /// vendored general Fluent UI colour SVGs in `assets/fluent-color/`;
    /// nothing here is hand-drawn or loaded from a second source. This is the
    /// single selector shared by
    /// `for_path`, `for_entry` and the folder-peek `child_thumb`, so
    /// list/grid/properties/preview always agree.
    pub fn for_extension(ext: &str) -> Option<ColorIcon> {
        let ext = ext.trim_start_matches('.').to_ascii_lowercase();
        // The dedicated per-format set wins. It carries the two product rules:
        // all audio formats -> ft-wav, all archives -> ft-zip.
        if let Some(k) = crate::format_icons::lookup(ext.as_str()) {
            return Some(ColorIcon::Format(k));
        }
        if let Some(icon) = Self::curated(ext.as_str()) { return Some(icon); }
        crate::filetype_map::lookup(ext.as_str())
    }

    /// Resolve a local category name to its indexed icon.
    fn cat(short: &str) -> ColorIcon {
        ColorIcon::FileType(crate::filetype_map::index(short))
    }

    fn curated(ext: &str) -> Option<ColorIcon> {
        let icon = match ext {
            // -- Documents, spreadsheets, presentations, PDF ----------------
            // All of these resolve to general-set glyphs via `cat`.
            "doc" | "docx" | "docm" | "docb" | "dot" | "dotx" | "dotm"
            | "wps" | "wpt" => Self::cat("docx"),
            "xls" | "xlsx" | "xlsm" | "xlsb" | "xlt" | "xltx" | "xltm"
            | "xlw" | "et" | "ett" => Self::cat("xlsx"),
            "csv" | "tsv" => Self::cat("csv"),
            "ods" => Self::cat("spreadsheet"),
            "ppt" | "pptx" | "pptm" | "pps" | "ppsx" | "pot" | "potx"
            | "dps" | "dpt" => Self::cat("pptx"),
            "odp" | "key" | "gslides" => Self::cat("presentation"),
            "pdf" => Self::cat("pdf"),
            "rtf" | "odt" | "ott" => Self::cat("rtf"),
            "one" | "onetoc" | "onepkg" => Self::cat("one"),
            // -- Windows installers / executables --------------------------
            // Microsoft's own map already sends msi/appx/xap to `exe`.
            "exe" | "com" | "scr" | "pif" | "appref-ms" | "xap" | "application"
            | "msi" | "msix" | "appx" | "appxbundle" | "msu" | "msp" | "mst"
                => Self::cat("exe"),
            "cab" | "dll" | "sys" | "ocx" | "drv" | "vxd" => Self::cat("sysfile"),
            // -- macOS / iOS installers & disk images ----------------------
            // Microsoft's own map sends dmg/pkg to `archive`; ipa is grouped
            // here too so Apple packages are distinct from Windows ones.
            "dmg" | "pkg" | "mpkg" | "ipa" | "app" | "cdr" | "toast"
            | "sparseimage" => Self::cat("archive"),
            // -- Linux packages --------------------------------------------
            // Not covered by Microsoft's map; a real library `zip` package
            // glyph, distinct from both Windows and Apple installers.
            "deb" | "udeb" | "rpm" | "appimage" | "snap" | "flatpak"
            | "flatpakref" | "pacman" | "ebuild" => Self::cat("zip"),
            // -- Android packages ------------------------------------------
            // Microsoft's own map sends apk/ipa to `exe`.
            "apk" | "aab" | "apks" | "xapk" => Self::cat("exe"),
            // -- Families ZenFile already handled: keep them untouched ------
            "rs" | "py" | "js" | "ts" | "jsx" | "tsx" | "go" | "java"
            | "c" | "cpp" | "h" | "hpp" | "cs" | "rb" | "php" | "sh"
            | "ps1" | "bat" | "cmd" | "html" | "css"
            | "json" | "yaml" | "yml" | "toml" | "xml" => ColorIcon::Code,
            "md" | "txt" | "log" => ColorIcon::Text,
            "zip" | "rar" | "7z" | "tar" | "gz" | "bz2" | "xz" | "zst" => ColorIcon::Archive,
            "mp3" | "wav" | "flac" | "ogg" | "m4a" | "aac" | "wma" | "opus" => ColorIcon::Audio,
            "mp4" | "mkv" | "avi" | "mov" | "wmv" | "flv" | "webm" | "m4v"
            | "mpg" | "mpeg" | "3gp" => ColorIcon::Video,
            "png" | "jpg" | "jpeg" | "gif" | "bmp" | "webp" | "svg" | "ico"
            | "tif" | "tiff" | "avif" | "heic" => ColorIcon::Image,
            "lnk" | "url" | "torrent" => ColorIcon::Link,
            "iso" | "img" | "vhd" | "vhdx" => ColorIcon::Disc,
            "db" | "sqlite" | "sqlite3" | "mdb" | "accdb" => ColorIcon::Database,
            "ttf" | "otf" | "woff" | "woff2" | "fon" => ColorIcon::Font,
            "ini" | "cfg" | "reg" | "conf" | "config" => ColorIcon::Settings,
            _ => return None,
        };
        Some(icon)
    }

    /// ONE selector shared by the file list and the folder-fan preview, so a
    /// child's peek icon can never disagree with the icon shown inside the
    /// folder. Extension wins, then the coarse FileKind classification.
    pub fn for_entry(path: &Path, is_dir: bool, kind: FileKind) -> Self {
        if zenfile_core::model::is_recycle_item(path) {
            return Self::for_recycle_item(path, Self::for_kind(kind));
        }
        if is_dir { return Self::for_path(path); }
        if let Some(ext) = path.extension().and_then(|s| s.to_str()) {
            if let Some(icon) = Self::for_extension(ext) { return icon; }
        }
        Self::for_kind(kind)
    }

    /// 回收站条目的伪路径没有真实扩展名，按删除前的原始路径解析，
    /// 让 `assets/filetypes/` 的分格式套装在回收站里同样生效。
    fn for_recycle_item(path: &Path, fallback: Self) -> Self {
        match crate::recycle::original_for(path) {
            Some(original) => recycle_icon_from_original(&original, fallback),
            None => fallback,
        }
    }

    pub fn for_path(path: &Path) -> Self {
        if path.as_os_str() == VIRTUAL_PC { return ColorIcon::ThisPc; }
        if path.as_os_str() == VIRTUAL_NETWORK { return ColorIcon::Network; }
        if path.as_os_str() == VIRTUAL_SETTINGS { return ColorIcon::Settings; }
        if zenfile_core::model::is_tasks(path) { return ColorIcon::Settings; }
        if zenfile_core::model::cloud_source(path).is_some_and(|(_, remote)| remote.is_empty()) {
            return ColorIcon::Cloud;
        }
        // 只有「回收站」页根/入口用垃圾桶 glyph；页内每个条目必须按它
        // 删除前的文件类型显示，否则整列都是同一个图标。
        if zenfile_core::model::is_recycle(path) {
            return ColorIcon::Format(crate::format_icons::RECYCLE);
        }
        if zenfile_core::model::is_recycle_item(path) {
            return Self::for_recycle_item(path, ColorIcon::Folder);
        }
        if zenfile_core::model::reader_source(path).is_some() {
            return ColorIcon::Format("ft-doc");
        }
        if archive_source(path).is_some() { return ColorIcon::Format("ft-zip"); }
        // 便携设备虚拟路径含 WPD ID（反斜杠 / 冒号 / 花括号），若落到下面
        // 的 extension 分支会解析出无意义后缀，图标直接回退成默认页。
        if let Some((name, _, _)) = zenfile_core::model::device_source(path) {
            let low = name.to_ascii_lowercase();
            if low.contains("camera") || low.contains("相机") { return ColorIcon::Camera; }
            return ColorIcon::Phone;
        }
        // Real files: prefer a specific icon for the extension. Doing this
        // inside for_path makes every call site (list, grid, properties,
        // breadcrumbs) extension-aware without each caller reimplementing it.
        if let Some(ext) = path.extension().and_then(|s| s.to_str()) {
            if let Some(icon) = Self::for_extension(ext) {
                return icon;
            }
        }
        let name = path.file_name()
            .map(|s| s.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default();
        match name.as_str() {
            "desktop" | "桌面" => ColorIcon::Desktop,
            "downloads" | "下载" => ColorIcon::Downloads,
            "documents" | "文档" => ColorIcon::Document,
            "pictures" | "图片" => ColorIcon::Image,
            "music" | "音乐" => ColorIcon::Audio,
            "videos" | "视频" => ColorIcon::Video,
            "work" | "工作" => ColorIcon::Work,
            "notes" | "笔记" => ColorIcon::Notes,
            "mail" => ColorIcon::Mail,
            "calendar" => ColorIcon::Calendar,
            "code" | "src" | "projects" | "project" => ColorIcon::Code,
            _ => ColorIcon::Folder,
        }
    }
}

/// 纯函数：由删除前的完整路径挑图标。抽出来是为了能脱离 Shell 快照单测，
/// 也避免 UI 每帧重复解析同一条原始路径。
fn recycle_icon_from_original(original: &str, fallback: ColorIcon) -> ColorIcon {
    let src = Path::new(original);
    match src.extension().and_then(|s| s.to_str()) {
        Some(ext) => ColorIcon::for_extension(ext).unwrap_or(fallback),
        None => fallback,
    }
}

const ICON_BUDGET: usize = 1536 * 1024;

pub struct ColorIconCache {
    items: HashMap<(ColorIcon, u32), (TextureHandle, usize, u64)>,
    used: usize,
    clock: u64,
    pub budget: usize,
}

impl Default for ColorIconCache {
    fn default() -> Self {
        Self { items: HashMap::new(), used: 0, clock: 0, budget: ICON_BUDGET }
    }
}

impl ColorIconCache {
    pub fn get(&mut self, ctx: &Context, icon: ColorIcon, px: u32) -> Option<TextureHandle> {
        let px = px.clamp(12, 256);
        let key = (icon, px);
        self.clock += 1;
        if let Some((tex, _, stamp)) = self.items.get_mut(&key) {
            *stamp = self.clock;
            return Some(tex.clone());
        }
        let svg = icon.svg()?;
        let (rgba, w, h) = crate::loader::icon_render(&svg, px)?;
        if rgba.len() < (w as usize) * (h as usize) * 4 { return None; }
        let pixels: Vec<Color32> = rgba.as_chunks::<4>().0.iter()
            .map(|c| Color32::from_rgba_unmultiplied(c[0], c[1], c[2], c[3]))
            .collect();
        let bytes = pixels.len() * 4;
        let image = ColorImage { size: [w as usize, h as usize], pixels };
        while self.used.saturating_add(bytes) > self.budget && !self.items.is_empty() {
            let victim = self.items.iter().min_by_key(|(_, (_, _, s))| *s).map(|(k, _)| *k);
            if let Some(k) = victim {
                if let Some((_, b, _)) = self.items.remove(&k) {
                    self.used = self.used.saturating_sub(b);
                }
            } else { break; }
        }
        let tex = ctx.load_texture(
            format!("fluent-color-{}-{}", icon.key(), px),
            image,
            TextureOptions::LINEAR,
        );
        self.used = self.used.saturating_add(bytes);
        self.items.insert(key, (tex.clone(), bytes, self.clock));
        Some(tex)
    }

    /// Drop every rasterised glyph. Called when an icon resource changes so
    /// a cached texture cannot keep showing the previous artwork.
    pub fn clear(&mut self) {
        self.items.clear();
        self.used = 0;
        self.clock = self.clock.wrapping_add(1);
    }

    pub fn used_bytes(&self) -> usize { self.used }
    pub fn count(&self) -> usize { self.items.len() }
}

#[cfg(test)]
mod tests {
    use super::{recycle_icon_from_original, ColorIcon};
    use zenfile_core::model::FileKind;
    use std::path::PathBuf;

    fn assets_root() -> PathBuf {
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets")
    }

    fn asset_path(icon: ColorIcon) -> PathBuf {
        assets_root().join(icon.asset_dir()).join(format!("{}.svg", icon.key()))
    }

    fn asset_exists(icon: ColorIcon) -> bool { asset_path(icon).exists() }

    /// General shell/navigation glyphs (single vendored Microsoft Fluent UI
    /// colour set) plus the dedicated per-format set (assets/filetypes).
    fn allowed_icons() -> Vec<&'static str> {
        let mut v: Vec<&'static str> = ColorIcon::ALL.iter().map(|(_, k)| *k).collect();
        v.extend(["docfolder", "drive", "folder_back", "folder_front"]);
        v.extend(crate::format_icons::KEYS.iter().copied());
        v
    }

    #[test]
    fn both_icon_directories_contain_only_known_assets() {
        let general = allowed_icons();
        let general_keys: Vec<&'static str> = ColorIcon::ALL.iter().map(|(_, k)| *k).collect();
        let helpers = ["docfolder", "drive", "folder_back", "folder_front"];
        for e in std::fs::read_dir(assets_root().join("fluent-color")).unwrap().flatten() {
            let n = e.file_name().to_string_lossy().into_owned();
            if let Some(stem) = n.strip_suffix(".svg") {
                assert!(general_keys.contains(&stem) || helpers.contains(&stem),
                        "unexpected general icon asset: {n}");
            }
        }
        for e in std::fs::read_dir(assets_root().join("filetypes")).unwrap().flatten() {
            let n = e.file_name().to_string_lossy().into_owned();
            if let Some(stem) = n.strip_suffix(".svg") {
                assert!(crate::format_icons::KEYS.contains(&stem),
                        "unexpected per-format icon asset: {n}");
            }
        }
        assert!(crate::filetype_map::KEYS.iter().all(|k| general.contains(k)));
    }

    #[test]
    fn every_curated_extension_resolves_to_a_shipped_svg() {
        for ext in [
            "doc", "docx", "wps", "xls", "xlsx", "csv", "ods", "ppt", "pptx",
            "odp", "pdf", "rtf", "one", "exe", "msi", "msix", "appx",
            "appxbundle", "cab", "dll", "sys", "ocx", "drv", "vxd", "dl_",
            "dmg", "pkg", "ipa", "app", "deb", "rpm",
            "appimage", "snap", "flatpak", "apk", "aab",
        ] {
            let icon = ColorIcon::for_extension(ext)
                .unwrap_or_else(|| panic!("no icon for {ext}"));
            assert!(allowed_icons().contains(&icon.key()), "{ext} uses an unknown glyph");
            assert!(asset_exists(icon), "missing asset for {ext}: {}", icon.key());
        }
    }

    #[test]
    fn families_use_the_dedicated_per_format_glyphs() {
        let key = |e: &str| ColorIcon::for_extension(e).unwrap().key().to_string();
        assert_eq!(key("doc"), key("docx"));
        assert_eq!(key("docx"), "ft-word");
        assert_eq!(key("xlsx"), "ft-sheet");
        assert_eq!(key("pptx"), "ft-slides");
        assert_eq!(key("exe"), "ft-win");
        assert_eq!(key("dll"), "ft-dll");
        assert_eq!(key("pdf"), "ft-doc");
        assert_eq!(key("msi"), key("exe"));
        assert_eq!(key("deb"), key("rpm"));
        assert_eq!(key("ipa"), key("dmg"));
        assert_eq!(key("apk"), "ft-android");
        // Languages now have their own glyphs.
        assert_eq!(key("rs"), "ft-rs");
        assert_eq!(key("py"), "ft-py");
        assert_eq!(key("json"), "ft-json");
        assert_eq!(key("php"), "ft-php");
        assert_eq!(key("phtml"), "ft-php");
        assert_eq!(key("lua"), "ft-lua");
        assert_eq!(key("swift"), "ft-swift");
        assert_eq!(key("jsx"), "ft-jsx");
        assert_eq!(key("tsx"), "ft-tsx");
        assert_eq!(key("dart"), "ft-dart");
        // The two product rules.
        assert_eq!(key("mp3"), "ft-wav");
        assert_eq!(key("wav"), "ft-wav");
        assert_eq!(key("flac"), "ft-wav");
        assert_eq!(key("zip"), "ft-zip");
        assert_eq!(key("rar"), "ft-zip");
        assert_eq!(key("7z"), "ft-zip");
        // Families the new set does not cover keep their general glyphs.
        assert_eq!(key("png"), "image");
        assert_eq!(key("iso"), "disc");
        assert_eq!(key("txt"), "text");
    }

    #[test]
    fn list_and_folder_peek_agree_on_system_files() {
        use std::path::Path;
        use zenfile_core::model::FileKind;

        let dll = ColorIcon::for_extension("dll").expect(".dll must have an icon");
        assert_eq!(dll.key(), "ft-dll");
        assert!(asset_exists(dll));
        for ext in ["sys", "ocx", "drv", "vxd", "dl_"] {
            assert_eq!(ColorIcon::for_extension(ext), Some(dll),
                       "{ext} must share the system-file glyph");
        }
        let entry = ColorIcon::for_entry(Path::new("C:/Windows/System32/kernel32.dll"),
                                         false, FileKind::App);
        assert_eq!(entry, dll);
        assert_eq!(ColorIcon::for_extension(".DLL"), Some(dll));
    }

    #[test]
    fn unknown_extensions_use_the_category_map_or_none() {
        assert!(asset_exists(ColorIcon::for_extension("vsdx").unwrap()), "vsdx missing asset");
        assert!(ColorIcon::for_extension("zzz_no_such_ext").is_none());
        assert_eq!(ColorIcon::for_extension(".DOCX"),
                   Some(ColorIcon::for_extension("docx").unwrap()));
    }

    #[test]
    fn cloud_provider_roots_use_cloud_glyph_but_remote_dirs_keep_folder() {
        for provider in [
            "pan123",
            "lanzou",
            "lanzou-plus",
            "xunlei",
            "guangya",
            "quark",
            "uc",
            "baidu",
            "139",
            "115",
        ] {
            let root = zenfile_core::model::cloud_provider_root(provider).unwrap();
            assert_eq!(ColorIcon::for_path(&root), ColorIcon::Cloud, "{provider}");
            assert_eq!(
                ColorIcon::for_entry(&root, true, FileKind::Folder),
                ColorIcon::Cloud,
                "{provider} list row"
            );
            let child = zenfile_core::model::cloud_child(&root, "docs").unwrap();
            assert_eq!(
                ColorIcon::for_entry(&child, true, FileKind::Folder),
                ColorIcon::Folder,
                "{provider} remote directory"
            );
        }
    }

    #[test]
    fn recycle_bin_uses_its_own_glyph() {
        let p = zenfile_core::model::recycle_path();
        assert_eq!(ColorIcon::for_path(&p),
                   ColorIcon::Format(crate::format_icons::RECYCLE));
        assert!(asset_exists(ColorIcon::for_path(&p)));
    }

    #[test]
    fn recycle_items_follow_the_per_format_icon_set() {
        assert_eq!(recycle_icon_from_original(r"C:\x\sample.html", ColorIcon::Code),
                   ColorIcon::Format("ft-html"));
        assert_eq!(recycle_icon_from_original(r"C:\x\report.pdf", ColorIcon::Document),
                   ColorIcon::Format("ft-doc"));
        assert_eq!(recycle_icon_from_original(r"C:\x\song.mp3", ColorIcon::Audio),
                   ColorIcon::Format("ft-wav"));
        assert_eq!(recycle_icon_from_original(r"C:\x\pack.rar", ColorIcon::Archive),
                   ColorIcon::Format("ft-zip"));
        assert_eq!(recycle_icon_from_original(r"C:\x\notes.txt", ColorIcon::Text),
                   ColorIcon::Text, "plain text stays on the general glyph");
        assert_eq!(recycle_icon_from_original(r"C:\x\noext", ColorIcon::Folder),
                   ColorIcon::Folder);
    }

    #[test]
    fn recycle_item_paths_are_not_all_the_bin_glyph() {
        let item = PathBuf::from(format!("{}/{}",
            zenfile_core::model::VIRTUAL_RECYCLE, "61"));
        assert_ne!(ColorIcon::for_path(&item),
                   ColorIcon::Format(crate::format_icons::RECYCLE),
                   "an item must not reuse the bin glyph");
        // 快照未就绪时不能崩，也不能错误地套垃圾桶图标。
        assert_eq!(ColorIcon::for_entry(&item, false, FileKind::Text),
                   ColorIcon::Text);
        assert_eq!(ColorIcon::for_entry(&item, true, FileKind::Folder),
                   ColorIcon::Folder);
    }
}
