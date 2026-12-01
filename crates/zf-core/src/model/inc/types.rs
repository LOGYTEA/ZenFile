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

