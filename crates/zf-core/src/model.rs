//! Bounded data model: split tree, tabs, and a directory window.
//!
//! Red line: a tab owns its path/history/scroll/generation, never a full directory
//! snapshot. The directory model holds at most `MAX_ENTRIES` compact metadata rows;
//! rows outside the viewport are never painted.

use percent_encoding::{utf8_percent_encode, percent_decode_str, AsciiSet, CONTROLS};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Segoe MDL2 PUA glyphs needed by the state model (kept local so the core
/// component has no dependency on the shell's theme module).
mod ic {
    pub const FOLDER_FILL: char = '\u{E8D5}';
    pub const SDCARD: char = '\u{E7F1}';
    pub const PHOTO: char = '\u{E91B}';
    pub const VIDEO: char = '\u{E714}';
    pub const AUDIO: char = '\u{E8D6}';
    pub const DOCUMENT: char = '\u{E8A5}';
    pub const PACKAGE: char = '\u{E7B8}';
    pub const PAGE: char = '\u{E7C3}';
    pub const PC1: char = '\u{E977}';
    pub const FOLDER_OPEN: char = '\u{E838}';
    pub const HOME: char = '\u{E80F}';
    pub const STAR: char = '\u{E734}';
    pub const DOWNLOAD: char = '\u{E896}';
    pub const BROWSE_PHOTOS: char = '\u{E7C5}';
    pub const NETWORK: char = '\u{E968}';
}

/// Hard ceiling on rows per directory. Beyond this the enumeration stops and the
/// view is marked truncated, so memory never tracks directory size.
pub const MAX_ENTRIES: usize = 20_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SortKey {
    Name,
    Modified,
    Type,
    Size,
}

/// 文件列表的一列。前四种与 `SortKey` 一一对应、可点击排序；后两种是
/// 从已有元数据直接推导的「更多信息」列，默认隐藏，用户可在列头右键里打开。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ColumnId {
    Name,
    Modified,
    Type,
    Size,
    Extension,
    Location,
}

impl ColumnId {
    pub const ALL: [Self; 6] = [
        Self::Name, Self::Modified, Self::Type,
        Self::Size, Self::Extension, Self::Location,
    ];

    pub fn index(self) -> usize {
        match self {
            Self::Name => 0, Self::Modified => 1, Self::Type => 2,
            Self::Size => 3, Self::Extension => 4, Self::Location => 5,
        }
    }

    pub fn sort_key(self) -> Option<SortKey> {
        match self {
            Self::Name => Some(SortKey::Name),
            Self::Modified => Some(SortKey::Modified),
            Self::Type => Some(SortKey::Type),
            Self::Size => Some(SortKey::Size),
            _ => None,
        }
    }

    /// 名称列永远是身份列，不能隐藏；其余默认打开，额外两列默认关闭。
    pub fn default_visible(self) -> bool {
        !matches!(self, Self::Extension | Self::Location)
    }
}

/// 列表列的顺序、可见性与宽度。定长数组保持 `Copy`，可直接塞进 `UiConfig`。
/// 宽度以 zoom=1 的逻辑像素存储，`Name` 是弹性列（吸收剩余宽度），其宽度
/// 字段用作最小宽度。
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct ColumnConfig {
    pub order: [ColumnId; 6],
    pub visible: [bool; 6],
    /// 每列宽度（逻辑像素）。老 state.json 无此字段，`#[serde(default)]` 迁移。
    #[serde(default = "default_widths")]
    pub widths: [f32; 6],
    /// 名称列是否被用户手动调过宽。false = 弹性吸收剩余；true = 固定宽度，
    /// 剩余转给最后一列。这样拖窄名称列也立即跟手。
    #[serde(default)]
    pub name_fixed: bool,
}

/// 各列默认宽度（zoom=1）。与 ui.rs::column_width 保持一致。
pub fn default_widths() -> [f32; 6] {
    let mut w = [0.0_f32; 6];
    for id in ColumnId::ALL {
        w[id.index()] = match id {
            ColumnId::Name => 140.0,
            ColumnId::Modified => 152.0,
            ColumnId::Type => 132.0,
            ColumnId::Size => 96.0,
            ColumnId::Extension => 88.0,
            ColumnId::Location => 180.0,
        };
    }
    w
}

impl Default for ColumnConfig {
    fn default() -> Self {
        Self {
            order: ColumnId::ALL,
            visible: [
                true, true, true, true, false, false,
            ],
            widths: default_widths(),
            name_fixed: false,
        }
    }
}

pub const COLUMN_MIN_W: f32 = 56.0;
pub const COLUMN_MAX_W: f32 = 520.0;

impl ColumnConfig {
    /// 修复手工编辑 / 老版本 state.json 里重复、缺失、越界的列与宽度。
    pub fn clamped(mut self) -> Self {
        let mut seen = [false; 6];
        for i in 0..6 {
            let idx = self.order[i].index();
            if seen[idx] {
                let free = (0..6).find(|j| !seen[*j]).unwrap_or(i);
                self.order[i] = ColumnId::ALL[free];
                seen[free] = true;
            } else {
                seen[idx] = true;
            }
        }
        self.visible[ColumnId::Name.index()] = true;
        let defaults = default_widths();
        for (i, default) in defaults.iter().enumerate() {
            let w = &mut self.widths[i];
            if !w.is_finite() || *w <= 0.0 { *w = *default; }
            *w = w.clamp(COLUMN_MIN_W, COLUMN_MAX_W);
        }
        self
    }

    /// 设置某列的逻辑宽度，钳到合法区间。名称列一旦被调宽就转为固定宽度。
    pub fn set_width(mut self, id: ColumnId, width: f32) -> Self {
        let i = id.index();
        self.widths[i] = width.clamp(COLUMN_MIN_W, COLUMN_MAX_W);
        if id == ColumnId::Name { self.name_fixed = true; }
        self
    }

    pub fn is_visible(self, id: ColumnId) -> bool { self.visible[id.index()] }

    /// 按当前显示顺序返回可见列；隐藏列仍留在 `order` 里以便再次打开。
    pub fn visible_columns(self) -> Vec<ColumnId> {
        self.order.iter().copied()
            .filter(|id| self.is_visible(*id)).collect()
    }

    /// 拖动提交：把 `order[from]` 移到 `to` 所在槽位。
    pub fn move_column(mut self, from: usize, to: usize) -> Self {
        if from >= 6 || to >= 6 || from == to { return self; }
        let id = self.order[from];
        let mut rest: Vec<ColumnId> = self.order.to_vec();
        rest.remove(from);
        rest.insert(to, id);
        for (slot, id) in self.order.iter_mut().zip(rest) { *slot = id; }
        self
    }

    pub fn toggle_column(mut self, id: ColumnId) -> Self {
        if id == ColumnId::Name { return self; }
        let i = id.index();
        self.visible[i] = !self.visible[i];
        self
    }
}

#[cfg(test)]
mod column_config_tests {
    use super::*;

    #[test]
    fn defaults_have_every_column_once_and_extra_columns_hidden() {
        let c = ColumnConfig::default();
        let mut seen = HashSet::new();
        for id in c.order { assert!(seen.insert(id), "列不能重复"); }
        assert!(c.is_visible(ColumnId::Name));
        assert!(!c.is_visible(ColumnId::Extension));
        assert!(!c.is_visible(ColumnId::Location));
        assert_eq!(c.visible_columns(), vec![
            ColumnId::Name, ColumnId::Modified, ColumnId::Type, ColumnId::Size,
        ]);
    }

    #[test]
    fn clamped_repairs_duplicates_and_keeps_name_visible() {
        let bad = ColumnConfig {
            order: [ColumnId::Name, ColumnId::Name, ColumnId::Type, ColumnId::Size,
                    ColumnId::Extension, ColumnId::Location],
            visible: [false, true, true, true, true, true],
            ..Default::default()
        };
        let c = bad.clamped();
        let mut seen = HashSet::new();
        for id in c.order { assert!(seen.insert(id)); }
        assert_eq!(seen.len(), 6);
        assert!(c.is_visible(ColumnId::Name));
    }

    #[test]
    fn reorder_and_toggle_preserve_the_full_column_set() {
        let c = ColumnConfig::default()
            .move_column(0, 2)
            .toggle_column(ColumnId::Extension);
        assert_eq!(c.order[2], ColumnId::Name);
        assert!(c.is_visible(ColumnId::Extension));
        assert_eq!(c.visible_columns().len(), 5);
        assert_eq!(c.toggle_column(ColumnId::Name), c, "名称列不可隐藏");
    }

    #[test]
    fn column_widths_default_and_clamp_to_legal_range() {
        let c = ColumnConfig::default();
        assert!((c.widths[ColumnId::Modified.index()] - 152.0).abs() < 0.01);
        let c = c.set_width(ColumnId::Modified, 900.0);
        assert!((c.widths[ColumnId::Modified.index()] - COLUMN_MAX_W).abs() < 0.01);
        let c = c.set_width(ColumnId::Modified, -5.0);
        assert!((c.widths[ColumnId::Modified.index()] - COLUMN_MIN_W).abs() < 0.01);
    }

    #[test]
    fn clamping_repairs_broken_widths_from_hand_edited_state() {
        let mut bad = ColumnConfig::default();
        bad.widths[1] = f32::NAN;
        bad.widths[2] = 0.0;
        bad.widths[3] = 9999.0;
        let c = bad.clamped();
        assert!(c.widths.iter().all(|w| w.is_finite() && *w > 0.0));
        assert!(c.widths.iter().all(|w| *w <= COLUMN_MAX_W));
    }
}

/// 与 Windows 资源管理器一致的八种布局。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ViewMode {
    ExtraLarge,
    Large,
    Medium,
    Small,
    List,
    Details,
    Tiles,
    Content,
}

impl ViewMode {
    pub const ALL: [ViewMode; 8] = [
        ViewMode::ExtraLarge, ViewMode::Large, ViewMode::Medium, ViewMode::Small,
        ViewMode::List, ViewMode::Details, ViewMode::Tiles, ViewMode::Content,
    ];

    pub fn label(self) -> &'static str {
        match self {
            ViewMode::ExtraLarge => "超大图标",
            ViewMode::Large => "大图标",
            ViewMode::Medium => "中图标",
            ViewMode::Small => "小图标",
            ViewMode::List => "列表",
            ViewMode::Details => "详细信息",
            ViewMode::Tiles => "平铺",
            ViewMode::Content => "内容",
        }
    }

    /// 网格类（图标平铺成格子）。
    pub fn is_grid(self) -> bool {
        matches!(self, ViewMode::ExtraLarge | ViewMode::Large
                   | ViewMode::Medium | ViewMode::Small | ViewMode::Tiles)
    }
    /// 逐行排布类。
    pub fn is_row(self) -> bool { !self.is_grid() }
    pub fn is_details(self) -> bool { matches!(self, ViewMode::Details) }

    /// 网格单元格宽度（未乘缩放）。
    pub fn cell_w(self) -> f32 {
        match self {
            ViewMode::ExtraLarge => 208.0,
            ViewMode::Large => 148.0,
            ViewMode::Medium => 108.0,
            ViewMode::Small => 88.0,
            ViewMode::Tiles => 168.0,
            _ => 108.0,
        }
    }

    /// 网格图标边长（未乘缩放）。
    pub fn icon_px(self) -> f32 {
        match self {
            ViewMode::ExtraLarge => 128.0,
            ViewMode::Large => 88.0,
            ViewMode::Medium => 56.0,
            ViewMode::Small => 28.0,
            ViewMode::Tiles => 56.0,
            _ => 48.0,
        }
    }

    /// 逐行视图行高（未乘缩放）。
    pub fn row_h(self) -> f32 {
        match self {
            ViewMode::List => 26.0,
            ViewMode::Details => 24.0,
            ViewMode::Content => 44.0,
            _ => 24.0,
        }
    }

    /// 行内图标边长（未乘缩放）。
    pub fn row_icon(self) -> f32 {
        match self {
            ViewMode::List => 18.0,
            ViewMode::Content => 26.0,
            _ => 18.0,
        }
    }

    /// 有列头的布局。
    pub fn has_header(self) -> bool {
        matches!(self, ViewMode::Details | ViewMode::Content)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FileKind {
    Folder,
    Drive,
    Image,
    Video,
    Audio,
    Document,
    Archive,
    Code,
    App,
    Text,
    Other,
}

impl FileKind {
    pub fn label(self) -> &'static str {
        match self {
            FileKind::Folder => "文件夹",
            FileKind::Drive => "磁盘",
            FileKind::Image => "图像文件",
            FileKind::Video => "视频文件",
            FileKind::Audio => "音频文件",
            FileKind::Document => "文档",
            FileKind::Archive => "压缩文件",
            FileKind::Code => "源文件",
            FileKind::App => "应用程序",
            FileKind::Text => "文本文档",
            FileKind::Other => "文件",
        }
    }

    pub fn icon(self) -> char {
        match self {
            FileKind::Folder => ic::FOLDER_FILL,
            FileKind::Drive => ic::SDCARD,
            FileKind::Image => ic::PHOTO,
            FileKind::Video => ic::VIDEO,
            FileKind::Audio => ic::AUDIO,
            FileKind::Document => ic::DOCUMENT,
            FileKind::Archive => ic::PACKAGE,
            FileKind::Code => ic::PAGE,
            FileKind::App => ic::PC1,
            FileKind::Text => ic::PAGE,
            FileKind::Other => ic::PAGE,
        }
    }
}

/// Single source of truth for image-type extensions (103 entries, sorted).
/// Drives both `classify()` here and the thumbnail admission test in
/// `zf-shell`, so adding a format can never make the icon, the preview pane
/// and the thumbnail disagree. Covers common bitmap/web formats, Photoshop
/// and Adobe documents, camera RAW, HDR/exchange formats, JPEG 2000/XR and
/// vector/design formats. Rendering is delegated to the Windows Shell
/// thumbnail provider where available, with the in-process decoder as a
/// fallback for the formats it understands.
pub const IMAGE_EXTENSIONS: &[&str] = &[
    "3fr", "ai", "arw", "avif", "bay", "bmp", "cin", "cr2",
    "cr3", "crw", "dc2", "dcr", "dcs", "dds", "dib", "dng",
    "dpx", "emf", "eps", "epsf", "epsi", "erf", "exr", "fff",
    "fxg", "gif", "gpr", "hdp", "hdr", "heic", "heif", "icns",
    "ico", "icon", "iiq", "j2c", "j2k", "jfif", "jp2", "jpc",
    "jpe", "jpeg", "jpf", "jpg", "jps", "jpx", "jxl", "jxr",
    "k25", "kdc", "mef", "mos", "mpo", "mrw", "nef", "nrw",
    "orf", "pbm", "pct", "pcx", "pdd", "pdp", "pef", "pfm",
    "pgm", "pict", "pjpeg", "png", "pnm", "ppm", "ps", "psb",
    "psd", "psdc", "psdx", "pse", "raf", "raw", "rgb", "rgba",
    "rle", "rw2", "rwl", "rwz", "scx", "sgi", "spi", "spiff",
    "sr2", "srf", "srw", "svg", "svgz", "targa", "tga", "tif",
    "tiff", "wbmp", "wdp", "webp", "wmf", "x3f", "xcf",
];

/// O(log n) membership test on the sorted table above.
pub fn is_image_ext(ext: &str) -> bool {
    IMAGE_EXTENSIONS.binary_search(&ext).is_ok()
}

#[cfg(test)]
mod image_format_tests {
    use super::*;

    #[test]
    fn image_catalogue_has_103_sorted_unique_entries() {
        assert_eq!(IMAGE_EXTENSIONS.len(), 103);
        let mut prev = "";
        for &ext in IMAGE_EXTENSIONS {
            assert!(ext > prev, "catalogue must stay sorted for binary_search: {ext}");
            prev = ext;
        }
    }

    #[test]
    fn professional_formats_are_recognised() {
        for ext in [
            "psd", "psb", "ai", "eps", "dng", "raw", "cr2", "cr3", "nef",
            "arw", "orf", "raf", "x3f", "exr", "hdr", "tga", "pcx", "jp2",
        ] {
            assert!(is_image_ext(ext), "{ext} missing from image catalogue");
        }
        assert!(is_image_ext("jpg"));
        assert!(is_image_ext("png"));
        assert!(!is_image_ext("zip"));
        assert!(!is_image_ext("docx"));
    }
}

pub fn classify(path: &Path, is_dir: bool) -> FileKind {
    if is_dir {
        return FileKind::Folder;
    }
    let ext = path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match ext.as_str() {
        e if is_image_ext(e) => FileKind::Image,
        "mp4" | "mkv" | "avi" | "mov" | "wmv" | "flv" | "webm" | "m4v" | "mpg" => {
            FileKind::Video
        }
        "mp3" | "wav" | "flac" | "aac" | "ogg" | "m4a" | "wma" | "opus" => FileKind::Audio,
        "pdf" | "doc" | "docx" | "xls" | "xlsx" | "ppt" | "pptx" | "odt" | "rtf" => {
            FileKind::Document
        }
        "zip" | "rar" | "7z" | "tar" | "gz" | "bz2" | "xz" | "zst" => FileKind::Archive,
        "rs" | "py" | "js" | "ts" | "tsx" | "jsx" | "c" | "cpp" | "h" | "hpp" | "cs" | "java"
        | "go" | "rb" | "sh" | "html" | "css" | "json" | "toml" | "yaml" | "yml" | "sql" => {
            FileKind::Code
        }
        "exe" | "msi" | "bat" | "cmd" | "ps1" | "com" | "lnk" => FileKind::App,
        "txt" | "md" | "log" | "ini" | "csv" | "xml" | "cfg" | "conf" => FileKind::Text,
        _ => FileKind::Other,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NtfsMarker {
    Compressed,
    Encrypted,
    Sparse,
    Reparse,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SpecialFileFlags {
    pub hidden: bool,
    pub system: bool,
    pub ntfs: [Option<NtfsMarker>; 4],
}

pub fn special_file_flags(name: &str, attributes: u32) -> SpecialFileFlags {
    const HIDDEN: u32 = 0x2;
    const SYSTEM: u32 = 0x4;
    const SPARSE: u32 = 0x200;
    const REPARSE: u32 = 0x400;
    const COMPRESSED: u32 = 0x800;
    const ENCRYPTED: u32 = 0x4000;

    let mut ntfs = [None; 4];
    let mut len = 0;
    for (bit, marker) in [
        (COMPRESSED, NtfsMarker::Compressed),
        (ENCRYPTED, NtfsMarker::Encrypted),
        (SPARSE, NtfsMarker::Sparse),
        (REPARSE, NtfsMarker::Reparse),
    ] {
        if attributes & bit != 0 {
            ntfs[len] = Some(marker);
            len += 1;
        }
    }
    SpecialFileFlags {
        hidden: name.starts_with('.') || attributes & HIDDEN != 0,
        system: attributes & SYSTEM != 0,
        ntfs,
    }
}

#[cfg(windows)]
pub(crate) fn attributes_from_metadata(md: &std::fs::Metadata) -> u32 {
    use std::os::windows::fs::MetadataExt;
    md.file_attributes()
}

#[cfg(not(windows))]
pub(crate) fn attributes_from_metadata(_md: &std::fs::Metadata) -> u32 {
    0
}

#[derive(Clone, Debug)]
pub struct Entry {
    pub name: String,
    pub path: PathBuf,
    pub is_dir: bool,
    pub size: u64,
    pub modified: i64,
    pub kind: FileKind,
    pub attributes: u32,
}

impl Entry {
    pub fn from_dir_entry(de: &std::fs::DirEntry) -> Option<Self> {
        let ft = de.file_type().ok()?;
        let name = de.file_name().to_string_lossy().into_owned();
        let md = de.metadata().ok();
        let attributes = md.as_ref().map(attributes_from_metadata).unwrap_or(0);
        let (size, modified) = md
            .map(|m| {
                let t = m
                    .modified()
                    .ok()
                    .and_then(|x| x.duration_since(UNIX_EPOCH).ok())
                    .map(|d| d.as_secs() as i64)
                    .unwrap_or(0);
                (m.len(), t)
            })
            .unwrap_or((0, 0));
        Some(Self {
            path: de.path(),
            name,
            is_dir: ft.is_dir(),
            size,
            modified,
            kind: classify(de.path().as_path(), ft.is_dir()),
            attributes,
        })
    }
}

pub fn drive_entry(letter: char) -> Entry {
    let path = PathBuf::from(format!("{letter}:\\"));
    Entry {
        name: drive_display_name(&path),
        path,
        is_dir: true,
        size: 0,
        modified: 0,
        kind: FileKind::Drive,
        attributes: 0,
    }
}

/// Bounded refinements applied by the advanced-search popup on top of the
/// plain name filter. All fields are cheap and copyable: the view never keeps
/// a second copy of the directory listing.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub struct SearchOptions {
    /// `None` = any file kind.
    pub kind: Option<FileKind>,
    pub dirs_only: bool,
    /// 0 = unbounded, otherwise KiB.
    pub min_kb: u32,
    pub max_kb: u32,
    pub case_sensitive: bool,
    /// Search sub-directories too (bounded, background worker).
    pub recursive: bool,
}

impl SearchOptions {
    pub fn is_default(self) -> bool { self == Self::default() }
}

/// Bounded recursive search used by the advanced-search "递归搜索" switch.
/// The current directory's own entries are already in the view, so this walks
/// only SUB-directories. Hard caps keep a deep tree from stalling the shell.
pub fn recursive_search(root: &std::path::Path, needle: &str, opt: SearchOptions) -> Vec<Entry> {
    use std::collections::VecDeque;
    const MAX_DIRS: usize = 300;
    const MAX_RESULTS: usize = 4000;
    const MAX_DEPTH: usize = 8;
    if needle.trim().is_empty() { return Vec::new(); }
    let needle_lc = needle.trim().to_ascii_lowercase();
    let mut queue: VecDeque<(std::path::PathBuf, usize)> = VecDeque::new();
    if let Ok(rd) = std::fs::read_dir(root) {
        for de in rd.flatten() {
            if de.file_type().map(|f| f.is_dir()).unwrap_or(false) {
                queue.push_back((de.path(), 1));
            }
        }
    }
    let mut out: Vec<Entry> = Vec::new();
    let mut dirs = 0usize;
    while let Some((dir, depth)) = queue.pop_front() {
        if dirs >= MAX_DIRS || out.len() >= MAX_RESULTS { break; }
        dirs += 1;
        let Ok(rd) = std::fs::read_dir(&dir) else { continue; };
        for de in rd.flatten() {
            let Ok(ft) = de.file_type() else { continue; };
            if ft.is_dir() && depth < MAX_DEPTH { queue.push_back((de.path(), depth + 1)); }
            let Some(e) = Entry::from_dir_entry(&de) else { continue; };
            let name_ok = if opt.case_sensitive {
                e.name.contains(needle.trim())
            } else {
                e.name.to_ascii_lowercase().contains(&needle_lc)
            };
            let kind_ok = opt.kind.is_none_or(|k| e.kind == k);
            let dir_ok = !opt.dirs_only || e.is_dir;
            let min_ok = opt.min_kb == 0 || e.size >= opt.min_kb as u64 * 1024;
            let max_ok = opt.max_kb == 0 || e.size <= opt.max_kb as u64 * 1024;
            if name_ok && kind_ok && dir_ok && min_ok && max_ok {
                out.push(e);
                if out.len() >= MAX_RESULTS { break; }
            }
        }
    }
    out
}

#[derive(Clone, Debug)]
pub struct DirView {
    pub path: PathBuf,
    pub generation: u64,
    pub entries: Vec<Entry>,
    /// Sorted + filtered indices into `entries`. Only these are painted.
    pub visible: Vec<usize>,
    pub filter: String,
    pub search: SearchOptions,
    pub sort: SortKey,
    pub desc: bool,
    pub dirty: bool,
    pub scroll_offset: f32,
    pub selection: HashSet<PathBuf>,
    pub anchor: Option<usize>,
    pub complete: bool,
    pub truncated: bool,
    pub total_seen: usize,
    pub error: Option<String>,
    pub loading_started: std::time::Instant,
    /// Matches found in sub-directories by the recursive search worker. They
    /// are appended to `entries` so the existing `visible` index still works.
    pub recursive_results: Vec<Entry>,
    /// Number of REAL directory entries (before any recursive results).
    pub base_len: usize,
    /// 「在磁盘中显示」的目标：加载完成后选中它并滚动到可见，然后清空。
    /// 跨 `begin_load` 保留，因为枚举是异步的，目标在加载前就要带进来。
    pub reveal: Option<PathBuf>,
    /// 首帧要应用的列表滚动偏移（None = 不干预）。由选中目标算出后消费一次。
    pub reveal_offset: Option<f32>,
    pub restore_selection: Option<PathBuf>,
    pub restore_scroll_offset: Option<f32>,
    pub restore_animation: u64,
}

impl DirView {
    pub fn new(path: PathBuf, sort: SortKey) -> Self {
        Self {
            path,
            generation: 0,
            entries: Vec::new(),
            visible: Vec::new(),
            filter: String::new(),
            search: SearchOptions::default(),
            sort,
            desc: false,
            dirty: true,
            scroll_offset: 0.0,
            selection: HashSet::new(),
            anchor: None,
            complete: false,
            truncated: false,
            total_seen: 0,
            error: None,
            loading_started: std::time::Instant::now(),
            recursive_results: Vec::new(),
            base_len: 0,
            reveal: None,
            reveal_offset: None,
            restore_selection: None,
            restore_scroll_offset: None,
            restore_animation: 0,
        }
    }

    pub fn begin_load(&mut self, generation: u64) {
        self.generation = generation;
        self.entries.clear();
        self.visible.clear();
        self.selection.clear();
        self.anchor = None;
        self.complete = false;
        self.truncated = false;
        self.total_seen = 0;
        self.error = None;
        self.dirty = false;
        self.scroll_offset = 0.0;
        self.loading_started = std::time::Instant::now();
        self.recursive_results.clear();
        self.base_len = 0;
        self.restore_selection = None;
        self.restore_scroll_offset = None;
    }

    pub fn push_batch(&mut self, items: Vec<Entry>) {        for item in items {
            if self.entries.len() >= MAX_ENTRIES {
                self.truncated = true;
                break;
            }
            self.entries.push(item);
        }
        // `entries` may currently end with recursive-search results; they are
        // not part of the real directory listing.
        self.base_len = self.entries.len().saturating_sub(self.recursive_results.len());
        self.total_seen = self.base_len;
        self.dirty = true;
    }

    /// Replace the recursive-search results. Keeps `base_len` stable so the
    /// normal streaming enumeration and the search results never overwrite
    /// each other.
    pub fn set_recursive_results(&mut self, results: Vec<Entry>) {
        self.entries.truncate(self.base_len);
        self.recursive_results = results;
        self.entries.extend(self.recursive_results.iter().cloned());
        self.dirty = true;
    }

    /// Sorts the index vector only (never clones entries), folds folders first.
    pub fn reindex(&mut self) {
        let entries = &self.entries;
        let key = self.sort;
        let desc = self.desc;
        let opt = self.search;
        let needle = self.filter.trim().to_string();
        let needle_lower = needle.to_ascii_lowercase();
        // `name_cmp` used to allocate two lowercase Strings, two Vec<char>
        // and up to two numeric Strings on EVERY comparison. Streaming
        // enumeration marks the view dirty on nearly every frame, so a large
        // folder paid O(n log n) allocations on the UI thread. Build the
        // lowercase char keys once (O(n)) and keep the comparator allocation
        // free; the ordering is byte-for-byte identical.
        let keys: Vec<Vec<char>> = entries.iter()
            .map(|e| e.name.to_ascii_lowercase().chars().collect())
            .collect();
        let mut idx: Vec<usize> = (0..entries.len())
            .filter(|&i| {
                let e = &entries[i];
                let name_ok = needle.is_empty() || if opt.case_sensitive {
                    e.name.contains(&needle)
                } else {
                    e.name.to_ascii_lowercase().contains(&needle_lower)
                };
                let kind_ok = opt.kind.is_none_or(|k| e.kind == k);
                let dir_ok = !opt.dirs_only || e.is_dir;
                let min_ok = opt.min_kb == 0 || e.size >= opt.min_kb as u64 * 1024;
                let max_ok = opt.max_kb == 0 || e.size <= opt.max_kb as u64 * 1024;
                name_ok && kind_ok && dir_ok && min_ok && max_ok
            })
            .collect();
        idx.sort_unstable_by(|&a, &b| {
            let ea = &entries[a];
            let eb = &entries[b];
            let ord = match (ea.is_dir, eb.is_dir) {
                (true, false) => std::cmp::Ordering::Less,
                (false, true) => std::cmp::Ordering::Greater,
                _ => match key {
                    SortKey::Name => name_cmp_prepared(&keys[a], &keys[b], &ea.name, &eb.name),
                    SortKey::Modified => ea.modified.cmp(&eb.modified),
                    SortKey::Type => ea.kind.label().cmp(eb.kind.label()).then_with(|| {
                        name_cmp_prepared(&keys[a], &keys[b], &ea.name, &eb.name)
                    }),
                    SortKey::Size => ea.size.cmp(&eb.size),
                },
            };
            if desc { ord.reverse() } else { ord }
        });
        self.visible = idx;
        self.dirty = false;
    }

    /// 「在磁盘中显示」：若 `reveal` 目标已在当前视图里，选中它并按行号
    /// 算出滚动偏移（`row_h` 与 `per_row` 由调用方给，因为行高/每行格数
    /// 取决于视图模式与缩放）。返回 true 表示已经命中并消费掉目标；
    /// 找不到就保持 `reveal` 不变，等下一批流式条目或下一次加载再试。
    pub fn apply_reveal(&mut self, row_h: f32, per_row: usize) -> bool {
        let Some(target) = self.reveal.clone() else { return false };
        let Some(pos) = self.visible.iter().position(|&ei| {
            self.entries.get(ei).map(|e| e.path == target).unwrap_or(false)
        }) else { return false };
        self.selection.clear();
        self.selection.insert(target);
        self.anchor = Some(pos);
        let per = per_row.max(1);
        self.reveal_offset = Some((pos / per) as f32 * row_h);
        self.reveal = None;
        true
    }

    pub fn apply_restore_selection(&mut self) -> bool {
        let Some(target) = self.restore_selection.clone() else { return false };
        if !self.complete { return false; }
        let Some(pos) = self.visible.iter().position(|&ei| {
            self.entries.get(ei).map(|e| e.path == target).unwrap_or(false)
        }) else {
            self.restore_selection = None;
            return false;
        };
        self.selection.clear();
        self.selection.insert(target);
        self.anchor = Some(pos);
        self.restore_selection = None;
        true
    }

    pub fn restart_restore_animation(&mut self) {
        self.restore_animation = self.restore_animation.wrapping_add(1);
    }

    pub fn take_restore_scroll_offset(&mut self) -> Option<f32> {
        if self.complete { self.restore_scroll_offset.take() } else { None }
    }

    pub fn selected_entries(&self) -> Vec<Entry> {
        self.entries
            .iter()
            .filter(|e| self.selection.contains(&e.path))
            .cloned()
            .collect()
    }
}

/// Natural-ish comparison so "file2" precedes "file10". The caller supplies
/// the precomputed lowercase char keys, so a comparison allocates nothing.
fn name_cmp_prepared(ac: &[char], bc: &[char], a: &str, b: &str) -> std::cmp::Ordering {
    let mut i = 0;
    let mut j = 0;
    while i < ac.len() && j < bc.len() {
        if ac[i].is_ascii_digit() && bc[j].is_ascii_digit() {
            let si = i;
            let sj = j;
            while i < ac.len() && ac[i].is_ascii_digit() { i += 1; }
            while j < bc.len() && bc[j].is_ascii_digit() { j += 1; }
            let na = &ac[si..i];
            let nb = &bc[sj..j];
            match (parse_u128_chars(na), parse_u128_chars(nb)) {
                (Some(x), Some(y)) if x != y => return x.cmp(&y),
                // Equal numbers (e.g. "01" vs "1") or an overflow still fall
                // through to the lexicographic tie-break, exactly as before.
                _ => {
                    let o = na.cmp(nb);
                    if o != std::cmp::Ordering::Equal { return o; }
                }
            }
        } else {
            let o = ac[i].cmp(&bc[j]);
            if o != std::cmp::Ordering::Equal { return o; }
            i += 1;
            j += 1;
        }
    }
    ac.len().cmp(&bc.len()).then_with(|| a.cmp(b))
}

/// Equivalent to `String::parse::<u128>()` for an ASCII digit run, without
/// allocating the intermediate String. `None` covers an empty run, a non-digit
/// and overflow - the same cases that made `parse` return `Err`.
fn parse_u128_chars(s: &[char]) -> Option<u128> {
    if s.is_empty() { return None; }
    let mut n: u128 = 0;
    for &c in s {
        let d = (c as u32).wrapping_sub('0' as u32);
        if d > 9 { return None; }
        n = n.checked_mul(10)?.checked_add(d as u128)?;
    }
    Some(n)
}

#[cfg(test)]
mod name_sort_tests {
    use super::*;

    /// The original comparator, kept verbatim as an oracle for the
    /// allocation-free rewrite. Sorting order must not change with a
    /// performance optimisation.
    fn legacy_name_cmp(a: &str, b: &str) -> std::cmp::Ordering {
        let al = a.to_ascii_lowercase();
        let bl = b.to_ascii_lowercase();
        let ac: Vec<char> = al.chars().collect();
        let bc: Vec<char> = bl.chars().collect();
        let mut i = 0;
        let mut j = 0;
        while i < ac.len() && j < bc.len() {
            if ac[i].is_ascii_digit() && bc[j].is_ascii_digit() {
                let si = i;
                let sj = j;
                while i < ac.len() && ac[i].is_ascii_digit() { i += 1; }
                while j < bc.len() && bc[j].is_ascii_digit() { j += 1; }
                let na: String = ac[si..i].iter().collect();
                let nb: String = bc[sj..j].iter().collect();
                match (na.parse::<u128>(), nb.parse::<u128>()) {
                    (Ok(x), Ok(y)) if x != y => return x.cmp(&y),
                    _ => {
                        let o = na.cmp(&nb);
                        if o != std::cmp::Ordering::Equal { return o; }
                    }
                }
            } else {
                let o = ac[i].cmp(&bc[j]);
                if o != std::cmp::Ordering::Equal { return o; }
                i += 1;
                j += 1;
            }
        }
        ac.len().cmp(&bc.len()).then_with(|| a.cmp(b))
    }

    #[test]
    fn allocation_free_comparator_matches_the_original() {
        let names = [
            "", "1", "01", "001", "2", "10", "file1", "file2", "file10",
            "file02", "File2", "FILE2", "a1b2", "a01b2", "1a", "a1",
            "中文", "中文2", "中文10", "é", "É", "z", "Z",
            "99999999999999999999999999999999999999999",
            "99999999999999999999999999999999999999998",
            "v1.10", "v1.2", "v1.02",
        ];
        for a in names {
            for b in names {
                let ac: Vec<char> = a.to_ascii_lowercase().chars().collect();
                let bc: Vec<char> = b.to_ascii_lowercase().chars().collect();
                assert_eq!(
                    name_cmp_prepared(&ac, &bc, a, b),
                    legacy_name_cmp(a, b),
                    "ordering changed for {a:?} vs {b:?}"
                );
            }
        }
    }

    #[test]
    fn natural_order_and_raw_name_tie_break_are_preserved() {
        let cmp = |a: &str, b: &str| {
            let ac: Vec<char> = a.to_ascii_lowercase().chars().collect();
            let bc: Vec<char> = b.to_ascii_lowercase().chars().collect();
            name_cmp_prepared(&ac, &bc, a, b)
        };
        assert_eq!(cmp("file2", "file10"), std::cmp::Ordering::Less);
        assert_eq!(cmp("v1.2", "v1.10"), std::cmp::Ordering::Less);
        // Equal numeric values fall through to the lexicographic tie-break.
        assert_eq!(cmp("01", "1"), std::cmp::Ordering::Less);
        // Identical lowercase, distinct original casing: the raw name decides.
        assert_eq!(cmp("A", "a"), std::cmp::Ordering::Less);
        assert_eq!(cmp("a", "A"), std::cmp::Ordering::Greater);
    }
}

#[derive(Clone, Debug)]
pub struct Tab {
    pub id: u64,
    pub title: String,
    pub icon: char,
    pub path: PathBuf,
    pub history: Vec<PathBuf>,
    pub hist_pos: usize,
    pub view: DirView,
    pub view_mode: ViewMode,
    pub show_hidden: bool,
    /// 受保护的系统文件（带 SYSTEM 属性）是否显示；与 show_hidden 分开，
    /// 跟资源管理器「隐藏受保护的操作系统文件」一致，默认关闭。
    pub show_system: bool,
}

impl Tab {
    pub fn new(id: u64, path: PathBuf) -> Self {
        let title = folder_name(&path);
        let view = DirView::new(path.clone(), SortKey::Name);
        Self {
            id,
            title,
            icon: ic::FOLDER_OPEN,
            path: path.clone(),
            history: vec![path],
            hist_pos: 0,
            view,
            view_mode: ViewMode::Details,
            show_hidden: false,
            show_system: false,
        }
    }

    pub fn navigate(&mut self, path: PathBuf, generation: u64, remember: bool) {
        self.path = path.clone();
        self.title = folder_name(&path);
        self.icon = if is_virtual(&path) { ic::PC1 } else { ic::FOLDER_OPEN };
        if remember {
            self.history.truncate(self.hist_pos + 1);
            self.history.push(path.clone());
            self.hist_pos = self.history.len() - 1;
            const HISTORY_CAP: usize = 64;
            if self.history.len() > HISTORY_CAP {
                let drop = self.history.len() - HISTORY_CAP;
                self.history.drain(0..drop);
                self.hist_pos = self.hist_pos.saturating_sub(drop);
            }
        }
        self.view.begin_load(generation);
        self.view.path = path;
    }
}

#[derive(Clone, Debug)]
pub struct Pane {
    pub id: u64,
    pub tabs: Vec<Tab>,
    pub active: usize,
}

impl Pane {
    pub fn tab(&self) -> &Tab { &self.tabs[self.active] }
    pub fn tab_mut(&mut self) -> &mut Tab { &mut self.tabs[self.active] }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Axis { Horizontal, Vertical }

/// Binary split tree. Leaves are panes; splits carry a draggable ratio.
#[derive(Clone, Debug)]
pub enum Node {
    Leaf(Pane),
    Split { axis: Axis, ratio: f32, a: Box<Node>, b: Box<Node> },
}

impl Node {
    pub fn leaf_ids(&self, out: &mut Vec<u64>) {
        match self {
            Node::Leaf(p) => out.push(p.id),
            Node::Split { a, b, .. } => { a.leaf_ids(out); b.leaf_ids(out); }
        }
    }

    pub fn pane(&self, id: u64) -> Option<&Pane> {
        match self {
            Node::Leaf(p) if p.id == id => Some(p),
            Node::Leaf(_) => None,
            Node::Split { a, b, .. } => a.pane(id).or_else(|| b.pane(id)),
        }
    }

    pub fn pane_mut(&mut self, id: u64) -> Option<&mut Pane> {
        match self {
            Node::Leaf(p) if p.id == id => Some(p),
            Node::Leaf(_) => None,
            Node::Split { a, b, .. } => match a.pane_mut(id) {
                Some(p) => Some(p),
                None => b.pane_mut(id),
            },
        }
    }

    /// 这棵子树里有没有 `id` 这个窗格。
    pub fn contains_leaf(&self, id: u64) -> bool {
        match self {
            Node::Leaf(p) => p.id == id,
            Node::Split { a, b, .. } => a.contains_leaf(id) || b.contains_leaf(id),
        }
    }

    /// 交换包含 `leaf` 的那层分栏的左右（上下）两半。
    /// 返回是否真的换了——只有一个窗格时什么也不做。
    pub fn swap_children_containing(&mut self, leaf: u64) -> bool {
        match self {
            Node::Leaf(_) => false,
            Node::Split { a, b, .. } => {
                if a.contains_leaf(leaf) || b.contains_leaf(leaf) {
                    std::mem::swap(a, b);
                    true
                } else {
                    a.swap_children_containing(leaf) || b.swap_children_containing(leaf)
                }
            }
        }
    }

    pub fn split_leaf(&mut self, target: u64, axis: Axis, new_pane: Pane) -> bool {
        match self {
            Node::Leaf(p) if p.id == target => {
                let old = std::mem::replace(p, new_pane);
                *self = Node::Split {
                    axis,
                    ratio: 0.5,
                    a: Box::new(Node::Leaf(old)),
                    b: Box::new(Node::Leaf(p.clone())),
                };
                true
            }
            Node::Leaf(_) => false,
            Node::Split { a, b, .. } => {
                a.split_leaf(target, axis, new_pane.clone())
                    || b.split_leaf(target, axis, new_pane)
            }
        }
    }

    /// Collapses a leaf's parent split. Never removes the last leaf.
    pub fn close_leaf(&mut self, target: u64) -> Option<u64> {
        match self {
            Node::Leaf(_) => None,
            Node::Split { a, b, .. } => {
                let a_is = matches!(&**a, Node::Leaf(p) if p.id == target);
                let b_is = matches!(&**b, Node::Leaf(p) if p.id == target);
                if a_is || b_is {
                    let survivor = if a_is { (**b).clone() } else { (**a).clone() };
                    let mut ids = Vec::new();
                    survivor.leaf_ids(&mut ids);
                    *self = survivor;
                    ids.first().copied()
                } else {
                    let r = a.close_leaf(target);
                    if r.is_some() { r } else { b.close_leaf(target) }
                }
            }
        }
    }

    pub fn leaf_count(&self) -> usize {
        let mut v = Vec::new();
        self.leaf_ids(&mut v);
        v.len()
    }
}

// ---------------------------------------------------------------------------
// Actions: UI never mutates the tree directly; it emits intents.
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MenuId {
    TabBar,
    /// Tabs that no longer fit in the strip; the payload is the first hidden index.
    TabOverflow(usize),
    TabContext(u64, usize),
    NewItem,
    Sort,
    View,
    More,
    /// 文件列表列头右键：勾选要显示的列（含默认隐藏的扩展名 / 所在位置）。
    ColumnHeader,
    Context(usize),
    NavPane,
    /// 收藏项右键：复用文件菜单的两行四列快捷格，并在第三行放收藏特有项。
    FavItem,
    Blank,
    /// Cascading submenus, opened by hovering a parent row (Win11 behaviour).
    SubNew,
    SubView,
    SubSort,
    /// 「打开」快捷按钮的悬停子菜单：系统 Shell 里所有「用 xxx 打开」动词。
    ShellOpenWith,
    /// 右键菜单里系统 Shell 其余归类动词的子菜单。
    ShellOther,
    /// Compact four-item context menu for a text input.
    /// Payload: 0 = address bar, 1 = search box, 2 = inline rename box.
    Text(u8),
    /// Breadcrumb chevron / ellipsis dropdown. Payload is the index into
    /// `Draw::crumb_dropdowns`, rebuilt each frame by the address bar.
    Crumbs(u8),
    /// 阅读器纯文本 / 代码页专属右键菜单。
    ReaderText,
    /// 阅读器 Markdown 页专属右键菜单（与纯文本完全分离）。
    ReaderMarkdown,
    /// Markdown 右键菜单的「插入文字」子菜单。
    ReaderInsertText,
    /// Markdown 右键菜单的「插入多媒体」子菜单。
    ReaderInsertMedia,
    /// 纯文本右键菜单的「插入」子菜单。
    ReaderInsertPlain,
    /// 「此电脑」里便携设备（MTP/PTP 手机、相机）磁贴的专属菜单。
    /// 目标路径存在 `PressState::context_path`，格式见 `device_at`。
    PortableDevice,
    /// 回收站虚拟页的条目 / 空白区右键菜单。
    Recycle,
    /// 状态栏键位提示条弹出的「当前可用快捷键」菜单。
    Keys,
}

// ---------------------------------------------------------------------------
// Layout blueprint
//
// The settings > Layout page is a real drag-and-drop editor. Every chrome
// element (bar, pane, button, blank) is a "brick" parked in one of five docks;
// the blueprint is the single source of truth. The legacy booleans below are
// DERIVED from it, so old shortcuts / toggles keep working without a second
// state machine. Fixed-size arrays keep `LayoutConfig: Copy` and bound the
// amount of persisted state regardless of how long the user rearranges parts.
// ---------------------------------------------------------------------------

pub const LAYOUT_DOCK_CAP: usize = 6;
pub const LAYOUT_DOCKS: usize = 5;
/// A bar can hold at most this many user-ordered buttons.
pub const LAYOUT_BAR_BUTTON_CAP: usize = 16;
/// Strips parked INSIDE a pane (region snapping), kept as a flat list so
/// LayoutConfig stays Copy and bounded.
pub const LAYOUT_INNER_CAP: usize = 6;
/// Bumped from 1: bars now own an ordered button list. v1 blueprints keep
/// their dock layout and only receive the stock button sets.
pub const LAYOUT_BLUEPRINT_VERSION: u8 = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum LayoutDock { Top, Bottom, Left, Right, Center }

impl LayoutDock {
    pub const ALL: [LayoutDock; LAYOUT_DOCKS] = [
        LayoutDock::Top, LayoutDock::Bottom, LayoutDock::Left,
        LayoutDock::Right, LayoutDock::Center,
    ];
    pub fn index(self) -> usize {
        match self {
            LayoutDock::Top => 0, LayoutDock::Bottom => 1, LayoutDock::Left => 2,
            LayoutDock::Right => 3, LayoutDock::Center => 4,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            LayoutDock::Top => "顶部栏位", LayoutDock::Bottom => "底部栏位",
            LayoutDock::Left => "左侧窗格", LayoutDock::Right => "右侧窗格",
            LayoutDock::Center => "内容栏位",
        }
    }
}

/// Commands a user-dropped button brick can perform in the real shell.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum LayoutButton {
    NewFolder, Refresh, Back, Forward, Up, Copy, Paste, Delete,
    Sort, View, More, Search, Cut, Rename, Share,
}

impl LayoutButton {
    pub fn label(self) -> &'static str {
        match self {
            LayoutButton::NewFolder => "新建", LayoutButton::Refresh => "刷新",
            LayoutButton::Back => "后退", LayoutButton::Forward => "前进",
            LayoutButton::Up => "上一级", LayoutButton::Copy => "复制",
            LayoutButton::Paste => "粘贴", LayoutButton::Delete => "删除",
            LayoutButton::Sort => "排序", LayoutButton::View => "视图",
            LayoutButton::More => "更多", LayoutButton::Search => "搜索",
            LayoutButton::Cut => "剪切", LayoutButton::Rename => "重命名",
            LayoutButton::Share => "共享",
        }
    }

    /// 点开的是**菜单**而不是立刻执行命令。命令栏要在它右边画一个下拉箭头，
    /// 菜单也必须从按钮正下方展开（不是跟着鼠标）。这一份清单同时决定
    /// 箭头、宽度和展开方向，别再各写一套。
    pub fn opens_menu(self) -> bool {
        matches!(self, LayoutButton::NewFolder | LayoutButton::Sort
                     | LayoutButton::View | LayoutButton::More)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[derive(Default)]
pub enum LayoutKind {
    #[default]
    Empty,
    TitleBar,      // 标题 / 标签栏
    AddressBar,    // 地址栏
    DirectoryBar,  // 目录栏
    CommandBar,    // 文件操作栏
    NavPane,       // 导航窗格
    PreviewPane,   // 预览窗格
    Content,       // 内容区
    StatusBar,     // 状态栏
    BlankBar,      // 空白栏
    Spacer,        // 弹性空白
    Separator,     // 分隔线
    Button(LayoutButton),
}


impl LayoutKind {
    pub fn is_empty(self) -> bool { self == LayoutKind::Empty }
    pub fn is_button(self) -> bool { matches!(self, LayoutKind::Button(_)) }
    pub fn label(self) -> &'static str {
        match self {
            LayoutKind::Empty => "", LayoutKind::TitleBar => "标题栏",
            LayoutKind::AddressBar => "地址栏", LayoutKind::DirectoryBar => "目录栏",
            LayoutKind::CommandBar => "文件操作栏", LayoutKind::NavPane => "导航窗格",
            LayoutKind::PreviewPane => "预览窗格", LayoutKind::Content => "内容区",
            LayoutKind::StatusBar => "状态栏", LayoutKind::BlankBar => "空白栏",
            LayoutKind::Spacer => "弹性空白", LayoutKind::Separator => "分隔线",
            LayoutKind::Button(b) => b.label(),
        }
    }
    /// Dock a brick prefers when added by a plain click in the palette.
    pub fn home(self) -> LayoutDock {
        match self {
            LayoutKind::NavPane | LayoutKind::DirectoryBar => LayoutDock::Left,
            LayoutKind::PreviewPane => LayoutDock::Right,
            LayoutKind::Content => LayoutDock::Center,
            LayoutKind::StatusBar => LayoutDock::Bottom,
            _ => LayoutDock::Top,
        }
    }
    pub fn is_pane(self) -> bool {
        matches!(self, LayoutKind::NavPane | LayoutKind::PreviewPane
                     | LayoutKind::DirectoryBar | LayoutKind::Content)
    }
    /// A "long bar" brick. Only these can own the ordered button chips that
    /// the editor lets the user rearrange inside the bar.
    pub fn is_bar(self) -> bool {
        matches!(self, LayoutKind::TitleBar | LayoutKind::AddressBar
                     | LayoutKind::DirectoryBar | LayoutKind::CommandBar
                     | LayoutKind::StatusBar | LayoutKind::BlankBar)
    }
    /// Stock buttons shown in a freshly created bar. Kept here so the model
    /// owns the default appearance and the shell never hard-codes a second
    /// copy of the button order.
    pub fn default_buttons(self) -> &'static [LayoutButton] {
        use LayoutButton::*;
        match self {
            LayoutKind::AddressBar => &[Back, Forward, Up, Refresh, Search],
            LayoutKind::CommandBar =>
                &[NewFolder, Cut, Copy, Paste, Rename, Share, Delete, Sort, View, More],
            _ => &[],
        }
    }
}

/// A user button parked INSIDE a bar. It has its own stable id so the editor's
/// per-button position animation survives reorders.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LayoutBarButton { pub btn: LayoutButton, pub id: u8 }

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LayoutBlock {
    pub kind: LayoutKind,
    pub id: u8,
    /// Ordered, compact list of buttons inside this bar (only `is_bar()`
    /// bricks use it). `None` slots are always trailing.
    #[serde(default = "LayoutConfig::empty_buttons")]
    pub buttons: [Option<LayoutBarButton>; LAYOUT_BAR_BUTTON_CAP],
    /// True when the user dropped this strip on the seam as a FULL-WIDTH row
    /// (above the side panes). Title / address bars are always full width.
    #[serde(default)]
    pub full: bool,
}

impl Default for LayoutBlock {
    fn default() -> Self {
        LayoutBlock {
            kind: LayoutKind::Empty, id: 0,
            buttons: [None; LAYOUT_BAR_BUTTON_CAP], full: false,
        }
    }
}

impl LayoutBlock {
    /// A row that owns the whole window width, from the left edge to the right
    /// edge. The two stock chrome rows are full width by definition; any other
    /// strip becomes one when the editor snaps it to the full-row seam.
    pub fn full_width(self) -> bool {
        self.full || matches!(self.kind, LayoutKind::TitleBar | LayoutKind::AddressBar)
    }
}

/// A strip anchored to one edge of a pane brick. `edge`: 0 top, 1 right,
/// 2 bottom, 3 left. This is the "region snapping" feature: a bar can live
/// INSIDE the content / navigation / preview pane instead of in an outer dock.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LayoutInner {
    pub pane: u8,
    pub edge: u8,
    pub kind: LayoutKind,
    pub id: u8,
    /// An inner blank / status bar is a real button container too.
    #[serde(default = "LayoutConfig::empty_buttons")]
    pub buttons: [Option<LayoutBarButton>; LAYOUT_BAR_BUTTON_CAP],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LayoutDockState { pub items: [LayoutBlock; LAYOUT_DOCK_CAP] }

impl Default for LayoutDockState {
    fn default() -> Self { LayoutDockState { items: [LayoutBlock::default(); LAYOUT_DOCK_CAP] } }
}

impl LayoutDockState {
    /// Compact, ordered list of real bricks (empties are always trailing).
    pub fn list(&self) -> Vec<LayoutBlock> {
        self.items.iter().copied().filter(|b| !b.kind.is_empty()).collect()
    }
    fn write(&mut self, list: &[LayoutBlock]) {
        self.items = [LayoutBlock::default(); LAYOUT_DOCK_CAP];
        for (i, b) in list.iter().take(LAYOUT_DOCK_CAP).enumerate() { self.items[i] = *b; }
    }
}

fn lb(kind: LayoutKind, id: u8) -> LayoutBlock {
    LayoutBlock { kind, id, buttons: [None; LAYOUT_BAR_BUTTON_CAP], full: false }
}

/// Persistent, user-editable shell layout. It lives in the core model so the
/// settings editor can send the whole configuration through a single Action
/// instead of a bag of loosely coupled primitives.
///
/// Widths mirror `theme::{NAV_W, PREVIEW_W}`; the core component deliberately
/// has no dependency on the shell's theme module.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct LayoutConfig {
    /// false = address row above the file-operation row; true = swapped.
    pub command_first: bool,
    /// false = navigation on the left / preview on the right; true = mirrored.
    pub swap_panes: bool,
    pub show_nav: bool,
    pub show_preview: bool,
    pub show_status: bool,
    pub nav_width: f32,
    pub preview_width: f32,
    /// Drag-and-drop blueprint. Old state files lack this field and receive
    /// the Win11 default blueprint, then `migrate_legacy()` folds in their
    /// legacy toggles.
    #[serde(default = "LayoutConfig::default_blueprint")]
    pub docks: [LayoutDockState; LAYOUT_DOCKS],
    #[serde(default = "LayoutConfig::default_next_id")]
    pub next_id: u8,
    #[serde(default)]
    pub blueprint_version: u8,
    /// Strips parked inside panes (region snapping). Empty for old saves.
    #[serde(default = "LayoutConfig::empty_inners")]
    pub inners: [Option<LayoutInner>; LAYOUT_INNER_CAP],
    /// 拖拽吸附开关。true（默认）= 靠近边缘/空位就磁吸到最近落点；
    /// false = 只在松手点明确落在某砖/条区域时才落，不做就近磁吸、不做
    /// 缝线趋势消歧——完全按用户的精确落点。
    #[serde(default = "LayoutConfig::default_snap")]
    pub snap: bool,
}

impl Default for LayoutConfig {
    fn default() -> Self {
        let mut s = Self {
            command_first: false, swap_panes: false,
            show_nav: true, show_preview: true, show_status: true,
            nav_width: 224.0, preview_width: 288.0,
            docks: Self::default_blueprint(),
            next_id: Self::default_next_id(),
            blueprint_version: LAYOUT_BLUEPRINT_VERSION,
            inners: Self::empty_inners(),
            snap: true,
        };
        s.sync_legacy();
        s
    }
}

impl LayoutConfig {
    fn default_snap() -> bool { true }
}

#[cfg(test)]
mod layout_tests {
    use super::*;

    #[test]
    fn drag_values_are_clamped() {
        let l = LayoutConfig { nav_width: -40.0, preview_width: 9999.0, ..Default::default() };
        let c = l.clamped();
        assert_eq!(c.nav_width, LayoutConfig::NAV_MIN);
        assert_eq!(c.preview_width, LayoutConfig::PREVIEW_MAX);
        assert!(c.show_nav && c.show_preview && c.show_status);
        assert!(!c.command_first && !c.swap_panes);
    }

    #[test]
    fn layout_survives_json_round_trip() {
        let l = LayoutConfig {
            command_first: true, swap_panes: true, show_nav: false,
            show_preview: true, show_status: false,
            nav_width: 301.5, preview_width: 402.5,
            ..Default::default()
        };
        let s = serde_json::to_string(&l).unwrap();
        let back: LayoutConfig = serde_json::from_str(&s).unwrap();
        assert_eq!(l, back);
    }

    #[test]
    fn snap_is_on_by_default_and_survives_round_trip() {
        assert!(LayoutConfig::default().snap, "吸附默认开启");
        let l = LayoutConfig { snap: false, ..Default::default() };
        let s = serde_json::to_string(&l).unwrap();
        let back: LayoutConfig = serde_json::from_str(&s).unwrap();
        assert!(!back.snap);
        // 老 state.json 缺 snap 字段 → serde 默认 true。
        let old = r#"{"command_first":false,"swap_panes":false,"show_nav":true,"show_preview":true,"show_status":true,"nav_width":224.0,"preview_width":288.0}"#;
        let parsed: LayoutConfig = serde_json::from_str(old).unwrap();
        assert!(parsed.snap, "缺字段回退默认开启吸附");
    }

    #[test]
    fn default_blueprint_is_the_win11_shell() {
        let l = LayoutConfig::default();
        let names: Vec<&str> = l.blocks(LayoutDock::Top).iter().map(|b| b.kind.label()).collect();
        assert_eq!(names, vec!["标题栏", "地址栏", "文件操作栏"]);
        assert_eq!(l.blocks(LayoutDock::Left)[0].kind, LayoutKind::NavPane);
        assert_eq!(l.blocks(LayoutDock::Right)[0].kind, LayoutKind::PreviewPane);
        assert_eq!(l.blocks(LayoutDock::Center)[0].kind, LayoutKind::Content);
        assert_eq!(l.blocks(LayoutDock::Bottom)[0].kind, LayoutKind::StatusBar);
        assert!(l.show_nav && l.show_preview && l.show_status);
        assert_eq!(l.block_count(), 7);
    }

    #[test]
    fn dropping_on_occupied_slot_shifts_neighbours() {
        let mut l = LayoutConfig::default();
        let id = l.add(LayoutKind::Button(LayoutButton::Refresh), LayoutDock::Top, 1).unwrap();
        let names: Vec<&str> = l.blocks(LayoutDock::Top).iter().map(|b| b.kind.label()).collect();
        assert_eq!(names, vec!["标题栏", "刷新", "地址栏", "文件操作栏"]);
        assert!(l.move_to(id, LayoutDock::Top, 3));
        let names: Vec<&str> = l.blocks(LayoutDock::Top).iter().map(|b| b.kind.label()).collect();
        assert_eq!(names, vec!["标题栏", "地址栏", "刷新", "文件操作栏"]);
    }

    #[test]
    fn full_dock_refuses_instead_of_jumping_to_another_dock() {
        let mut l = LayoutConfig::default();
        // 清空 Top 再填充到上限，避免默认 blueprint 的 Top 已有积木干扰计数。
        while let Some(b) = l.blocks(LayoutDock::Top).first().copied() { l.remove(b.id); }
        for _ in 0..LAYOUT_DOCK_CAP {
            assert!(l.add(LayoutKind::BlankBar, LayoutDock::Top, 99).is_some());
        }
        assert_eq!(l.blocks(LayoutDock::Top).len(), LAYOUT_DOCK_CAP);
        let before_top: Vec<_> = l.blocks(LayoutDock::Top).iter().map(|b| b.kind).collect();
        let before_count = l.block_count();
        // 满后插入被拒绝：Top 不变，也不会把积木挤到别的 dock（自由停靠）。
        assert!(l.add(LayoutKind::Separator, LayoutDock::Top, 0).is_none());
        assert_eq!(l.blocks(LayoutDock::Top).len(), LAYOUT_DOCK_CAP);
        assert_eq!(l.blocks(LayoutDock::Top).iter().map(|b| b.kind).collect::<Vec<_>>(),
                   before_top);
        assert_eq!(l.block_count(), before_count, "满了不能把别的积木挤走");
    }

    #[test]
    fn removing_a_pane_updates_legacy_toggles() {
        let mut l = LayoutConfig::default();
        let id = l.blocks(LayoutDock::Left)[0].id;
        assert!(l.remove(id));
        assert!(!l.show_nav);
        let sid = l.blocks(LayoutDock::Bottom)[0].id;
        assert!(l.remove(sid));
        assert!(!l.show_status);
    }

    #[test]
    fn reordering_top_rows_swaps_command_first() {
        let mut l = LayoutConfig::default();
        assert!(!l.command_first);
        let id = l.blocks(LayoutDock::Top)[2].id;
        l.move_to(id, LayoutDock::Top, 1);
        l.sync_legacy();
        assert!(l.command_first);
    }

    #[test]
    fn region_snapping_strips_survive_clamp_and_json() {
        let mut l = LayoutConfig::default();
        let content = l.blocks(LayoutDock::Center)[0].id;
        let nav = l.blocks(LayoutDock::Left)[0].id;
        assert!(l.add_inner(content, 0, LayoutKind::CommandBar).is_some());
        assert!(l.add_inner(nav, 2, LayoutKind::BlankBar).is_some());
        assert_eq!(l.inner_strips(content, 0).len(), 1);
        assert_eq!(l.all_inners().len(), 2);
        assert_eq!(l.block_count(), LayoutConfig::default().block_count() + 2);
        let c = l.clamped();
        assert_eq!(c.all_inners().len(), 2);
        let json = serde_json::to_string(&c).unwrap();
        let back: LayoutConfig = serde_json::from_str(&json).unwrap();
        assert_eq!(back.all_inners().len(), 2);
        // Removing the pane takes its anchored strips with it.
        let mut gone = c;
        assert!(gone.remove(content));
        assert!(gone.inner_strips(content, 0).is_empty());
        assert_eq!(gone.all_inners().len(), 1);
    }

    #[test]
    fn inner_strip_can_move_or_be_removed_by_id() {
        let mut l = LayoutConfig::default();
        let content = l.blocks(LayoutDock::Center)[0].id;
        let nav = l.blocks(LayoutDock::Left)[0].id;
        let id = l.add_inner(content, 0, LayoutKind::StatusBar).unwrap();
        assert_eq!(l.find_inner(id).unwrap().pane, content);
        assert!(l.move_inner(id, nav, 3));
        assert_eq!(l.inner_strips(nav, 3).len(), 1);
        assert!(l.inner_strips(content, 0).is_empty());
        assert!(l.remove(id));
        assert!(l.all_inners().is_empty());
    }

    #[test]
    fn migration_honours_legacy_toggles() {
        let mut l = LayoutConfig {
            show_nav: false, show_preview: true, show_status: false,
            command_first: true, swap_panes: true,
            blueprint_version: 0, ..Default::default()
        };
        l.migrate_legacy();
        assert_eq!(l.blueprint_version, LAYOUT_BLUEPRINT_VERSION);
        assert!(!l.has(LayoutKind::NavPane));
        assert!(!l.has(LayoutKind::StatusBar));
        assert!(l.has(LayoutKind::PreviewPane));
        assert!(l.command_first && l.swap_panes);
        assert_eq!(l.find_kind(LayoutKind::PreviewPane).unwrap().0, LayoutDock::Left);
    }

    #[test]
    fn normalise_deduplicates_and_clamps_ids() {
        let mut l = LayoutConfig::default();
        l.docks[LayoutDock::Top.index()].items[3] =
            lb(LayoutKind::Button(LayoutButton::Back), 1); // duplicate id
        l.next_id = 0;
        let c = l.clamped();
        let ids: Vec<u8> = c.blocks(LayoutDock::Top).iter().map(|b| b.id).collect();
        let mut uniq = ids.clone();
        uniq.sort_unstable(); uniq.dedup();
        assert_eq!(ids.len(), uniq.len());
        assert!(c.next_id > *uniq.iter().max().unwrap());
    }

    #[test]
    fn default_bars_have_ordered_buttons() {
        let l = LayoutConfig::default();
        let addr = l.blocks(LayoutDock::Top)[1];
        let cmd = l.blocks(LayoutDock::Top)[2];
        assert_eq!(addr.buttons.iter().flatten().map(|x| x.btn.label()).collect::<Vec<_>>(),
                   vec!["后退", "前进", "上一级", "刷新", "搜索"]);
        assert_eq!(cmd.buttons.iter().flatten().count(), 10);
        assert!(l.bar_buttons(addr.id).iter().map(|x| x.id).all(|id| id > 0));
    }

    #[test]
    fn bar_buttons_can_be_reordered_and_moved_between_bars() {
        let mut l = LayoutConfig::default();
        let (a, c) = (l.blocks(LayoutDock::Top)[1].id, l.blocks(LayoutDock::Top)[2].id);
        let first = l.bar_buttons(a)[0].id;
        assert!(l.move_bar_button(first, a, 3));
        assert_eq!(l.bar_buttons(a)[2].btn, LayoutButton::Back);
        assert!(l.move_bar_button(first, c, 0));
        assert_eq!(l.bar_buttons(c)[0].btn, LayoutButton::Back);
        assert_eq!(l.bar_buttons(a).len(), 4);
        assert_eq!(l.find_bar_button(first).unwrap().0, c);
    }

    #[test]
    fn removing_a_bar_button_keeps_the_rest_in_order() {
        let mut l = LayoutConfig::default();
        let a = l.blocks(LayoutDock::Top)[1].id;
        let mid = l.bar_buttons(a)[1].id;
        assert_eq!(l.remove_bar_button(mid), Some(LayoutButton::Forward));
        assert_eq!(l.bar_buttons(a).iter().map(|x| x.btn.label()).collect::<Vec<_>>(),
                   vec!["后退", "上一级", "刷新", "搜索"]);
    }

    #[test]
    fn v1_blueprint_keeps_docks_and_gets_default_bar_buttons() {
        let mut l = LayoutConfig::default();
        // Simulate a v1 file: no chips, custom dock order, old version.
        for d in LayoutDock::ALL {
            let di = d.index();
            for i in 0..LAYOUT_DOCK_CAP { l.docks[di].items[i].buttons = LayoutConfig::empty_buttons(); }
        }
        l.next_id = 8;
        l.blueprint_version = 1;
        let sep = l.add(LayoutKind::Separator, LayoutDock::Top, 0).unwrap();
        let before_top: Vec<u8> = l.blocks(LayoutDock::Top).iter().map(|b| b.id).collect();
        l.migrate_legacy();
        assert_eq!(l.blueprint_version, LAYOUT_BLUEPRINT_VERSION);
        assert_eq!(l.blocks(LayoutDock::Top).iter().map(|b| b.id).collect::<Vec<_>>(), before_top);
        assert!(l.find_id(sep).is_some());
        let addr = l.find_kind(LayoutKind::AddressBar).unwrap();
        assert_eq!(l.bar_buttons(l.blocks(addr.0)[addr.1].id).len(), 5);
    }

    #[test]
    fn full_row_and_blank_bar_buttons_survive_round_trip() {
        let mut l = LayoutConfig::default();
        // A bar snapped to the seam owns the whole window width.
        let id = l.add_full(LayoutKind::BlankBar, LayoutDock::Top, 2, true).unwrap();
        assert!(l.find_id(id).unwrap().2.full_width());
        // A blank bar is a real button container.
        assert!(l.bar_buttons(id).is_empty());
        assert!(l.insert_bar_button(id, 0, LayoutButton::Refresh).is_some());
        assert_eq!(l.bar_buttons(id).len(), 1);
        let json = serde_json::to_string(&l).unwrap();
        let back: LayoutConfig = serde_json::from_str(&json).unwrap();
        assert!(back.find_id(id).unwrap().2.full_width());
        assert_eq!(back.bar_buttons(id)[0].btn, LayoutButton::Refresh);
        // A pane can never be marked as a full row.
        let pane = l.find_kind(LayoutKind::Content).unwrap();
        let pid = l.blocks(pane.0)[pane.1].id;
        l.set_full(pid, true);
        assert!(!l.clamped().find_id(pid).unwrap().2.full);
    }

    #[test]
    fn inner_blank_bar_is_a_button_container() {
        let mut l = LayoutConfig::default();
        let (dk, idx) = l.find_kind(LayoutKind::Content).unwrap();
        let pane = l.blocks(dk)[idx].id;
        let id = l.add_inner(pane, 0, LayoutKind::BlankBar).unwrap();
        assert!(l.insert_bar_button(id, 0, LayoutButton::Refresh).is_some());
        let btn_id = l.bar_buttons(id)[0].id;
        assert_eq!(l.find_bar_button(btn_id).map(|x| x.0), Some(id));
        let json = serde_json::to_string(&l).unwrap();
        let mut back: LayoutConfig = serde_json::from_str(&json).unwrap();
        assert_eq!(back.bar_buttons(id)[0].btn, LayoutButton::Refresh);
        assert_eq!(back.remove_bar_button(btn_id), Some(LayoutButton::Refresh));
        assert!(back.bar_buttons(id).is_empty());
    }
}

impl LayoutConfig {
    pub const NAV_MIN: f32 = 160.0;
    pub const NAV_MAX: f32 = 360.0;
    pub const PREVIEW_MIN: f32 = 220.0;
    pub const PREVIEW_MAX: f32 = 480.0;

    pub fn default_next_id() -> u8 { 23 }
    pub fn empty_buttons() -> [Option<LayoutBarButton>; LAYOUT_BAR_BUTTON_CAP] {
        [None; LAYOUT_BAR_BUTTON_CAP]
    }

    fn seeded(kind: LayoutKind, id: u8, next: &mut u8) -> LayoutBlock {
        let mut b = lb(kind, id);
        for (i, btn) in kind.default_buttons().iter().enumerate() {
            b.buttons[i] = Some(LayoutBarButton { btn: *btn, id: *next });
            *next = next.wrapping_add(1).max(1);
        }
        b
    }

    /// The stock Win11 arrangement: title / address / command on top, nav on
    /// the left, preview on the right, status at the bottom, content centred.
    /// Address and command bars carry their real buttons as an ordered list.
    pub fn default_blueprint() -> [LayoutDockState; LAYOUT_DOCKS] {
        let mut d = [LayoutDockState::default(); LAYOUT_DOCKS];
        let mut next: u8 = 8;
        d[LayoutDock::Top.index()].items[0] = Self::seeded(LayoutKind::TitleBar, 1, &mut next);
        d[LayoutDock::Top.index()].items[1] = Self::seeded(LayoutKind::AddressBar, 2, &mut next);
        d[LayoutDock::Top.index()].items[2] = Self::seeded(LayoutKind::CommandBar, 3, &mut next);
        d[LayoutDock::Left.index()].items[0] = lb(LayoutKind::NavPane, 4);
        d[LayoutDock::Right.index()].items[0] = lb(LayoutKind::PreviewPane, 5);
        d[LayoutDock::Center.index()].items[0] = lb(LayoutKind::Content, 6);
        d[LayoutDock::Bottom.index()].items[0] = lb(LayoutKind::StatusBar, 7);
        d
    }

    pub fn dock(&self, dock: LayoutDock) -> &LayoutDockState { &self.docks[dock.index()] }
    pub fn blocks(&self, dock: LayoutDock) -> Vec<LayoutBlock> { self.dock(dock).list() }
    pub fn block_count(&self) -> usize {
        LayoutDock::ALL.iter().map(|d| self.blocks(*d).len()).sum::<usize>()
            + self.all_inners().len()
    }
    pub fn has(&self, kind: LayoutKind) -> bool { self.find_kind(kind).is_some() }
    pub fn find_kind(&self, kind: LayoutKind) -> Option<(LayoutDock, usize)> {
        for d in LayoutDock::ALL {
            if let Some(i) = self.blocks(d).iter().position(|b| b.kind == kind) { return Some((d, i)); }
        }
        None
    }
    pub fn find_id(&self, id: u8) -> Option<(LayoutDock, usize, LayoutBlock)> {
        for d in LayoutDock::ALL {
            if let Some(i) = self.blocks(d).iter().position(|b| b.id == id) {
                return Some((d, i, self.blocks(d)[i]));
            }
        }
        None
    }

    // ---- region snapping: strips parked inside a pane --------------------
    pub fn empty_inners() -> [Option<LayoutInner>; LAYOUT_INNER_CAP] {
        [None; LAYOUT_INNER_CAP]
    }

    pub fn inner_strips(&self, pane: u8, edge: u8) -> Vec<LayoutInner> {
        self.inners.iter().flatten().copied()
            .filter(|x| x.pane == pane && x.edge == edge && !x.kind.is_empty())
            .collect()
    }
    pub fn all_inners(&self) -> Vec<LayoutInner> {
        self.inners.iter().flatten().copied().filter(|x| !x.kind.is_empty()).collect()
    }
    pub fn find_inner(&self, id: u8) -> Option<LayoutInner> {
        self.inners.iter().flatten().copied().find(|x| x.id == id)
    }
    /// Park a strip on a pane edge. Full lists make room by dropping the oldest
    /// strip on that same edge, so a drop is never silently ignored.
    pub fn add_inner(&mut self, pane: u8, edge: u8, kind: LayoutKind) -> Option<u8> {
        if kind.is_empty() || self.find_id(pane).is_none() { return None; }
        let id = self.fresh_id();
        let slot = self.inners.iter().position(|x| x.is_none())
            .or_else(|| self.inners.iter().position(|x| x.map(|y| y.pane == pane && y.edge == edge).unwrap_or(false)))
            .unwrap_or(LAYOUT_INNER_CAP - 1);
        self.inners[slot] = Some(LayoutInner {
            pane, edge: edge.min(3), kind, id,
            buttons: Self::empty_buttons(),
        });
        Some(id)
    }
    pub fn remove_inner(&mut self, id: u8) -> bool {
        for slot in self.inners.iter_mut() {
            if slot.map(|x| x.id == id).unwrap_or(false) { *slot = None; return true; }
        }
        false
    }
    pub fn move_inner(&mut self, id: u8, pane: u8, edge: u8) -> bool {
        let Some(x) = self.find_inner(id) else { return false; };
        if self.find_id(pane).is_none() { return false; }
        if let Some(slot) = self.inners.iter_mut().find(|s| s.map(|y| y.id == id).unwrap_or(false)) {
            *slot = Some(LayoutInner {
                pane, edge: edge.min(3), kind: x.kind, id, buttons: x.buttons,
            });
            return true;
        }
        false
    }

    /// Every id currently in use: blocks, buttons inside bars, inner strips.
    fn all_ids(&self) -> Vec<u8> {
        let mut v: Vec<u8> = LayoutDock::ALL.iter()
            .flat_map(|d| self.blocks(*d))
            .flat_map(|b| {
                let mut ids = vec![b.id];
                ids.extend(b.buttons.iter().flatten().map(|x| x.id));
                ids
            }).collect();
        for x in self.all_inners() {
            v.push(x.id);
            v.extend(x.buttons.iter().flatten().map(|b| b.id));
        }
        v.sort_unstable();
        v
    }

    fn fresh_id(&mut self) -> u8 {
        let used = self.all_ids();
        for _ in 0..255 {
            let id = self.next_id.max(1);
            self.next_id = if id == 254 { 1 } else { id + 1 };
            if !used.contains(&id) { return id; }
        }
        1
    }

    fn block_mut(&mut self, id: u8) -> Option<&mut LayoutBlock> {
        let mut at: Option<(usize, usize)> = None;
        'outer: for d in 0..LAYOUT_DOCKS {
            for i in 0..LAYOUT_DOCK_CAP {
                let b = &self.docks[d].items[i];
                if !b.kind.is_empty() && b.id == id { at = Some((d, i)); break 'outer; }
            }
        }
        let (d, i) = at?;
        Some(&mut self.docks[d].items[i])
    }

    /// Ordered chips of one bar, whether it lives in a dock or is parked
    /// inside a pane by region snapping.
    pub fn bar_buttons(&self, bar_id: u8) -> Vec<LayoutBarButton> {
        if let Some((_, _, b)) = self.find_id(bar_id) {
            return b.buttons.iter().flatten().copied().collect();
        }
        self.find_inner(bar_id)
            .map(|x| x.buttons.iter().flatten().copied().collect())
            .unwrap_or_default()
    }

    pub fn find_bar_button(&self, btn_id: u8) -> Option<(u8, usize, LayoutButton)> {
        for d in LayoutDock::ALL {
            for b in self.blocks(d) {
                if let Some(i) = b.buttons.iter()
                    .position(|x| x.map(|y| y.id == btn_id).unwrap_or(false))
                {
                    return Some((b.id, i, b.buttons[i].unwrap().btn));
                }
            }
        }
        for x in self.all_inners() {
            if let Some(i) = x.buttons.iter()
                .position(|b| b.map(|y| y.id == btn_id).unwrap_or(false))
            {
                return Some((x.id, i, x.buttons[i].unwrap().btn));
            }
        }
        None
    }

    fn write_bar_buttons(&mut self, bar_id: u8, list: &[LayoutBarButton]) -> bool {
        if let Some(b) = self.block_mut(bar_id) {
            if !b.kind.is_bar() { return false; }
            b.buttons = Self::empty_buttons();
            for (i, x) in list.iter().take(LAYOUT_BAR_BUTTON_CAP).enumerate() {
                b.buttons[i] = Some(*x);
            }
            return true;
        }
        if let Some(x) = self.inners.iter_mut().flatten().find(|x| x.id == bar_id) {
            if !x.kind.is_bar() { return false; }
            x.buttons = Self::empty_buttons();
            for (i, b) in list.iter().take(LAYOUT_BAR_BUTTON_CAP).enumerate() {
                x.buttons[i] = Some(*b);
            }
            return true;
        }
        false
    }

    /// Insert a button into a bar at gap index. A full bar makes room by
    /// moving its last chip into the emptiest other bar (never silently lost).
    pub fn insert_bar_button(&mut self, bar_id: u8, gap: usize, btn: LayoutButton) -> Option<u8> {
        let id = self.fresh_id();
        self.insert_bar_button_with_id(bar_id, gap, btn, id).then_some(id)
    }

    fn insert_bar_button_with_id(
        &mut self, bar_id: u8, gap: usize, btn: LayoutButton, id: u8,
    ) -> bool {
        let mut list = self.bar_buttons(bar_id);
        if list.len() >= LAYOUT_BAR_BUTTON_CAP {
            if let Some(evicted) = list.pop() {
                let mut best: Option<(u8, usize)> = None;
                for d in LayoutDock::ALL {
                    for b in self.blocks(d) {
                        if !b.kind.is_bar() || b.id == bar_id { continue; }
                        let n = self.bar_buttons(b.id).len();
                        if n >= LAYOUT_BAR_BUTTON_CAP { continue; }
                        if best.is_none_or(|(_, m)| n < m) { best = Some((b.id, n)); }
                    }
                }
                if let Some((other, _)) = best {
                    let mut ol = self.bar_buttons(other);
                    ol.push(evicted);
                    self.write_bar_buttons(other, &ol);
                } else {
                    // No bar has room: park it as a standalone button brick.
                    self.add(LayoutKind::Button(evicted.btn), LayoutDock::Top, usize::MAX);
                }
            }
        }
        let g = gap.min(list.len());
        list.insert(g, LayoutBarButton { btn, id });
        self.write_bar_buttons(bar_id, &list)
    }

    pub fn remove_bar_button(&mut self, btn_id: u8) -> Option<LayoutButton> {
        let (bar_id, _, btn) = self.find_bar_button(btn_id)?;
        let mut list = self.bar_buttons(bar_id);
        let i = list.iter().position(|x| x.id == btn_id)?;
        list.remove(i);
        self.write_bar_buttons(bar_id, &list);
        self.sync_legacy();
        Some(btn)
    }

    /// Reorder a chip inside a bar, or move it into another bar. `gap` is a
    /// GAP index (0..=len) in the destination bar AFTER the source is removed.
    pub fn move_bar_button(&mut self, btn_id: u8, bar_id: u8, gap: usize) -> bool {
        let Some((old_bar, old_idx, btn)) = self.find_bar_button(btn_id) else { return false; };
        {
            let mut l = self.bar_buttons(old_bar);
            l.remove(old_idx);
            self.write_bar_buttons(old_bar, &l);
        }
        let adj = if old_bar == bar_id && old_idx < gap { gap.saturating_sub(1) } else { gap };
        let ok = self.insert_bar_button_with_id(bar_id, adj, btn, btn_id);
        self.sync_legacy();
        ok
    }

    /// v1 blueprints had no per-bar buttons. Give each stock bar its default
    /// chips without touching the user's dock arrangement.
    fn seed_bar_buttons(&mut self) {
        let mut next = self.next_id.max(8);
        let used = self.all_ids();
        for d in LayoutDock::ALL {
            let di = d.index();
            for i in 0..LAYOUT_DOCK_CAP {
                let b = &self.docks[di].items[i];
                if b.kind.is_empty() || !b.kind.is_bar() { continue; }
                if b.buttons.iter().any(|x| x.is_some()) { continue; }
                let defaults = b.kind.default_buttons();
                if defaults.is_empty() { continue; }
                let mut block = self.docks[di].items[i];
                for (k, btn) in defaults.iter().enumerate() {
                    while used.contains(&next) || next == 0 { next = next.wrapping_add(1).max(1); }
                    block.buttons[k] = Some(LayoutBarButton { btn: *btn, id: next });
                    next = next.wrapping_add(1).max(1);
                }
                self.docks[di].items[i] = block;
            }
        }
        self.next_id = next;
    }

    /// Insert at `index`, shifting occupants to the right. When the dock is
    /// full the last brick is re-homed into the emptiest other dock first:
    /// that is the "auto make room" behaviour of the editor.
    fn insert_raw(&mut self, dock: LayoutDock, index: usize, block: LayoutBlock) -> bool {
        let di = dock.index();
        let mut list = self.docks[di].list();
        // 自由停靠：目标 dock 已满时不再把末尾那块「挤到别的 dock」（那会让
        // 用户看到积木莫名跳走）。满了就拒绝这次插入，用户先移除再放。
        if list.len() >= LAYOUT_DOCK_CAP { return false; }
        let i = index.min(list.len());
        list.insert(i, block);
        self.docks[di].write(&list);
        true
    }

    pub fn add(&mut self, kind: LayoutKind, dock: LayoutDock, index: usize) -> Option<u8> {
        if kind.is_empty() { return None; }
        let id = self.fresh_id();
        if !self.insert_raw(dock, index, lb(kind, id)) { return None; }
        self.sync_legacy();
        Some(id)
    }

    /// Add a strip that owns the whole window width (smart full-row snapping).
    pub fn add_full(&mut self, kind: LayoutKind, dock: LayoutDock,
                    index: usize, full: bool) -> Option<u8> {
        let id = self.add(kind, dock, index)?;
        if full { self.set_full(id, true); }
        Some(id)
    }

    /// Change whether one strip spans the full window width.
    pub fn set_full(&mut self, id: u8, full: bool) -> bool {
        let Some(b) = self.block_mut(id) else { return false; };
        if b.full == full { return false; }
        b.full = full;
        true
    }

    /// Move an existing brick. `index` is a GAP index (0..=len), so dropping
    /// on an occupied slot inserts before it instead of overwriting it.
    pub fn move_to(&mut self, id: u8, dock: LayoutDock, index: usize) -> bool {
        let Some((old_dock, old_idx, block)) = self.find_id(id) else { return false; };
        // 目标 dock 已满且不是同一个 dock：拒绝，别把积木弄丢（remove 后插不进）。
        if old_dock != dock && self.blocks(dock).len() >= LAYOUT_DOCK_CAP { return false; }
        if !self.remove(id) { return false; }
        let adj = if old_dock == dock && old_idx < index { index.saturating_sub(1) } else { index };
        if !self.insert_raw(dock, adj, block) {
            // 极少见：同一 dock 重排时不会满；若真失败，把积木放回原处不丢。
            self.insert_raw(old_dock, old_idx, block);
            return false;
        }
        self.sync_legacy();
        true
    }

    pub fn remove(&mut self, id: u8) -> bool {
        for d in LayoutDock::ALL {
            let mut list = self.blocks(d);
            if let Some(i) = list.iter().position(|b| b.id == id) {
                list.remove(i);
                self.docks[d.index()].write(&list);
                // Strips anchored to a removed pane go away with it.
                for slot in self.inners.iter_mut() {
                    if slot.map(|x| x.pane == id).unwrap_or(false) { *slot = None; }
                }
                self.sync_legacy();
                return true;
            }
        }
        if self.remove_inner(id) { self.sync_legacy(); return true; }
        false
    }

    /// Toggles used by the appearance page: add / remove the pane brick rather
    /// than a detached boolean, so the editor and the toggle never disagree.
    pub fn toggle_kind(&mut self, kind: LayoutKind, dock: LayoutDock) {
        if let Some(i) = self.blocks(dock).iter().position(|b| b.kind == kind) {
            let id = self.blocks(dock)[i].id;
            self.remove(id);
        } else {
            self.add(kind, dock, usize::MAX);
        }
    }

    /// Compact every dock, repair ids, clamp widths. Never trusts a dragged or
    /// deserialised value.
    pub fn normalize(&mut self) {
        self.nav_width = self.nav_width.clamp(Self::NAV_MIN, Self::NAV_MAX);
        self.preview_width = self.preview_width.clamp(Self::PREVIEW_MIN, Self::PREVIEW_MAX);
        let mut seen: Vec<u8> = Vec::new();
        for d in LayoutDock::ALL {
            let mut out: Vec<LayoutBlock> = Vec::new();
            for mut b in self.docks[d.index()].list() {
                if b.kind.is_empty() { continue; }
                // Panes and standalone buttons can never own a full-width row.
                if b.full && !b.kind.is_bar() { b.full = false; }
                if b.id == 0 || seen.contains(&b.id) { b.id = 0; }
                if b.id == 0 {
                    for candidate in 1u8..255 {
                        if !seen.contains(&candidate) { b.id = candidate; break; }
                    }
                }
                seen.push(b.id);
                if b.kind.is_bar() {
                    for slot in b.buttons.iter_mut().flatten() {
                        if slot.id == 0 || seen.contains(&slot.id) {
                            for candidate in 1u8..255 {
                                if !seen.contains(&candidate) { slot.id = candidate; break; }
                            }
                        }
                        seen.push(slot.id);
                    }
                }
                out.push(b);
            }
            self.docks[d.index()].write(&out);
        }
        // Inner strips: drop the ones whose pane vanished, repair duplicate ids.
        let mut out: Vec<Option<LayoutInner>> = Vec::new();
        for slot in self.inners.iter() {
            let Some(mut x) = *slot else { continue; };
            if x.kind.is_empty() || x.id == 0 || seen.contains(&x.id)
                || self.find_id(x.pane).is_none() {
                if x.id == 0 || seen.contains(&x.id) {
                    for candidate in 1u8..255 {
                        if !seen.contains(&candidate) { x.id = candidate; break; }
                    }
                }
                if self.find_id(x.pane).is_none() || x.kind.is_empty() { continue; }
            }
            x.edge = x.edge.min(3);
            seen.push(x.id);
            if x.kind.is_bar() {
                for b in x.buttons.iter_mut().flatten() {
                    if b.id == 0 || seen.contains(&b.id) {
                        for candidate in 1u8..255 {
                            if !seen.contains(&candidate) { b.id = candidate; break; }
                        }
                    }
                    seen.push(b.id);
                }
            }
            out.push(Some(x));
        }
        while out.len() < LAYOUT_INNER_CAP { out.push(None); }
        out.truncate(LAYOUT_INNER_CAP);
        self.inners.copy_from_slice(&out);
        let max_id = seen.iter().copied().max().unwrap_or(7);
        if self.next_id <= max_id { self.next_id = max_id.saturating_add(1).max(1); }
        if self.next_id == 255 { self.next_id = 1; }
        self.blueprint_version = LAYOUT_BLUEPRINT_VERSION;
    }

    /// Derive the legacy booleans from the blueprint (never the other way
    /// round, except once during state-file migration).
    pub fn sync_legacy(&mut self) {
        self.show_nav = self.has(LayoutKind::NavPane);
        self.show_preview = self.has(LayoutKind::PreviewPane);
        self.show_status = self.has(LayoutKind::StatusBar);
        let top = self.blocks(LayoutDock::Top);
        if let (Some(a), Some(c)) = (
            top.iter().position(|b| b.kind == LayoutKind::AddressBar),
            top.iter().position(|b| b.kind == LayoutKind::CommandBar),
        ) {
            self.command_first = c < a;
        }
        let nav_dock = self.find_kind(LayoutKind::NavPane).map(|x| x.0);
        let pv_dock = self.find_kind(LayoutKind::PreviewPane).map(|x| x.0);
        self.swap_panes = nav_dock == Some(LayoutDock::Right)
            || pv_dock == Some(LayoutDock::Left);
    }

    /// Old state files only had booleans. Rebuild the stock blueprint, then
    /// fold those booleans into it once.
    pub fn migrate_legacy(&mut self) {
        if self.blueprint_version >= LAYOUT_BLUEPRINT_VERSION { return; }
        if self.blueprint_version == 0 {
            // Pre-blueprint state files only had booleans: rebuild the stock
            // layout once and fold those booleans into it.
            let (nav, pv, status, cmd_first, swap) =
                (self.show_nav, self.show_preview, self.show_status,
                 self.command_first, self.swap_panes);
            self.docks = Self::default_blueprint();
            self.next_id = Self::default_next_id();
            if !nav { self.toggle_kind(LayoutKind::NavPane, LayoutDock::Left); }
            if !pv { self.toggle_kind(LayoutKind::PreviewPane, LayoutDock::Right); }
            if !status { self.toggle_kind(LayoutKind::StatusBar, LayoutDock::Bottom); }
            if cmd_first {
                let id = self.blocks(LayoutDock::Top)[2].id;
                self.move_to(id, LayoutDock::Top, 1);
            }
            if swap {
                let nav_id = self.blocks(LayoutDock::Left).first().map(|b| b.id);
                let pv_id = self.blocks(LayoutDock::Right).first().map(|b| b.id);
                if let Some(id) = nav_id { self.move_to(id, LayoutDock::Right, 0); }
                if let Some(id) = pv_id { self.move_to(id, LayoutDock::Left, 0); }
            }
        } else {
            // v1 -> v2: the dock arrangement is the user's, keep it and just
            // give the stock bars their ordered default buttons.
            self.seed_bar_buttons();
        }
        self.blueprint_version = LAYOUT_BLUEPRINT_VERSION;
        self.normalize();
    }

    /// Never trust a dragged or deserialised value: both panes must stay
    /// usable and the central list must keep a meaningful width.
    pub fn clamped(mut self) -> Self {
        self.normalize();
        self.sync_legacy();
        self
    }
}

/// 文件复制策略。设置页选默认方案，操作窗口可按任务临时切换。
/// 定义在 core 里，让 shell 与 Action 枚举都能引用同一个类型。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[derive(Default)]
pub enum CopyPolicy {
    /// 自动：按历史实测总耗时选最快，运行中吞吐偏低时自动纠正。
    #[default]
    Auto,
    /// 单线程缓冲复制（CopyFileExW），兼容性最好。
    Single,
    /// 单线程无缓冲复制，同卷扇区对齐时实测最快。
    NoBuffer,
    /// 多线程分段复制，N 为线程数。
    Multi(u8),
}


impl CopyPolicy {
    pub fn threads(self) -> usize {
        match self { CopyPolicy::Multi(n) => n as usize, _ => 1 }
    }
    pub fn label(self) -> String {
        match self {
            CopyPolicy::Auto => "自动".into(),
            CopyPolicy::Single => "单线程".into(),
            CopyPolicy::NoBuffer => "无缓冲".into(),
            CopyPolicy::Multi(n) => format!("多线程 ×{n}"),
        }
    }
    /// 操作窗口的循环切换按钮：自动 → 单线程 → 无缓冲 → 多线程 2..上限 → 自动。
    pub fn next(self, limit: usize) -> Self {
        let limit = limit.clamp(1, 16) as u8;
        match self {
            CopyPolicy::Auto => CopyPolicy::Single,
            CopyPolicy::Single => CopyPolicy::NoBuffer,
            CopyPolicy::NoBuffer => CopyPolicy::Multi(2.min(limit)),
            CopyPolicy::Multi(n) if n < limit => CopyPolicy::Multi(n + 1),
            CopyPolicy::Multi(_) => CopyPolicy::Auto,
        }
    }
}

/// AI 能通过对话触发的文件操作。数量刻意很少：每一项都能映射到 ZenFile
/// 界面里已经存在的动作，从而复用同一套进度、回收站与权限处理。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum AiFileOp {
    /// 在指定目录下新建一个文件夹。
    NewFolder { dir: PathBuf, name: String },
    /// 把 `from` 改名成 `to`（同一目录内）。
    Rename { from: PathBuf, to: PathBuf },
    /// 移入回收站（可还原），不是永久删除。
    Trash { paths: Vec<PathBuf> },
    /// 切换当前窗格到某目录。
    Navigate { path: PathBuf },
}

#[derive(Clone, Debug, PartialEq)]
#[allow(clippy::large_enum_variant)] // Action 是既有 UI 动作总线；boxing 会扩散修改。
pub enum Action {
    Navigate { leaf: u64, path: PathBuf },
    Back { leaf: u64 },
    Forward { leaf: u64 },
    Up { leaf: u64 },
    Refresh { leaf: u64 },
    NewTab { leaf: u64, path: Option<PathBuf> },
    /// Spawn a separate OS window (a new ZenFile process) at this path.
    NewWindow { path: Option<PathBuf> },
    DuplicateTab { leaf: u64, index: usize },
    CloseTab { leaf: u64, index: usize },
    CloseOtherTabs { leaf: u64, index: usize },
    /// Close every tab to the right of `index`.
    CloseTabsRight { leaf: u64, index: usize },
    /// Detach one tab into its own window and remove it from the source pane.
    DetachTab { leaf: u64, index: usize },
    /// Re-enumerate a specific tab (not necessarily the active one).
    RefreshTab { leaf: u64, index: usize },
    CopyTabPath { leaf: u64, index: usize },
    /// Drag-reorder: move `from` to slot `to` inside one pane.
    ReorderTab { leaf: u64, from: usize, to: usize },
    /// Cycle the active tab by a signed offset (wraps around).
    ActivateRelative { leaf: u64, delta: i32 },
    ActivateTab { leaf: u64, index: usize },
    FocusLeaf { leaf: u64 },
    Split { leaf: u64, axis: Axis },
    CloseLeaf { leaf: u64 },
    OpenEntry { leaf: u64, path: PathBuf, new_tab: bool },
    OpenExternal { path: PathBuf },
    /// Open an MTP/PTP portable device (phone / camera) through the Windows
    /// Shell namespace. These devices have no drive letter or Win32 path.
    OpenPortableDevice { id: String, name: String, leaf: u64 },
    /// 显式要求在系统资源管理器中打开设备（用户主动选择，非默认行为）。
    OpenPortableExternal { id: String },
    SetSort(SortKey),
    ToggleSortDir,
    /// 列头拖动重排：下标指 `ColumnConfig.order` 的槽位。
    ReorderColumn { from: usize, to: usize },
    /// 拖动列头右缘调整列宽（逻辑像素，zoom=1）。
    ResizeColumn { id: ColumnId, width: f32 },
    /// 列头右键勾选；名称列不可隐藏。
    ToggleColumn(ColumnId),
    /// 列头右键「恢复默认列」：顺序与可见性一起回到出厂值。
    ResetColumns,
    /// 列布局生效范围：0 = 当前目录，1 = 全局。
    SetColumnScope(u8),
    SetViewMode(ViewMode),
    SetZoom(f32),
    SetFilter { leaf: u64, text: String },
    SelectAll { leaf: u64 },
    OpenSelected { leaf: u64 },
    FocusAddress,
    FocusSearch,
    CopyPath { leaf: u64 },
    CopySel { leaf: u64 },
    CutSel { leaf: u64 },
    ShowPropertiesSelected { leaf: u64 },
    Paste { leaf: u64 },
    DeleteSel { leaf: u64 },
    NewFolder { leaf: u64 },
    NewFile { leaf: u64 },
    /// 通用新建：key 见 `newitem::NewSpec::key`（folder / txt / ext:.docx …）。
    NewItem { leaf: u64, key: String },
    /// 把某个新建类型设为「新建」按钮主区的默认动作；`None` = 取消默认
    /// （此时主区新建空白文件）。
    SetDefaultNew { key: Option<String> },
    /// 打开回收站虚拟页。
    OpenRecycleBin { leaf: u64 },
    /// 还原 / 永久删除回收站条目；paths 是 `VIRTUAL_RECYCLE/<n>` 伪路径。
    RecycleRestore { leaf: u64, paths: Vec<PathBuf> },
    RecyclePurge { leaf: u64, paths: Vec<PathBuf> },
    /// 打开「清空回收站」确认弹窗。
    RecycleEmpty { leaf: u64 },
    /// 确认弹窗点「清空回收站」后真正提交任务。
    RecycleEmptyConfirm { leaf: u64 },
    /// 回收站条目「永久删除」确认弹窗点确认后真正提交任务。
    RecyclePurgeConfirm { leaf: u64 },
    /// 粘贴冲突弹窗：目标目录已存在 `n` 个同名项。
    /// 替换 = 覆盖已存在项；保留两者 = 目标自动改名 `X - 副本 (i)`；
    /// 跳过 = 跳过冲突项，其余照常提交。
    PasteReplace { leaf: u64 },
    PasteKeepBoth { leaf: u64 },
    PasteSkip { leaf: u64 },
    /// 关闭通用确认弹窗（取消 / Esc / 点遮罩）。
    CloseConfirm,
    RecycleRefresh { leaf: u64 },
    RenameStart { leaf: u64, path: Option<PathBuf> },
    Rename { leaf: u64, new_name: String },
    ShowMenu { menu: MenuId, pos: (f32, f32) },
    CloseMenu,
    ToggleTheme,
    ToggleNav,
    TogglePreview,
    TogglePcExpand,
    /// 导航窗格「收藏」分区的展开 / 收拢。
    ToggleFavExpand,
    /// 收藏项置顶：把这一项移到收藏区最前。
    PinFavorite(PathBuf),
    /// 收藏项在区内上移 / 下移一位（delta 为 -1 / +1）。
    MoveFavorite { path: PathBuf, delta: i32 },
    /// 对**显式路径**（不是当前选区）执行拷贝 / 剪切 / 删除，供收藏栏、
    /// 导航栏这类「右侧是自己的条目、活动窗格选区无关」的入口使用。
    CopyPaths(Vec<PathBuf>),
    CutPaths(Vec<PathBuf>),
    DeletePaths(Vec<PathBuf>),
    ToggleHidden,
    /// 显示受保护的隐藏文件（带 SYSTEM 属性的条目）。
    ToggleProtected,
    SetAccentWidths { nav: Option<f32>, preview: Option<f32> },
    /// Replace the whole layout from the drag editor (applied every drag frame).
    SetLayout(LayoutConfig),
    ResetLayout,
    /// 布局拖拽吸附总开关（true = 磁吸到最近，false = 精确落点）。
    ToggleLayoutSnap,
    /// Advanced-search refinements; applied to the active tab's DirView.
    SetSearchOptions(SearchOptions),
    ToggleSearchPanel,
    /// 执行一个可重映射命令（状态栏键位菜单点击用）。携带 `Cmd` 的稳定
    /// 下标，菜单与快捷键走同一张 `cmd_action` 表，不会各自漂移。
    RunCmd { cmd: usize },
    /// 设置「接管文件夹打开」的实现路径（0 关闭 / 1 默认动词 / 2 open 动词
    /// / 3 代理监视）。模式 2 由 UI 先弹风险确认，确认后才 emit 这个动作。
    SetFolderOpenMode(u8),
    /// 下拉里选「open 动词」：先弹风险确认卡片，不直接落注册表。
    ShowFolderVerbConfirm,
    /// Startup / background-residency preferences (persisted in state.json).
    ToggleAutostart,
    ToggleSilentStart,
    /// Close-button intent: always hide the window and stay resident.
    RequestClose,
    /// Startup session behaviour: 0=new tab, 1=last location, 2=ask.
    SetStartupMode(u8),
    RestoreSession,
    DismissRestore,
    /// Tray / self-drawn tray menu commands.
    ShowWindow,
    HideWindow,
    ForceQuit,
    OpenSettings,
    SetSettingsSection(usize),
    /// Open the account dialog for a registry provider id (or debug mock).
    OpenCloudLogin { provider: String },
    /// Submit the current cloud dialog; secrets move to a background worker.
    CloudLoginSubmit,
    /// Close the cloud dialog and discard its transient fields.
    CloseCloudLogin,
    /// Open only the provider's static, approved browser login URL.
    OpenCloudBrowser { provider: String },
    /// Request a second confirmation before clearing a cloud account.
    CloudLogout { provider: String },
    /// Confirm the pending cloud logout request and enter the deletion flow.
    CloudLogoutConfirm { provider: String },
    /// Dismiss the pending cloud logout request without changing the account.
    CloudLogoutCancel,
    /// 「新建」菜单底部那一行：打开菜单编辑器（改名 / 重排 / 增删）。
    EditNewMenu,
    /// 关闭菜单编辑器，并把编辑结果写回状态文件。
    CloseNewMenuEditor,
    /// 浏览态直接把「新建」菜单的格子拖着调了顺序：`from`/`to` 都是条目
    /// 下标，UI 只负责预览，提交交给 reducer。
    MoveNewMenuEntry { from: usize, to: usize },
    /// Settings > 背景与材质: menu / window material (Material::as_u8),
    /// custom background path (None = clear) and the dark veil strength.
    SetMenuMaterial(u8),
    SetWindowMaterial(u8),
    SetBackground { path: Option<PathBuf> },
    PickBackground,
    SetBackgroundDim(f32),
    MarqueeSelect { leaf: u64, paths: Vec<PathBuf>, add: bool },
    MoveTo { paths: Vec<PathBuf>, dest: PathBuf },
    CopyTo { paths: Vec<PathBuf>, dest: PathBuf },
    /// Settings > Shortcuts: start / cancel recording a chord for a command.
    CaptureShortcut(Option<usize>),
    /// Empty chord clears the binding.
    AssignShortcut { index: usize, chord: String },
    ResetShortcuts,
    /// Self-drawn Properties / file-operation windows.
    ShowProperties { path: PathBuf },
    CloseProperties,
    /// Route a subsequent Properties action to the window for `path`. Lets
    /// several Properties windows stay open at once without every button
    /// press hitting the same (wrong) dialog.
    FocusProperty { path: PathBuf },
    /// Active tab of the Properties window: 0 常规, 1 共享, 2 安全.
    SetPropertiesTab(u8),
    /// Re-read the background directory / share / ACL snapshot.
    RefreshProperties,
    /// Toggle a switch in the Properties window. Kept as a draft so 取消 discards it.
    SetPropertyDraft { readonly: bool, hidden: bool },
    SetFileAttributes { path: PathBuf, readonly: bool, hidden: bool },
    /// Commit every changed property draft, closing only when every write succeeds.
    CommitProperties {
        path: PathBuf, readonly: bool, hidden: bool,
        write_attributes: bool, icon: Option<(String, i32)>, close: bool,
    },
    /// 个性化: write desktop.ini for a folder and reset it again.
    ApplyFolderIcon { path: PathBuf, file: String, index: i32 },
    ResetFolderIcon { path: PathBuf },
    /// Clear every icon/thumbnail cache and re-read the item (更新缓存).
    RefreshIconCache { path: PathBuf },
    /// Dismiss the rename-failure feedback dialog.
    DismissRenameError,
    /// Context menu: release file locks held by other processes.
    UnlockFile { path: PathBuf },
    /// Properties > 磁盘占用: re-scan the Restart Manager holder list.
    RefreshFileHolders,
    /// Properties > 文件校验: compute MD5 + SHA-1 + SHA-256 in a background
    /// thread, or cancel a job that is still running.
    ComputeFileHashes,
    CancelFileHashes,
    /// Open the modal 文件安全检验 popup for one properties target.
    OpenHashVerify { path: PathBuf },
    CloseHashVerify,
    /// Pick a checksum manifest (or paste a digest) and compare it against
    /// the freshly computed values, then show the verdict in the popup.
    PickVerifyFile,
    HashVerifyManual { value: String },
    HashVerifyPaste,
    /// Self-drawn file browser for 文件安全检验 (replaces the OS Open dialog).
    CloseFilePicker,
    FilePickerNavigate { path: PathBuf },
    FilePickerUp,
    FilePickerSelect { path: PathBuf },
    FilePickerConfirm { path: PathBuf },
    FilePickerToggleFilter,
    FilePickerRefresh,
    /// Properties > 磁盘占用: terminate ONE occupying process.
    TerminateHolder { pid: u32 },
    /// Task Manager page: end one process after in-page confirmation.
    EndProcess { pid: u32 },
    /// Task Manager page: take a fresh process snapshot.
    RefreshProcesses,
    /// Task Manager page: refresh process + hardware + services + startup snapshots.
    RefreshTaskManager,
    /// Task Manager > 服务: start or stop one service.
    ControlService { name: String, start: bool },
    /// Task Manager > 服务: restart one service.
    RestartService { name: String },
    /// Task Manager > 服务: change startup type.
    SetServiceStartType { name: String, start_type: String },
    /// Task Manager > 启动应用: enable or disable one start-up task.
    SetStartup { key: String, scope: String, enabled: bool },
    /// Task Manager > 进程: change scheduling priority.
    SetProcessPriority { pid: u32, priority: String },
    /// Task Manager > 进程: toggle EcoQoS / efficiency mode.
    SetProcessEfficiency { pid: u32, enabled: bool },
    /// Task Manager > 进程: suspend or resume all threads.
    SetProcessSuspended { pid: u32, suspended: bool },
    /// Task Manager > 连接: close one IPv4 TCP connection.
    CloseConnection {
        protocol: String,
        local_addr: String,
        local_port: u16,
        remote_addr: String,
        remote_port: u16,
        state: String,
        pid: u32,
    },
    /// Properties > 磁盘占用 > 压缩: sub-panel and WOF compression controls.
    OpenCompactPanel,
    CloseCompactPanel,
    SetCompactOption {
        fmt: Option<u8>,
        auto: Option<bool>,
        efficient: Option<bool>,
        skip_on: Option<bool>,
        skip: Option<String>,
    },
    CompactRescan,
    CompactStart,
    CompactDecompress,
    CompactStop,
    /// 文件中转站 (nav-pane staging area): add / remove / clear / pin /
    /// toggle the right-hand flyout / open.
    StageAdd { paths: Vec<PathBuf> },
    StageRemove { path: PathBuf },
    StagePin { path: PathBuf },
    StageClear,
    ToggleStagePanel,
    OpenStaged { path: PathBuf },
    /// Failure dialog: release locks, then retry the pending rename.
    UnlockAndRetryRename,
    /// 安全: edit the object's DACL for one trustee.
    SetAccessRight { path: PathBuf, principal: String, right: String, allow: bool },
    RemoveAccessPrincipal { path: PathBuf, principal: String },
    /// 磁盘属性: format the selected drive to a chosen filesystem (NTFS /
    /// FAT32 / exFAT / ReFS). `unit` is the allocation-unit size in bytes
    /// (empty = device default), `quick` toggles /Q, `label` overrides /V.
    /// Carries a confirm flag so the UI can require a second click before
    /// anything touches the disk.
    FormatDrive { path: PathBuf, fs: String, unit: String,
                  quick: bool, label: String, confirm: bool },
    /// 打开独立「格式化」向导窗口。
    OpenFormat { path: PathBuf },
    /// 关闭「格式化」向导窗口。
    CloseFormat,
    /// 修改向导中的一个选项：key = fs / unit / quick / label / confirm。
    SetFormatOption { key: String, value: String },
    /// 磁盘属性: launch Windows 磁盘清理 for the selected drive.
    OpenDiskCleanup { path: PathBuf },
    /// 为磁盘或文件夹打开独立的「空间占用分析」窗口（TreeMap 可视化）。
    OpenSpaceAnalysis { path: PathBuf },
    /// 关闭指定目标的空间分析窗口。
    CloseSpaceAnalysis { path: PathBuf },
    /// 重新扫描（改盘内容后手动刷新）。
    SpaceRescan { path: PathBuf },
    /// 下钻到某个子目录（Treemap 双击 / 排行点击）。
    SpaceFocus { path: PathBuf, focus: PathBuf },
    /// 返回上一级目录（鼠标侧键、Alt+←、工具条）。
    SpaceBack { path: PathBuf },
    /// 沿下钻历史前进。
    SpaceForward { path: PathBuf },
    /// 回到分析目标的根层级。
    SpaceHome { path: PathBuf },
    /// 在资源管理器中定位该节点。
    SpaceReveal { path: PathBuf },
    /// 共享: create/remove an SMB share for this folder.
    CreateShare { path: PathBuf, name: String, remark: String, all_access: bool, max_uses: u32 },
    DeleteShare { path: PathBuf, name: String },
    ToggleOperations,
    CancelOperation { id: u64 },
    PauseOperation { id: u64, paused: bool },
    /// 插件系统：设置 > 插件 中修改某个插件的配置项。
    SetPluginSetting { plugin: String, key: String, value: String },
    /// 打开压缩包内容（宿主把压缩包当作可浏览的虚拟目录）。
    OpenArchive { path: PathBuf },
    /// 解压压缩包到目标目录。
    ExtractArchive { src: PathBuf, dst: PathBuf },
    /// 把若干路径打包为 dst。
    CompressArchive { paths: Vec<PathBuf>, dst: PathBuf, format: String },
    /// 打开设置并直接跳到「插件」页。
    OpenExtensions,
    /// 插件页的「已安装 / 插件市场」子页切换，由地址栏面包屑共用。
    SetPluginSubPage(usize),
    /// 打开 / 关闭某个插件的独立整页设置视图（None 返回列表）。
    SetPluginDetail(Option<String>),
    /// 压缩包虚拟页：逐层浏览 / 展开全部（递归平铺）相互切换。
    ToggleArchiveFlat,
    /// 复制任意文本到剪贴板（设置页的「复制版本号」等）。
    CopyText(String),
    /// 切换「显示系统文件」（控制地址栏目录下拉）。
    ToggleSystem,
    ToggleVisualHidden,
    ToggleVisualSystem,
    ToggleVisualNtfs,
    /// 清空图标 / 缩略图 / 预览缓存。
    ClearCaches,
    /// 切换搜索框的「全盘索引」模式（true=走内存索引，false=当前目录过滤）。
    SetIndexMode(bool),
    /// 立即在后台重建全盘文件名索引。
    RebuildIndex,
    /// 清空内存索引与磁盘快照。
    ClearIndex,
    /// 立即卸载空闲插件描述符。
    UnloadIdlePlugins,
    /// 登录外壳接管开关（`true` = 写入 HKCU Winlogon\Shell，`false` = 还原）。
    ///
    /// 只写当前用户注册表，且必须先备份原值；还原是幂等的。动作本身由
    /// `zf-shell::shellmode::registry` 执行，reducer 只负责调起与提示。
    ShellTakeover(bool),
    /// 调整后台文件操作的最大并发路数。
    SetMaxConcurrency(usize),
    /// 用遮罩层预览某个条目（不真的打开它）。
    OpenPreview(PathBuf),
    /// 关掉预览遮罩。
    ClosePreview,
    /// 绑定预览触发键（`previewkey` 编码；0 = 未设置）。
    SetPreviewKey(u8),
    /// 进入「按下要用的键」捕获状态。
    CapturePreviewKey(bool),
    ToggleHoverPreview,
    SetHoverDelay(u16),
    /// 文件列表第二次单击进入重命名前的判定时长（毫秒）。
    SetRenameClickDelay(u16),
    /// 快速回收站：删除时优先直接写 `$I`/`$R`，跳过逐文件扫描。
    ToggleFastRecycle,
    /// 打开「设置 → 插件 → 已删除文件恢复」详情面板。
    OpenRecovery,
    /// 只读扫描某个本地 NTFS 卷的空闲 MFT 记录（插件后台执行）。
    RecoveryScan { drive: char },
    /// 把一条已删除文件记录恢复到指定目录（插件后台执行）。
    RecoveryRestore { id: String, dest: String },
    /// 菜单背板材质：0 = 系统 DWM 背板，1 = 自研模糊。
    SetMenuBackdrop(u8),
    /// 菜单渲染方式：0 = 整合（主窗口内 Area，默认）；1 = 独立窗口（可画出主窗口）。
    SetMenuWindow(u8),
    /// 设置 > 外观：新建菜单最大高度占屏幕高度的百分比。
    SetMenuMaxHeight(u8),
    ToggleRestoreUpScroll,
    ToggleRestoreUpSelection,
    /// 某套右键菜单的某一项：切换显隐。参数 = (菜单名, 项 key)。
    ToggleMenuItem(String, String),
    /// 某套右键菜单的某一项上移(-1)/下移(+1)。(菜单名, 项 key, delta)。
    MoveMenuItem(String, String, i32),
    /// 某套右键菜单的某一项拖到指定位置。(菜单名, 项 key, 目标下标)。
    MoveMenuItemTo(String, String, usize),
    /// 某套右键菜单恢复默认。(菜单名)。
    ResetMenuItem(String),
    /// 系统文件对话框下方的伴随工具条。
    ToggleDialogBar,
    ToggleDialogBarConfirm,
    /// 系统文件框接管方式：0 不接管 / 1 部分接管 / 2 完全接管。
    SetDialogMode(u8),
    /// 「完全接管 → 注入应用」：加目录、删目录、立即注入。
    AddInjectDir,
    RemoveInjectDir(usize),
    InjectNow,
    /// 设置默认的复制/移动策略，影响之后提交的所有文件操作。
    SetCopyPolicy(CopyPolicy),
    /// 自定义多线程策略的线程数（会被安全上限自动钳制）。
    SetCopyThreads(usize),
    /// 操作窗口临时切换单个任务的策略。
    SetOperationPolicy { id: u64, policy: CopyPolicy },
    /// 在系统文件管理器中打开某个目录。
    RevealFolder(PathBuf),
    /// 收藏 / 取消收藏一个文件或文件夹：导航窗格「收藏」、右键菜单、
    /// 行内星标按钮共用同一个入口。
    ToggleFavorite(PathBuf),
    /// 跳到快捷方式（.lnk / .url）指向的目录：目录就直接进，文件进它的
    /// 所在文件夹。解析失败时什么都不做（菜单/按钮本身会隐藏）。
    JumpToShortcut(PathBuf),
    /// 用 Windows 资源管理器打开：目录直接进入，文件在所在目录中被选中。
    /// 与 `RevealFolder` 的区别是绕开文件关联——`open::that` 对文件会交给
    /// 默认程序，而这里保证落到 explorer.exe。
    OpenInExplorer { path: PathBuf },
    /// 主窗口内的「打开方式」对话框。
    OpenWith { path: PathBuf },
    /// 对当前选中项打开「打开方式」（快捷键入口）。
    OpenWithCurrent { leaf: u64 },
    OpenWithClose,
    OpenWithPick(usize),
    OpenWithToggleAlways,
    OpenWithConfirm,
    OpenWithBrowse,
    /// 打开方式：执行 Shell 右键菜单里应用注册的一个动词。
    /// id 是本模块快照里的原始命令 id，由 shellmenu 换算偏移。
    InvokeShellVerb { ctx: usize, id: u16 },
    /// 系统集成：切换接管位（0..4 资源管理器项，5..9 扩展名分组）。
    ToggleShellBit(u8),
    /// 文件选择接管子开关：写入 pick_agent.json，常驻 agent 热更新。
    TogglePickHotkey,
    TogglePickAutoEnter,
    TogglePickHook,
    /// 图标接管范围：0 关 / 1 仅接管类型 / 2 所有已注册类型。
    SetShellIcons(u8),
    /// 把设置写入 HKCU 并刷新 Explorer。
    ApplyShellIntegration,
    /// 恢复所有原值、删除 ZenFile 创建的键。
    RestoreShellIntegration,
    /// 设置 ·「曲线」页：切换文件操作窗里某条指标曲线的显示。
    /// `series` 是 `opchart::Series` 的下标；越界（历史 / 手工数据）直接忽略，
    /// 不让一个坏数字把整页设置带崩。
    ToggleOpChartSeries { series: u8 },
    /// 设置 ·「曲线」页：把某条曲线的颜色循环到调色板的下一个槽位。
    CycleOpChartColor { series: u8 },
    /// 设置 ·「曲线」页：曲线选择与配色一起恢复默认组合。
    ResetOpChart,
    HideOperationWindow { id: u64 },
    /// 内置文档阅读器：在 ZenFile 内打开、切编码、切源码/渲染、调字号。
    OpenInReader { path: PathBuf },
    /// 在分屏里打开：文件夹开成新窗格；软件内可打开的文件开成阅读器窗格。
    OpenInSplit { leaf: u64, path: PathBuf },
    /// 按统一打开策略打开一个路径（导航栏 / 收藏等没有「窗格」语义的入口）。
    /// 目录走导航，文件走「始终使用此应用 → 阅读器 → 系统关联」。
    OpenViaPolicy { path: PathBuf },
    /// 右键拖到窗格的某条边后松手：在该方向拆出新窗格并打开目标。
    /// `side`: 0 左 / 1 右 / 2 上 / 3 下。
    OpenInSplitSide { leaf: u64, path: PathBuf, side: u8 },
    /// 交换当前分栏的左右（上下）两半。
    SwapPanes { leaf: u64 },
    SetReaderEncoding(String),
    ToggleReaderView,
    SetReaderFont(f32),
    /// 进入 / 退出编辑态；退出前强制落盘。
    SetReaderEdit(bool),
    /// 立即把编辑缓冲写回原文件。
    ReaderSaveNow,
    /// 在读光标处插入文本（右键菜单、补全、图片插入共用）。
    ReaderInsert(String),
    /// 用前后两段文本包裹当前选区；无选区时插入一对并把光标放中间。
    ReaderWrap { before: String, after: String },
    /// 阅读器视图直接切换：0 排版 / 1 源码 / 2 编辑。
    SetReaderView(u8),
    /// 编辑器全选。
    ReaderSelectAll,
    /// 编辑器剪贴板：0 复制 / 1 剪切 / 2 粘贴。
    ReaderClipboard(u8),
    /// 打开 / 关闭「插入本地图片」选择器。
    SetReaderImagePicker(bool),
    /// Office 风格功能区当前标签页（0 开始 / 1 插入 / 2 视图 / 3 文件）。
    SetReaderTab(u8),
    /// 「自动保存」勾选状态，持久化到插件设置。
    SetReaderAutoSave(bool),
    /// 导出为 pdf / html / md / txt。
    ReaderExport(String),
    /// 排版视图点击某块，直接在该块位置进入编辑态。
    StartReaderInline { block: usize, ln: usize, text: String },
    /// 原位编辑期间的草稿变化：实时写回原文件，但不重排块结构。
    ReaderInlineChange(String),
    /// 应用 / 取消原地编辑。
    ApplyReaderInline(String),
    CancelReaderInline,
    /// 插件启用 / 卸载 / 恢复（内置插件也可卸载，随时可恢复）。
    TogglePluginEnabled(String),
    /// 切换 AI 助手面板。由命令栏按钮插件贡献。
    ToggleAiPanel,
    /// AI 输入框的「添加附件」：弹系统多选对话框。
    PickAiAttachments,
    /// 用系统浏览器打开一个链接（AI 提供商的「获取密钥」）。
    OpenUrl(String),
    /// AI 提议的一次文件操作。只走 ZenFile 自己的操作队列（新建目录 /
    /// 重命名 / 移入回收站 / 导航），绝不调用命令行或外部进程。
    RunAiOp(AiFileOp),
    UninstallPlugin(String),
    RestorePlugin(String),
    Quit,
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// Volume identity: the label Windows shows in Explorer ("MyUSB", "备份盘").
// A U 盘 / 移动硬盘 must never be flattened into "本地磁盘".
// ---------------------------------------------------------------------------

/// The shell knows the storage bus (USB HDD vs internal disk) and supplies a
/// richer name. Core keeps a Win32-only fallback so the rlib is self-contained.
static DRIVE_NAME_RESOLVER: OnceLock<fn(&Path) -> String> = OnceLock::new();

pub fn set_drive_name_resolver(f: fn(&Path) -> String) {
    let _ = DRIVE_NAME_RESOLVER.set(f);
}

#[cfg(windows)]
fn drive_root_wide(path: &Path) -> Vec<u16> {
    let letter = path.to_string_lossy().chars().next().unwrap_or('C');
    let root = format!("{}:\\", letter);
    root.encode_utf16().chain(std::iter::once(0)).collect()
}

type VolumeLabelCache = (Instant, HashMap<char, Option<String>>);

/// Cached `GetVolumeInformationW` label. Called every frame from tab titles /
/// breadcrumbs, so a 5 s TTL keeps syscalls off the hot path.
fn label_cache() -> &'static Mutex<VolumeLabelCache> {
    static C: OnceLock<Mutex<VolumeLabelCache>> = OnceLock::new();
    C.get_or_init(|| Mutex::new((Instant::now() - Duration::from_secs(60), HashMap::new())))
}

pub fn invalidate_volume_labels() {
    if let Ok(mut g) = label_cache().lock() {
        g.1.clear();
        g.0 = Instant::now() - Duration::from_secs(60);
    }
}

#[cfg(windows)]
pub fn volume_label(path: &Path) -> Option<String> {
    let letter = path.to_string_lossy().chars().next()?.to_ascii_uppercase();
    if !letter.is_ascii_alphabetic() { return None; }
    let mut g = match label_cache().lock() { Ok(g) => g, Err(_) => return None };
    if g.0.elapsed() < Duration::from_secs(5) {
        if let Some(v) = g.1.get(&letter) { return v.clone(); }
    } else {
        g.1.clear();
        g.0 = Instant::now();
    }
    let root = drive_root_wide(path);
    let mut name = [0u16; 256];
    let mut fs = [0u16; 32];
    let ok = unsafe {
        windows_sys::Win32::Storage::FileSystem::GetVolumeInformationW(
            root.as_ptr(), name.as_mut_ptr(), name.len() as u32,
            std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(),
            fs.as_mut_ptr(), fs.len() as u32,
        )
    };
    let v = if ok == 0 { None } else {
        let n = name.iter().position(|&c| c == 0).unwrap_or(name.len());
        let label = String::from_utf16_lossy(&name[..n]).trim().to_owned();
        if label.is_empty() { None } else { Some(label) }
    };
    g.1.insert(letter, v.clone());
    v
}

#[cfg(not(windows))]
pub fn volume_label(_path: &Path) -> Option<String> { None }

/// Coarse label used only when the shell has not registered its resolver.
#[cfg(windows)]
fn coarse_drive_label(path: &Path) -> &'static str {
    let letter = path.to_string_lossy().chars().next().unwrap_or('C');
    if letter.eq_ignore_ascii_case(&'A') || letter.eq_ignore_ascii_case(&'B') {
        return "软盘驱动器";
    }
    let root = drive_root_wide(path);
    match unsafe { windows_sys::Win32::Storage::FileSystem::GetDriveTypeW(root.as_ptr()) } {
        2 => "可移动磁盘",
        3 => "本地磁盘",
        4 => "网络驱动器",
        5 => "光盘驱动器",
        6 => "RAM 磁盘",
        _ => "磁盘",
    }
}

#[cfg(not(windows))]
fn coarse_drive_label(_path: &Path) -> &'static str { "磁盘" }

/// Pure caption builder, so tests can verify the format without Win32 calls.
pub fn compose_drive_name(base: &str, letter: char) -> String {
    format!("{base} ({letter}:)")
}

/// Explorer-style caption, e.g. `MyUSB (E:)` or `移动硬盘 (F:)`.
/// Always ends with `(<letter>:)` so the drive letter is never lost.
pub fn drive_display_name(path: &Path) -> String {
    if let Some(f) = DRIVE_NAME_RESOLVER.get() { return f(path); }
    let letter = path.to_string_lossy().chars().next().unwrap_or('C');
    let base = volume_label(path)
        .unwrap_or_else(|| coarse_drive_label(path).to_owned());
    compose_drive_name(&base, letter)
}

fn is_root_drive(s: &str) -> bool {
    let c: Vec<char> = s.chars().collect();
    c.len() == 3 && c[0].is_ascii_alphabetic() && c[1] == ':' && (c[2] == '\\' || c[2] == '/')
}

/// True when `path` is exactly a drive root like `D:\` or `C:/`. Used so the
/// Properties dialog can treat a disk as a disk (icon, type label, format /
/// cleanup cards) instead of falling through to the folder branch.
pub fn is_drive_root(path: &Path) -> bool { is_root_drive(&path.to_string_lossy()) }

pub fn folder_name(path: &Path) -> String {
    if is_this_pc(path) { return "此电脑".into(); }
    if is_network(path) { return "网络".into(); }
    if is_settings(path) { return "设置".into(); }
    if is_tasks(path) { return "任务管理器".into(); }
    if is_recycle(path) { return "回收站".into(); }
    if path.as_os_str() == VIRTUAL_CLOUD { return "云盘".into(); }
    if let Some((provider, remote)) = cloud_source(path) {
        return if remote.is_empty() { provider }
               else { remote.rsplit('/').next().unwrap_or(&remote).to_owned() };
    }
    if let Some((src, _)) = archive_source(path) {
        return src.file_name().map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "压缩包".into());
    }
    if let Some((name, _, inner)) = device_source(path) {
        return inner.rsplit('/').next().filter(|s| !s.is_empty())
            .map(|s| s.to_owned()).unwrap_or(name);
    }
    let s = path.to_string_lossy();
    if is_root_drive(&s) { return drive_display_name(path); }
    if s == "/" { return s.into_owned(); }
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| s.into_owned())
}

pub const VIRTUAL_PC: &str = "::{ZENFILE-THIS-PC}";
pub const VIRTUAL_NETWORK: &str = "::{ZENFILE-NETWORK}";
pub const VIRTUAL_SETTINGS: &str = "::{ZENFILE-SETTINGS}";
/// 进程管理器虚拟页（类 Windows 任务管理器）。内容是实时进程快照，
/// 不经过文件系统枚举器。
pub const VIRTUAL_TASKS: &str = "::{ZENFILE-TASKS}";
/// 回收站虚拟页。条目路径形如 `::{ZENFILE-RECYCLE}/<序号>`，序号仅用于
/// 选择态，真正的还原/清除靠后台快照里的 TrashItem::id。
pub const VIRTUAL_RECYCLE: &str = "::{ZENFILE-RECYCLE}";
/// 云盘虚拟页。Provider 根为 `::{ZENFILE-CLOUD}:<provider-id>`，远端目录
/// 路径按 `/` 分层，每一段单独 percent encode。
pub const VIRTUAL_CLOUD: &str = "::{ZENFILE-CLOUD}";
/// 压缩包只读浏览页。格式：`::{ZENFILE-ARCHIVE}:<磁盘路径>|<包内前缀>`，
/// `|` 之后的包内前缀用 `/` 分层，根为 ""。
pub const VIRTUAL_ARCHIVE: &str = "::{ZENFILE-ARCHIVE}";
/// 文档阅读器虚拟页。格式 `::{ZENFILE-READER}:<磁盘文件路径>`。
pub const VIRTUAL_READER: &str = "::{ZENFILE-READER}";
/// 便携设备（MTP/PTP 手机、相机）虚拟页。这些设备没有盘符，只能经 Shell
/// 命名空间按显示名逐层浏览。
/// 格式：`::{ZENFILE-DEVICE}:<设备名>|<WPD 设备 ID>|<设备内路径>`，
/// 设备内路径用 `/` 分层，根为 ""。设备 ID 含 `:`/`\`，故放在中段。
pub const VIRTUAL_DEVICE: &str = "::{ZENFILE-DEVICE}";

pub fn is_this_pc(path: &Path) -> bool { path.as_os_str() == VIRTUAL_PC }
pub fn is_network(path: &Path) -> bool { path.as_os_str() == VIRTUAL_NETWORK }
pub fn is_settings(path: &Path) -> bool { path.as_os_str() == VIRTUAL_SETTINGS }
pub fn is_tasks(path: &Path) -> bool { path.as_os_str() == VIRTUAL_TASKS }
pub fn is_recycle(path: &Path) -> bool { path.as_os_str() == VIRTUAL_RECYCLE }

const CLOUD_SEGMENT_ENCODE: &AsciiSet = &CONTROLS
    .add(b'/')
    .add(b'\\')
    .add(b':')
    .add(b'%')
    .add(b'?')
    .add(b'#')
    .add(b'|');

fn valid_cloud_provider_id(id: &str) -> bool {
    !id.is_empty() && id.bytes().enumerate().all(|(i, b)| {
        b.is_ascii_alphanumeric() || (i > 0 && matches!(b, b'-' | b'_'))
    })
}

fn valid_cloud_segment(segment: &str) -> bool {
    !segment.is_empty()
        && segment != "."
        && segment != ".."
        && !segment.contains(['/', '\\', ':', '|'])
        && !segment.chars().any(|c| c.is_control() || c == '\0')
}

fn decode_cloud_remote(remote: &str) -> Option<String> {
    if remote.is_empty() { return Some(String::new()); }
    let mut segments = Vec::new();
    for encoded in remote.split('/') {
        let decoded = percent_decode_str(encoded).decode_utf8().ok()?;
        if !valid_cloud_segment(&decoded) { return None; }
        segments.push(decoded.into_owned());
    }
    Some(segments.join("/"))
}

pub fn cloud_root() -> PathBuf { PathBuf::from(VIRTUAL_CLOUD) }

pub fn cloud_provider_root(id: &str) -> Option<PathBuf> {
    valid_cloud_provider_id(id)
        .then(|| PathBuf::from(format!("{VIRTUAL_CLOUD}:{id}")))
}

/// Parse a cloud path into its provider id and decoded remote directory path.
pub fn cloud_source(path: &Path) -> Option<(String, String)> {
    let rest = path.to_str()?.strip_prefix(VIRTUAL_CLOUD)?.strip_prefix(':')?;
    let (provider, remote) = rest.split_once('/').unwrap_or((rest, ""));
    if !valid_cloud_provider_id(provider) { return None; }
    Some((provider.to_owned(), decode_cloud_remote(remote)?))
}

/// Append one decoded remote segment to a cloud directory.
pub fn cloud_child(root: &Path, child: &str) -> Option<PathBuf> {
    if !valid_cloud_segment(child) { return None; }
    let (provider, remote) = cloud_source(root)?;
    let next = if remote.is_empty() { child.to_owned() }
               else { format!("{remote}/{child}") };
    cloud_at(&provider, &next)
}

/// Build a canonical cloud path from a provider id and decoded remote path.
pub fn cloud_at(provider: &str, remote: &str) -> Option<PathBuf> {
    if !valid_cloud_provider_id(provider) { return None; }
    if remote.is_empty() {
        return Some(PathBuf::from(format!("{VIRTUAL_CLOUD}:{provider}")));
    }
    let mut encoded = String::new();
    for segment in remote.split('/') {
        if !valid_cloud_segment(segment) { return None; }
        if !encoded.is_empty() { encoded.push('/'); }
        encoded.push_str(&utf8_percent_encode(segment, CLOUD_SEGMENT_ENCODE).to_string());
    }
    Some(PathBuf::from(format!("{VIRTUAL_CLOUD}:{provider}/{encoded}")))
}

pub fn is_cloud(path: &Path) -> bool {
    path.as_os_str() == VIRTUAL_CLOUD || cloud_source(path).is_some()
}

/// 条目伪路径 `::{ZENFILE-RECYCLE}/<n>` 也归属回收站虚拟页。
pub fn recycle_index(path: &Path) -> Option<usize> {
    path.to_string_lossy().strip_prefix(&format!("{VIRTUAL_RECYCLE}/"))
        .and_then(|s| s.parse().ok())
}

pub fn reader_root(src: &Path) -> PathBuf {
    PathBuf::from(format!("{VIRTUAL_READER}:{}", src.to_string_lossy()))
}

/// 解析阅读器虚拟页为磁盘上的真实文件路径。
pub fn reader_source(path: &Path) -> Option<PathBuf> {
    let s = path.to_string_lossy();
    let rest = s.strip_prefix(VIRTUAL_READER)?.strip_prefix(':')?;
    if rest.is_empty() { return None; }
    Some(PathBuf::from(rest))
}

pub fn archive_root(src: &Path) -> PathBuf {
    PathBuf::from(format!("{VIRTUAL_ARCHIVE}:{}|", src.to_string_lossy()))
}

/// 解析虚拟路径为 (磁盘上的压缩包, 包内当前目录)。
pub fn archive_source(path: &Path) -> Option<(PathBuf, String)> {
    let s = path.to_string_lossy();
    let rest = s.strip_prefix(VIRTUAL_ARCHIVE)?.strip_prefix(':')?;
    let (src, inner) = rest.split_once('|').unwrap_or((rest, ""));
    Some((PathBuf::from(src), inner.trim_matches('/').to_owned()))
}

/// 在虚拟根路径后面接一段包内相对路径。
pub fn archive_child(root: &Path, rel: &str) -> PathBuf {
    let (src, inner) = archive_source(root).unwrap_or_else(|| (root.to_path_buf(), String::new()));
    let next = if inner.is_empty() { rel.to_owned() } else { format!("{inner}/{rel}") };
    PathBuf::from(format!("{VIRTUAL_ARCHIVE}:{}|{next}", src.to_string_lossy()))
}

/// 由磁盘压缩包路径 + 包内相对路径直接构造虚拟路径。
pub fn archive_at(src: &Path, rel: &str) -> PathBuf {
    PathBuf::from(format!("{VIRTUAL_ARCHIVE}:{}|{rel}", src.to_string_lossy()))
}

/// 压缩包虚拟目录里的一行。`name` 是显示名（平铺时是相对路径），
/// `rel` 是包内完整相对路径，`is_dir` 决定双击是进入下一层还是解压打开。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ArchiveItem {
    pub name: String,
    pub rel: String,
    pub is_dir: bool,
}

/// 归一化一个条目名；返回 (相对路径, 是否显式目录条目)。
/// 丢弃 `.` 空段与 `..`（防目录穿越），把反斜杠统一成 `/`。
fn archive_norm_name(raw: &str) -> Option<(String, bool)> {
    let s = raw.replace('\\', "/");
    let explicit_dir = s.ends_with('/');
    let parts: Vec<&str> = s.split('/')
        .filter(|p| !p.is_empty() && *p != ".").collect();
    if parts.is_empty() || parts.contains(&"..") { return None; }
    Some((parts.join("/"), explicit_dir))
}

/// 把 `list()` 返回的完整条目表映射成虚拟目录的一层，或平铺的所有层级。
///
/// 压缩包条目经常同时包含显式目录条目（`"目录一/"`）和它下面的文件
/// （`"目录一/文件A.txt"`）。若逐条独立映射，同一个目录会既被当成文件又被
/// 推导成目录，于是界面出现两个完全相同的项，双击前一个还会把它当文件
/// 解压到临时目录 —— 表现为「点不进去」。这里先从整张表建立全局目录集合，
/// 再按 `rel` 去重（目录优先），因此任意后端返回的条目形态都只会得到一行。
pub fn archive_view(names: &[String], inner: &str, flat: bool,
                    limit: usize) -> Vec<ArchiveItem> {
    let mut dirs: HashSet<String> = HashSet::new();
    let mut files: HashSet<String> = HashSet::new();
    for raw in names {
        let Some((rel, explicit)) = archive_norm_name(raw) else { continue };
        let segs: Vec<&str> = rel.split('/').collect();
        // 每个祖先层级都是目录，深层目录因此天然可逐层进入。
        for i in 1..segs.len() { dirs.insert(segs[..i].join("/")); }
        if explicit { dirs.insert(rel.clone()); } else { files.insert(rel); }
    }
    // 同一个名字既被显式声明为目录、又被别处当文件列出时，目录优先。
    for d in &dirs { files.remove(d); }

    let cur = archive_norm_name(inner).map(|x| x.0)
        .filter(|_| !inner.ends_with('/')).unwrap_or_else(|| {
            inner.replace('\\', "/").trim_matches('/').to_owned()
        });
    let prefix = if cur.is_empty() { String::new() } else { format!("{cur}/") };

    let mut out: Vec<ArchiveItem> = Vec::new();
    if flat {
        // 递归预览：包内所有目录与文件一次性列出，显示完整相对路径。
        for rel in dirs.iter().chain(files.iter()) {
            let Some(tail) = rel.strip_prefix(&prefix) else { continue };
            if tail.is_empty() { continue; }
            out.push(ArchiveItem {
                name: tail.to_owned(),
                rel: rel.clone(),
                is_dir: dirs.contains(rel),
            });
        }
    } else {
        // 逐层浏览：只取当前前缀的直接子项，同名只保留一行。
        let mut seen: std::collections::HashMap<String, bool> =
            std::collections::HashMap::new();
        for rel in dirs.iter().chain(files.iter()) {
            let Some(tail) = rel.strip_prefix(&prefix) else { continue };
            let seg = tail.split('/').next().unwrap_or("");
            if seg.is_empty() { continue; }
            let full = format!("{prefix}{seg}");
            let is_dir = dirs.contains(&full);
            let slot = seen.entry(full.clone()).or_insert(is_dir);
            *slot = *slot || is_dir;
        }
        for (full, is_dir) in seen {
            let name = full.strip_prefix(&prefix).unwrap_or(&full).to_owned();
            out.push(ArchiveItem { name, rel: full, is_dir });
        }
    }
    out.sort_unstable_by(|a, b| {
        b.is_dir.cmp(&a.is_dir).then_with(|| a.name.cmp(&b.name))
    });
    out.truncate(limit.max(1));
    out
}

/// 由设备名 / WPD ID / 设备内路径构造便携设备虚拟页路径。
/// 名称里的 `|` 会破坏分段解析，统一替换为全角竖线（仅影响显示）。
pub fn device_at(name: &str, id: &str, inner: &str) -> PathBuf {
    let safe_name = name.replace('|', "｜");
    let safe_inner = inner.trim_matches('/').replace('|', "｜");
    PathBuf::from(format!("{VIRTUAL_DEVICE}:{safe_name}|{id}|{safe_inner}"))
}

/// 解析便携设备虚拟页为 (显示名, WPD 设备 ID, 设备内当前目录)。
pub fn device_source(path: &Path) -> Option<(String, String, String)> {
    let s = path.to_string_lossy();
    let rest = s.strip_prefix(VIRTUAL_DEVICE)?.strip_prefix(':')?;
    let mut parts = rest.splitn(3, '|');
    let name = parts.next()?.to_owned();
    let id = parts.next()?.to_owned();
    let inner = parts.next().unwrap_or("").trim_matches('/').to_owned();
    if id.is_empty() { return None; }
    Some((name, id, inner))
}

/// 在当前设备目录下进入一个子目录。
pub fn device_child(root: &Path, child: &str) -> PathBuf {
    let (name, id, inner) = device_source(root)
        .unwrap_or_else(|| (root.to_string_lossy().into_owned(), String::new(), String::new()));
    // 设备内路径用 `/` 分层，条目名里的 `/` 会伪造出额外层级。
    let safe_child = child.replace(['/', '|'], "／");
    let next = if inner.is_empty() { safe_child }
               else { format!("{inner}/{safe_child}") };
    device_at(&name, &id, &next)
}

/// 回收站条目的伪路径（页根 + `/<hex id>`）同样是虚拟项。
pub fn is_recycle_item(path: &Path) -> bool {
    path.to_string_lossy().starts_with(&format!("{VIRTUAL_RECYCLE}/"))
}

pub fn is_virtual(path: &Path) -> bool {
    is_this_pc(path) || is_network(path) || is_settings(path) || is_tasks(path)
        || is_recycle(path) || is_recycle_item(path)
        || archive_source(path).is_some() || reader_source(path).is_some()
        || device_source(path).is_some() || is_cloud(path)
}

pub fn this_pc_path() -> PathBuf { PathBuf::from(VIRTUAL_PC) }
pub fn network_path() -> PathBuf { PathBuf::from(VIRTUAL_NETWORK) }
pub fn settings_path() -> PathBuf { PathBuf::from(VIRTUAL_SETTINGS) }
pub fn tasks_path() -> PathBuf { PathBuf::from(VIRTUAL_TASKS) }
pub fn recycle_path() -> PathBuf { PathBuf::from(VIRTUAL_RECYCLE) }

pub fn home_path() -> PathBuf {
    dirs::home_dir().unwrap_or_else(|| PathBuf::from("C:\\"))
}

pub fn special_folders() -> Vec<(char, &'static str, PathBuf)> {
    let home = home_path();
    let mut v = vec![
        (ic::HOME, "主页", this_pc_path()),
        (ic::STAR, "快速访问", home.clone()),
    ];
    for (icon, name) in [
        (ic::FOLDER_OPEN, "桌面"),
        (ic::DOWNLOAD, "下载"),
        (ic::DOCUMENT, "文档"),
        (ic::PHOTO, "图片"),
        (ic::AUDIO, "音乐"),
        (ic::VIDEO, "视频"),
    ] {
        let p = home.join(name);
        if p.is_dir() { v.push((icon, "固定项", p)); }
        // Label is derived from path at render time; the second field is unused.
        let _ = name;
    }
    v
}

pub fn nav_items() -> Vec<(char, String, PathBuf)> {
    let home = home_path();
    let mut v = Vec::new();
    v.push((ic::HOME, "主页".into(), this_pc_path()));
    v.push((ic::BROWSE_PHOTOS, "图库".into(), home.join("Pictures")));
    v.push((ic::PC1, "此电脑".into(), this_pc_path()));
    for (label, sub) in [
        ("桌面", "Desktop"),
        ("下载", "Downloads"),
        ("文档", "Documents"),
        ("图片", "Pictures"),
        ("音乐", "Music"),
        ("视频", "Videos"),
    ] {
        v.push((ic::FOLDER_OPEN, label.into(), home.join(sub)));
    }
    for letter in b'A'..=b'Z' {
        let p = PathBuf::from(format!("{}:\\", letter as char));
        if p.is_dir() {
            v.push((ic::SDCARD, drive_display_name(&p), p));
        }
    }
    v.push((ic::NETWORK, "网络".into(), PathBuf::from("C:\\")));
    v
}

pub fn list_drives() -> Vec<Entry> {
    (b'A'..=b'Z')
        .filter_map(|l| {
            let e = drive_entry(l as char);
            if e.path.is_dir() { Some(e) } else { None }
        })
        .collect()
}

pub fn crumbs(path: &Path) -> Vec<(String, PathBuf)> {
    if is_this_pc(path) { return vec![("此电脑".into(), this_pc_path())]; }
    if is_network(path) { return vec![("网络".into(), network_path())]; }
    if is_settings(path) { return vec![("设置".into(), settings_path())]; }
    if is_tasks(path) {
        // 任务管理器是独立工具页，不再挂「此电脑」面包屑前缀。
        return vec![("任务管理器".into(), tasks_path())];
    }
    if is_recycle(path) {
        return vec![("此电脑".into(), this_pc_path()),
                    ("回收站".into(), recycle_path())];
    }
    if path.as_os_str() == VIRTUAL_CLOUD {
        return vec![("此电脑".into(), this_pc_path()), ("云盘".into(), cloud_root())];
    }
    if let Some((provider, remote)) = cloud_source(path) {
        let mut out = vec![
            ("此电脑".into(), this_pc_path()),
            ("云盘".into(), cloud_root()),
        ];
        let Some(root) = cloud_provider_root(&provider) else { return out };
        out.push((provider.clone(), root));
        let mut acc = String::new();
        for segment in remote.split('/').filter(|s| !s.is_empty()) {
            acc = if acc.is_empty() { segment.to_owned() } else { format!("{acc}/{segment}") };
            if let Some(path) = cloud_at(&provider, &acc) {
                out.push((segment.to_owned(), path));
            }
        }
        return out;
    }
    // 阅读器页显示「所在目录 > 文件名」，与压缩包页一致。
    if let Some(src) = reader_source(path) {
        let parent = src.parent().filter(|p| !p.as_os_str().is_empty())
            .map(Path::to_path_buf).unwrap_or_else(this_pc_path);
        let mut out = crumbs(&parent);
        let name = src.file_name().map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "文档".into());
        out.push((name, reader_root(&src)));
        return out;
    }
    // 压缩包虚拟路径不能走 `Path::components()`：那会把
    // `::{ZENFILE-ARCHIVE}:D:\...|前缀` 整串当成一段「目录名」写进地址栏。
    // 改成「所在磁盘目录 > 压缩包名 > 包内各层」的可读面包屑。
    if let Some((src, inner)) = archive_source(path) {
        let parent = src.parent().filter(|p| !p.as_os_str().is_empty())
            .map(Path::to_path_buf).unwrap_or_else(this_pc_path);
        let mut out = crumbs(&parent);
        let root = archive_root(&src);
        let name = src.file_name().map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "压缩包".into());
        out.push((name, root.clone()));
        let mut acc = String::new();
        for seg in inner.split('/').filter(|s| !s.is_empty()) {
            acc = if acc.is_empty() { seg.to_owned() } else { format!("{acc}/{seg}") };
            out.push((seg.to_owned(), archive_child(&root, &acc)));
        }
        return out;
    }
    // 便携设备虚拟路径同样不能走 `Path::components()`：WPD 设备 ID 形如
    // `\\?\usb#vid_2e45&pid_0c02#...`，其中的反斜杠会被当成目录分隔符，
    // 于是地址栏出现「?」「usb#vid...」这种伪层级；点任一级都会导航到一段
    // 不存在的 Win32 路径并报 os error 3。改成「此电脑 > 设备名 > 设备内各层」，
    // 每一级都由 device_at 重新构造出完整、可解析的虚拟路径。
    if let Some((name, id, inner)) = device_source(path) {
        let mut out = crumbs(&this_pc_path());
        let root = device_at(&name, &id, "");
        out.push((name.clone(), root));
        let mut acc = String::new();
        for seg in inner.split('/').filter(|s| !s.is_empty()) {
            acc = if acc.is_empty() { seg.to_owned() } else { format!("{acc}/{seg}") };
            out.push((seg.to_owned(), device_at(&name, &id, &acc)));
        }
        return out;
    }
    let mut out = vec![("此电脑".into(), this_pc_path())];
    let mut acc = PathBuf::new();
    for comp in path.components() {
        use std::path::Component::*;
        match comp {
            Prefix(p) => acc.push(p.as_os_str()),
            RootDir => {
                acc.push(std::path::MAIN_SEPARATOR.to_string());
                // A drive root is always one level below "This PC", even when
                // the current directory is deep inside that drive.
                let s = acc.to_string_lossy().into_owned();
                if is_root_drive(&s) {
                    let label = drive_display_name(&acc);
                    out.push((label, acc.clone()));
                }
            }
            Normal(n) => {
                acc.push(n);
                let label = n.to_string_lossy().into_owned();
                out.push((label, acc.clone()));
            }
            ParentDir => { acc.push(".."); out.push(("..".into(), acc.clone())); }
            CurDir => {}
        }
    }
    if out.len() == 1 {
        let s = path.to_string_lossy().into_owned();
        let label = if is_root_drive(&s) {
            drive_display_name(path)
        } else { s };
        out.push((label, path.to_path_buf()));
    }
    out
}

pub fn format_size(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    let b = bytes as f64;
    if bytes < 1024 { return format!("{bytes} B"); }
    if b < KB * KB { return format!("{:.1} KB", b / KB); }
    if b < KB.powi(3) { return format!("{:.1} MB", b / KB.powi(2)); }
    if b < KB.powi(4) { return format!("{:.2} GB", b / KB.powi(3)); }
    format!("{:.2} TB", b / KB.powi(4))
}

pub fn format_time(secs: i64) -> String {
    if secs <= 0 { return String::new(); }
    let st = UNIX_EPOCH + std::time::Duration::from_secs(secs as u64);
    let local: chrono::DateTime<chrono::Local> = chrono::DateTime::from(st);
    local.format("%Y/%m/%d  %H:%M").to_string()
}

pub fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod archive_breadcrumb_tests {
    use super::*;

    #[test]
    fn archive_crumbs_are_human_readable() {
        let src = PathBuf::from(r"D:\mods\demo.zip");
        let root = archive_root(&src);
        let c = crumbs(&root);
        assert_eq!(c.first().map(|x| x.0.as_str()), Some("此电脑"));
        assert_eq!(c.last().map(|x| x.0.as_str()), Some("demo.zip"));
        assert!(!c.iter().any(|(l, _)| l.contains("ZENFILE-ARCHIVE")),
                "地址栏不能再出现虚拟路径原文: {c:?}");
        let inner = archive_child(&root, "assets/textures/a");
        let c2 = crumbs(&inner);
        let labels: Vec<&str> = c2.iter().map(|x| x.0.as_str()).collect();
        assert_eq!(labels.last().copied(), Some("a"));
        assert!(labels.contains(&"assets") && labels.contains(&"textures"));
        // 每一段都能解析回同一个压缩包
        for (_, p) in &c2 {
            if let Some((s, _)) = archive_source(p) { assert_eq!(s, src); }
        }
    }
}

#[cfg(test)]
mod archive_view_tests {
    use super::*;

    fn sample() -> Vec<String> {
        // 典型的 Windows / 7-Zip 包：显式目录条目 + 子文件 + 多层 + 根文件。
        [
            "目录一/", "目录一/文件A.txt", "目录一/子目录A/",
            "目录一/子目录A/深层文件.txt", "目录一/子目录A/更深层/",
            "目录一/子目录A/更深层/最深层.txt", "目录二/",
            "目录二/数据.bin", "根目录说明.txt",
        ].iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn explicit_directory_entries_do_not_duplicate() {
        let v = archive_view(&sample(), "", false, 1000);
        let names: Vec<&str> = v.iter().map(|x| x.name.as_str()).collect();
        assert_eq!(names, vec!["目录一", "目录二", "根目录说明.txt"], "{names:?}");
        assert!(v[0].is_dir && v[1].is_dir && !v[2].is_dir);
        // 目录项的 rel 必须是可继续进入的包内路径，不能是空的或临时目录。
        assert_eq!(v[0].rel, "目录一");
    }

    #[test]
    fn every_level_is_reachable_and_shows_both_files_and_folders() {
        let names = sample();
        let l1 = archive_view(&names, "目录一", false, 1000);
        let n1: Vec<&str> = l1.iter().map(|x| x.name.as_str()).collect();
        assert_eq!(n1, vec!["子目录A", "文件A.txt"], "{n1:?}");
        assert!(l1[0].is_dir && !l1[1].is_dir);

        let l2 = archive_view(&names, "目录一/子目录A", false, 1000);
        let n2: Vec<&str> = l2.iter().map(|x| x.name.as_str()).collect();
        assert_eq!(n2, vec!["更深层", "深层文件.txt"], "{n2:?}");

        let l3 = archive_view(&names, "目录一/子目录A/更深层", false, 1000);
        assert_eq!(l3.len(), 1);
        assert_eq!(l3[0].name, "最深层.txt");
        assert!(!l3[0].is_dir);
        assert_eq!(l3[0].rel, "目录一/子目录A/更深层/最深层.txt");
    }

    #[test]
    fn flat_view_lists_all_levels_recursively() {
        let v = archive_view(&sample(), "", true, 1000);
        let rels: Vec<&str> = v.iter().map(|x| x.rel.as_str()).collect();
        assert!(rels.contains(&"目录一/子目录A/更深层/最深层.txt"), "{rels:?}");
        assert!(rels.contains(&"目录一/子目录A/更深层"));
        assert!(rels.contains(&"根目录说明.txt"));
        // 平铺下每行都带完整相对路径，可直接双击进入或打开。
        assert_eq!(v.iter().find(|x| x.rel == "目录一/子目录A/更深层/最深层.txt")
                   .unwrap().name, "目录一/子目录A/更深层/最深层.txt");
        assert!(v.iter().find(|x| x.rel == "目录一/子目录A/更深层").unwrap().is_dir);
        // 无重复
        let mut uniq = std::collections::HashSet::new();
        assert!(v.iter().all(|x| uniq.insert(x.rel.as_str())));
    }

    #[test]
    fn flat_view_can_start_from_a_subfolder() {
        let v = archive_view(&sample(), "目录一", true, 1000);
        assert!(v.iter().any(|x| x.name == "子目录A/更深层/最深层.txt"));
        assert!(v.iter().all(|x| !x.rel.starts_with("目录二")));
    }

    #[test]
    fn backslashes_dot_segments_and_traversal_are_normalized() {
        let names: Vec<String> = [
            "a\\b\\c.txt", "./a/b/d.txt", "../evil.txt",
            "a/b/../../escape.txt", "空目录/",
        ].iter().map(|s| s.to_string()).collect();
        let v = archive_view(&names, "", false, 1000);
        let n: Vec<&str> = v.iter().map(|x| x.name.as_str()).collect();
        assert_eq!(n, vec!["a", "空目录"], "{n:?}");
        let flat = archive_view(&names, "", true, 1000);
        assert!(flat.iter().any(|x| x.rel == "a/b/c.txt"));
        assert!(flat.iter().any(|x| x.rel == "空目录" && x.is_dir));
        assert!(flat.iter().all(|x| !x.rel.contains("..")));
    }

    #[test]
    fn single_root_folder_expands_to_all_members_in_flat_mode() {
        // GitHub zip / 交付包：整包只有一个根目录，逐层模式顶层只有一行，
        // 宿主据此自动切到平铺，用户才能直接看到「一大堆」内容。
        let names: Vec<String> = [
            "repo/", "repo/.gitignore", "repo/README.md",
            "repo/src/", "repo/src/main.rs", "repo/src/lib.rs",
        ].iter().map(|s| s.to_string()).collect();
        let layered = archive_view(&names, "", false, 1000);
        assert_eq!(layered.len(), 1);
        assert!(layered[0].is_dir);
        let flat = archive_view(&names, "", true, 1000);
        assert_eq!(flat.len(), 6);
        assert!(flat.iter().all(|x| !x.rel.is_empty()));
        assert!(flat.iter().any(|x| x.rel == "repo/src/main.rs"));
    }

    #[test]
    fn limit_is_respected() {
        assert_eq!(archive_view(&sample(), "", true, 3).len(), 3);
    }
}

#[cfg(test)]
mod reader_path_tests {
    use super::*;

    #[test]
    fn reader_virtual_path_round_trips() {
        let src = PathBuf::from(r"D:\docs\notes.md");
        let v = reader_root(&src);
        assert_eq!(reader_source(&v), Some(src));
        assert!(is_virtual(&v));
        let c = crumbs(&v);
        assert_eq!(c.last().map(|x| x.0.as_str()), Some("notes.md"));
        assert!(!c.iter().any(|(l, _)| l.contains("ZENFILE-READER")));
    }

    #[test]
    fn ordinary_paths_are_not_reader_pages() {
        assert!(reader_source(Path::new(r"D:\docs\notes.md")).is_none());
    }
}

// ---------------------------------------------------------------------------
#[cfg(test)]
mod drive_name_tests {
    use super::*;

    #[test]
    fn caption_keeps_custom_label_and_letter() {
        assert_eq!(compose_drive_name("MyUSB", 'E'), "MyUSB (E:)");
        assert_eq!(compose_drive_name("移动硬盘", 'F'), "移动硬盘 (F:)");
        assert_eq!(compose_drive_name("备份盘", 'G'), "备份盘 (G:)");
    }

    #[test]
    fn display_name_never_loses_the_letter() {
        // No resolver is registered in the core crate's own test binary, so
        // the Win32 fallback is used. Only the shape is guaranteed here.
        let n = drive_display_name(Path::new("Q:\\"));
        assert!(n.ends_with("(Q:)"), "{n}");
        assert!(!n.is_empty());
    }

    #[test]
    fn invalidate_does_not_panic() { invalidate_volume_labels(); }
}

#[cfg(test)]
mod device_path_tests {
    use super::*;

    // 真实 WPD 设备 ID 含反斜杠、冒号、#、花括号，虚拟路径必须原样往返。
    const ID: &str = r"\?\usb#vid_04e8&pid_6860#123456#{6ac27878-a6fa-4155-ba85-f98f491d4f33}";

    #[test]
    fn device_root_round_trips_with_a_realistic_wpd_id() {
        let p = device_at("幻羽的手机", ID, "");
        let (name, id, inner) = device_source(&p).expect("must parse");
        assert_eq!(name, "幻羽的手机");
        assert_eq!(id, ID);
        assert_eq!(inner, "");
        assert!(is_virtual(&p));
        assert_eq!(folder_name(&p), "幻羽的手机");
    }

    #[test]
    fn device_child_appends_and_up_uses_the_same_encoding() {
        let root = device_at("Phone", ID, "");
        let dcim = device_child(&root, "DCIM");
        let cam = device_child(&dcim, "Camera");
        let (_, id, inner) = device_source(&cam).unwrap();
        assert_eq!(id, ID, "device id must survive navigation");
        assert_eq!(inner, "DCIM/Camera");
        assert_eq!(folder_name(&cam), "Camera");
        assert!(is_virtual(&cam));
    }

    #[test]
    fn device_crumbs_never_split_the_wpd_id_into_fake_levels() {
        let cam = device_at("Xiaomi 17", ID, "DCIM/Camera");
        let c = crumbs(&cam);
        let labels: Vec<&str> = c.iter().map(|(s, _)| s.as_str()).collect();
        assert_eq!(labels, vec!["此电脑", "Xiaomi 17", "DCIM", "Camera"]);
        // Clicking any level must land on a path that still parses as a device.
        for (_, p) in &c[1..] {
            let (_, id, _) = device_source(p).expect("crumb target must be a device page");
            assert_eq!(id, ID);
        }
        assert_eq!(c[2].1, device_at("Xiaomi 17", ID, "DCIM"));
    }

    #[test]
    fn device_source_rejects_unrelated_paths() {
        assert!(device_source(Path::new(r"C:\Users\a.txt")).is_none());
        assert!(device_source(&this_pc_path()).is_none());
        assert!(device_source(Path::new("")).is_none());
        // 缺设备 ID 的残损虚拟路径不能当成有效页。
        let broken = PathBuf::from(format!("{VIRTUAL_DEVICE}:Phone||DCIM"));
        assert!(device_source(&broken).is_none());
    }

    #[test]
    fn device_names_with_pipe_are_normalised() {
        // 名称里的 `|` 会破坏 splitn，构造时统一替换成分隔符之外的字符。
        let p = device_at("A|B", ID, "");
        let (name, id, inner) = device_source(&p).expect("must still parse");
        assert_eq!(name, "A｜B");
        assert_eq!(id, ID, "device id must survive the pipe in the name");
        assert_eq!(inner, "");
    }
}

#[cfg(test)]
mod tasks_breadcrumb_tests {
    use super::*;

    #[test]
    fn task_manager_has_a_single_crumb_without_this_pc_prefix() {
        let c = crumbs(&tasks_path());
        assert_eq!(c.len(), 1, "任务管理器是独立工具页，不应挂此电脑前缀");
        assert_eq!(c[0].0, "任务管理器");
        assert_eq!(c[0].1, tasks_path());
    }
}

#[cfg(test)]
mod column_serde_tests {
    use super::*;
    #[test]
    fn widths_round_trip_in_json() {
        let c = ColumnConfig::default().set_width(ColumnId::Modified, 200.0);
        let s = serde_json::to_string(&c).unwrap();
        assert!(s.contains("widths"), "序列化必须含 widths: {s}");
        let back: ColumnConfig = serde_json::from_str(&s).unwrap();
        assert!((back.widths[1] - 200.0).abs() < 0.01);
        // 老配置无 widths 也能读，走默认宽度。
        let old = r#"{"order":["Name","Modified","Type","Size","Extension","Location"],"visible":[true,true,true,true,false,false]}"#;
        let migrated: ColumnConfig = serde_json::from_str(old).unwrap();
        assert!((migrated.widths[1] - 152.0).abs() < 0.01);
    }
}

#[cfg(test)]
mod split_tree_tests {
    use super::*;

    fn leaf(id: u64) -> Node {
        Node::Leaf(Pane { id, tabs: vec![Tab::new(id * 10, PathBuf::from(format!("C:/p{id}")))], active: 0 })
    }

    fn two_panes() -> Node {
        Node::Split { axis: Axis::Vertical, ratio: 0.5,
                      a: Box::new(leaf(1)), b: Box::new(leaf(2)) }
    }

    fn order(n: &Node) -> Vec<u64> {
        let mut v = Vec::new();
        n.leaf_ids(&mut v);
        v
    }

    #[test]
    fn swap_flips_the_two_halves() {
        let mut n = two_panes();
        assert_eq!(order(&n), vec![1, 2]);
        // 从任一半发起都能换
        assert!(n.swap_children_containing(1));
        assert_eq!(order(&n), vec![2, 1]);
        assert!(n.swap_children_containing(2));
        assert_eq!(order(&n), vec![1, 2]);
        // 单窗格没有可换的
        assert!(!leaf(9).swap_children_containing(9));
    }

    #[test]
    fn contains_leaf_walks_the_tree() {
        let n = two_panes();
        assert!(n.contains_leaf(1) && n.contains_leaf(2));
        assert!(!n.contains_leaf(3));
    }

    #[test]
    fn either_side_can_be_closed() {
        // 右边（b）关掉 → 剩左
        let mut n = two_panes();
        assert_eq!(n.close_leaf(2), Some(1));
        assert_eq!(order(&n), vec![1]);
        // 左边（a）关掉 → 剩右
        let mut n = two_panes();
        assert_eq!(n.close_leaf(1), Some(2));
        assert_eq!(order(&n), vec![2]);
        // 只剩一个窗格时不能再关
        let mut single = leaf(1);
        assert_eq!(single.close_leaf(1), None);
    }
}

#[cfg(test)]
mod reveal_tests {
    use super::*;

    fn entry(path: &str, is_dir: bool) -> Entry {
        Entry {
            name: Path::new(path).file_name()
                .map(|s| s.to_string_lossy().into_owned()).unwrap_or_default(),
            path: PathBuf::from(path),
            is_dir,
            size: 0,
            modified: 0,
            kind: FileKind::Other,
            attributes: 0,
        }
    }

    #[test]
    fn apply_reveal_selects_the_target_and_sets_scroll() {
        let mut v = DirView::new(PathBuf::from("C:/d"), SortKey::Name);
        v.push_batch(vec![
            entry("C:/d/a.txt", false),
            entry("C:/d/b.txt", false),
            entry("C:/d/c.txt", false),
        ]);
        v.reindex();
        v.reveal = Some(PathBuf::from("C:/d/b.txt"));
        assert!(v.apply_reveal(20.0, 1));
        assert!(v.selection.contains(&PathBuf::from("C:/d/b.txt")));
        assert_eq!(v.reveal_offset, Some(20.0));
        assert!(v.reveal.is_none(), "命中后必须消费掉目标");
    }

    #[test]
    fn apply_reveal_keeps_waiting_when_target_absent_then_hits() {
        let mut v = DirView::new(PathBuf::from("C:/d"), SortKey::Name);
        v.push_batch(vec![entry("C:/d/a.txt", false)]);
        v.reindex();
        v.reveal = Some(PathBuf::from("C:/d/late.txt"));
        assert!(!v.apply_reveal(20.0, 1), "目标还没到，不能消费");
        assert!(v.reveal.is_some());
        // 流式枚举补上目标之后应命中
        v.push_batch(vec![entry("C:/d/late.txt", false)]);
        v.reindex();
        assert!(v.apply_reveal(20.0, 1));
        assert!(v.selection.contains(&PathBuf::from("C:/d/late.txt")));
        assert_eq!(v.reveal_offset, Some(20.0));
    }

    #[test]
    fn begin_load_keeps_reveal_for_the_async_result() {
        let mut v = DirView::new(PathBuf::from("C:/d"), SortKey::Name);
        v.reveal = Some(PathBuf::from("C:/d/x.txt"));
        v.begin_load(7);
        assert_eq!(v.reveal, Some(PathBuf::from("C:/d/x.txt")),
                   "异步枚举前设置的 reveal 不能被 begin_load 清掉");
    }

    #[test]
    fn restore_selection_waits_for_complete_listing_without_moving_scroll() {
        let mut v = DirView::new(PathBuf::from("C:/d"), SortKey::Name);
        v.begin_load(7);
        v.restore_selection = Some(PathBuf::from("C:/d/child"));
        v.restore_scroll_offset = Some(180.0);
        v.push_batch(vec![entry("C:/d/a.txt", false)]);
        v.reindex();
        assert!(!v.apply_restore_selection());
        assert_eq!(v.restore_scroll_offset, Some(180.0));

        v.push_batch(vec![entry("C:/d/child", true)]);
        v.reindex();
        assert!(!v.apply_restore_selection(), "首批出现不能提前固定选择锚点");
        assert!(v.restore_selection.is_some());
        v.complete = true;
        assert!(v.apply_restore_selection());
        assert_eq!(v.selection, HashSet::from([PathBuf::from("C:/d/child")]));
        assert_eq!(v.anchor, Some(0));
        assert!(v.restore_selection.is_none());
        assert_eq!(v.restore_scroll_offset, Some(180.0));
    }

    #[test]
    fn restore_selection_drops_a_missing_source_after_load() {
        let mut v = DirView::new(PathBuf::from("C:/d"), SortKey::Name);
        v.begin_load(7);
        v.restore_selection = Some(PathBuf::from("C:/d/deleted"));
        v.complete = true;
        assert!(!v.apply_restore_selection());
        assert!(v.restore_selection.is_none());
        assert!(v.selection.is_empty());
    }

    #[test]
    fn restore_requests_do_not_leak_into_the_next_navigation() {
        let mut v = DirView::new(PathBuf::from("C:/d"), SortKey::Name);
        v.restore_selection = Some(PathBuf::from("C:/d/child"));
        v.restore_scroll_offset = Some(180.0);
        v.begin_load(8);
        assert!(v.restore_selection.is_none());
        assert!(v.restore_scroll_offset.is_none());
    }

    #[test]
    fn restore_scroll_waits_until_the_listing_is_complete() {
        let mut v = DirView::new(PathBuf::from("C:/d"), SortKey::Name);
        v.restore_scroll_offset = Some(180.0);
        assert_eq!(v.take_restore_scroll_offset(), None);
        assert_eq!(v.restore_scroll_offset, Some(180.0));
        v.complete = true;
        assert_eq!(v.take_restore_scroll_offset(), Some(180.0));
        assert!(v.restore_scroll_offset.is_none());
    }

    #[test]
    fn only_restore_actions_advance_the_navigation_animation_token() {
        let mut v = DirView::new(PathBuf::from("C:/d"), SortKey::Name);
        v.restart_restore_animation();
        assert_eq!(v.restore_animation, 1);
        v.begin_load(8);
        assert_eq!(v.restore_animation, 1);
        v.restart_restore_animation();
        assert_eq!(v.restore_animation, 2);
    }
}

#[cfg(test)]
mod bar_button_edit_tests {
    use super::*;

    /// 「按钮清单」页的 ▲▼✕ 与按钮库都走这三个方法，顺序语义必须对得上：
    /// 上移一格 = move 到 gap(i-1)，下移一格 = move 到 gap(i+2)（源移除后
    /// 目标下标前移一位），追加 = insert 到 usize::MAX（夹到末尾）。
    #[test]
    fn move_and_remove_keep_the_expected_order() {
        let mut c = LayoutConfig::default();
        // 文件操作栏默认有 10 个按钮。
        let bar = c.blocks(LayoutDock::Top).into_iter()
            .find(|b| b.kind == LayoutKind::CommandBar).map(|b| b.id).expect("命令栏");
        let orig: Vec<LayoutButton> = c.bar_buttons(bar).iter().map(|x| x.btn).collect();
        assert!(orig.len() >= 3);

        // 上移第二个按钮到第一位。
        let second_id = c.bar_buttons(bar)[1].id;
        assert!(c.move_bar_button(second_id, bar, 0));
        let after_up: Vec<LayoutButton> = c.bar_buttons(bar).iter().map(|x| x.btn).collect();
        assert_eq!(after_up[0], orig[1], "第二个应上移到首位");
        assert_eq!(after_up[1], orig[0], "原来的第一个后移");

        // 下移：现在第一位（是原第二个）下移一格，回到原位。
        let first_id = c.bar_buttons(bar)[0].id;
        assert!(c.move_bar_button(first_id, bar, 2));
        let back: Vec<LayoutButton> = c.bar_buttons(bar).iter().map(|x| x.btn).collect();
        assert_eq!(back, orig, "上移再下移应回到原顺序");

        // 删除一项。
        let del_id = c.bar_buttons(bar)[0].id;
        let removed = c.remove_bar_button(del_id);
        assert!(removed.is_some());
        assert_eq!(c.bar_buttons(bar).len(), orig.len() - 1);
        assert!(!c.bar_buttons(bar).iter().any(|x| x.id == del_id));
    }

    #[test]
    fn palette_add_appends_to_the_end() {
        let mut c = LayoutConfig::default();
        let bar = c.blocks(LayoutDock::Top).into_iter()
            .find(|b| b.kind == LayoutKind::CommandBar).map(|b| b.id).expect("命令栏");
        let n = c.bar_buttons(bar).len();
        let id = c.insert_bar_button(bar, usize::MAX, LayoutButton::Search).expect("追加");
        let list = c.bar_buttons(bar);
        assert_eq!(list.len(), n + 1);
        assert_eq!(list.last().unwrap().id, id, "新按钮落在末尾");
        assert_eq!(list.last().unwrap().btn, LayoutButton::Search);
    }
}

#[test]
fn cloud_paths_round_trip_without_allowing_traversal() {
    use std::path::Path;
    let root = cloud_provider_root("pan123").unwrap();
    assert_eq!(root, PathBuf::from("::{ZENFILE-CLOUD}:pan123"));
    assert_eq!(cloud_source(&root), Some(("pan123".into(), String::new())));

    let child = cloud_child(&root, "照片 2026").unwrap();
    assert_eq!(cloud_source(&child), Some(("pan123".into(), "照片 2026".into())));
    let nested = cloud_child(&child, "旅行#1").unwrap();
    assert_eq!(cloud_source(&nested), Some(("pan123".into(), "照片 2026/旅行#1".into())));
    assert!(is_cloud(&nested));

    for bad in ["", ".", "..", "../x", "a/b", "a\\b", "C:", "a|b"] {
        assert!(cloud_child(&root, bad).is_none(), "must reject {bad:?}");
    }
    assert!(cloud_provider_root("").is_none());
    assert!(cloud_provider_root("pan/123").is_none());
    assert!(!is_cloud(Path::new("C:\\cloud")));
}

#[cfg(test)]
mod special_file_tests {
    use super::{special_file_flags, NtfsMarker};

    #[test]
    fn classifies_hidden_system_and_ntfs_special_attributes() {
        let flags = special_file_flags(
            ".protected",
            0x2 | 0x4 | 0x200 | 0x400 | 0x800 | 0x4000,
        );
        assert!(flags.hidden);
        assert!(flags.system);
        assert_eq!(flags.ntfs, [
            Some(NtfsMarker::Compressed),
            Some(NtfsMarker::Encrypted),
            Some(NtfsMarker::Sparse),
            Some(NtfsMarker::Reparse),
        ]);
    }

    #[test]
    fn ordinary_and_archive_only_files_have_no_special_markers() {
        let ordinary = special_file_flags("readme.txt", 0x80);
        assert!(!ordinary.hidden);
        assert!(!ordinary.system);
        assert_eq!(ordinary.ntfs, [None; 4]);

        let dotfile = special_file_flags(".gitignore", 0);
        assert!(dotfile.hidden);
        assert!(!dotfile.system);
        assert_eq!(dotfile.ntfs, [None; 4]);
    }
}

