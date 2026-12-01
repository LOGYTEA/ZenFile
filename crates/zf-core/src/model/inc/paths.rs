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

