//! Transparent NTFS / WOF compression, in the spirit of CompactGUI.
//!
//! This is NOT archive creation: the file stays at the same path and is still
//! opened normally by every program. Windows compresses it with the Windows
//! Overlay Filter (WOF) using one of four algorithms exposed by `compact.exe`:
//! XPRESS4K / XPRESS8K / XPRESS16K / LZX. Folders are handled recursively,
//! one file at a time, so progress and per-file skip rules are meaningful.
//!
//! Everything expensive runs on a worker thread; the UI only reads a shared
//! snapshot. `compact.exe` is launched with CREATE_NO_WINDOW so no console
//! flashes while a folder is being processed.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Xpress4K,
    Xpress8K,
    Xpress16K,
    Lzx,
}

impl Format {
    pub const ALL: [Format; 4] = [
        Format::Xpress4K, Format::Xpress8K, Format::Xpress16K, Format::Lzx,
    ];

    pub fn from_u8(v: u8) -> Self {
        match v {
            1 => Format::Xpress8K,
            2 => Format::Xpress16K,
            3 => Format::Lzx,
            _ => Format::Xpress4K,
        }
    }

    pub fn as_u8(self) -> u8 {
        match self {
            Format::Xpress4K => 0,
            Format::Xpress8K => 1,
            Format::Xpress16K => 2,
            Format::Lzx => 3,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Format::Xpress4K => "XPRESS 4K",
            Format::Xpress8K => "XPRESS 8K",
            Format::Xpress16K => "XPRESS 16K",
            Format::Lzx => "LZX",
        }
    }

    pub fn cli(self) -> &'static str {
        match self {
            Format::Xpress4K => "XPRESS4K",
            Format::Xpress8K => "XPRESS8K",
            Format::Xpress16K => "XPRESS16K",
            Format::Lzx => "LZX",
        }
    }

    pub fn hint(self) -> &'static str {
        match self {
            Format::Xpress4K => "最快 · 压缩率最低",
            Format::Xpress8K => "均衡",
            Format::Xpress16K => "高压缩率",
            Format::Lzx => "最省空间 · 最慢",
        }
    }

    /// Relative expected size factor. Lower = smaller result.
    pub fn strength(self) -> f64 {
        match self {
            Format::Xpress4K => 1.14,
            Format::Xpress8K => 1.00,
            Format::Xpress16K => 0.90,
            Format::Lzx => 0.72,
        }
    }
}

/// Extensions that are already internally compressed. Compressing these
/// again wastes CPU and can even grow the file ("高效率压缩" skips them).
const INEFFICIENT: &[&str] = &[
    "jpg", "jpeg", "png", "gif", "webp", "avif", "heic", "jxl", "bmp",
    "mp3", "aac", "ogg", "opus", "m4a", "flac", "wma", "mp4", "mkv", "avi",
    "mov", "wmv", "webm", "m4v", "mpg", "mpeg",
    "zip", "rar", "7z", "gz", "bz2", "xz", "zst", "lz4", "cab", "iso",
    "wim", "esd", "apk", "jar", "crx", "vsix", "deb", "rpm", "whl",
    "docx", "xlsx", "pptx", "odt", "ods", "odp", "epub", "pdf",
    "woff", "woff2", "ttf", "otf", "pak", "unity3d", "vhd", "vhdx",
];

/// Parse a user-supplied skip list: "jpg, png .mp4; zip" -> ["jpg","png","mp4","zip"].
pub fn parse_skips(s: &str) -> Vec<String> {
    s.split([',', ';', ' ', '\t', '\n'])
        .map(|p| p.trim().trim_start_matches('.').to_ascii_lowercase())
        .filter(|p| !p.is_empty())
        .collect()
}

fn low_efficiency(ext: &str) -> bool {
    INEFFICIENT.contains(&ext)
}

#[derive(Clone, Debug)]
pub struct Entry {
    pub path: PathBuf,
    pub logical: u64,
    pub disk: u64,
    pub compressed: bool,
    pub skip: bool,
    pub modified: SystemTime,
}

#[derive(Clone, Debug, Default)]
pub struct Snapshot {
    pub entries: Vec<Entry>,
    pub total_logical: u64,
    pub total_disk: u64,
    pub compressed_count: usize,
    pub skipped_count: usize,
    pub error: Option<String>,
}

#[derive(Clone, Debug)]
#[derive(Default)]
pub struct Progress {
    pub running: bool,
    pub finished: bool,
    pub done: usize,
    pub total: usize,
    pub before: u64,
    pub after: u64,
    pub last: String,
    pub error: Option<String>,
    /// Set once auto-recompress monitoring has taken over after the first pass.
    pub monitoring: bool,
}


#[cfg(windows)]
fn disk_size(path: &Path) -> u64 {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::GetCompressedFileSizeW;

    let w: Vec<u16> = path.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
    let mut hi: u32 = 0;
    let low = unsafe { GetCompressedFileSizeW(w.as_ptr(), &mut hi) };
    if low == u32::MAX {
        // INVALID_FILE_SIZE without a usable high part: fall back to logical.
        return std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    }
    ((hi as u64) << 32) | (low as u64)
}

#[cfg(not(windows))]
fn disk_size(path: &Path) -> u64 {
    std::fs::metadata(path).map(|m| m.len()).unwrap_or(0)
}

#[cfg(windows)]
fn lznt1(path: &Path) -> bool {
    use std::os::windows::fs::MetadataExt;
    std::fs::metadata(path).map(|m| m.file_attributes() & 0x800 != 0).unwrap_or(false)
}

#[cfg(not(windows))]
fn lznt1(_path: &Path) -> bool { false }

fn extension(path: &Path) -> String {
    path.extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
}

fn is_compressed(path: &Path, logical: u64, disk: u64) -> bool {
    // LZNT1 sets the attribute; WOF files do not. For WOF compare the real
    // allocated size with the logical size (cluster slack means a tiny file
    // can legitimately report 4096 for both, so require a real reduction).
    lznt1(path) || (logical >= 4096 && disk + 4096 < logical)
}

fn walk(root: &Path, out: &mut Vec<PathBuf>, budget: usize) -> Result<(), String> {
    if out.len() >= budget { return Ok(()); }
    let md = std::fs::symlink_metadata(root)
        .map_err(|e| format!("读取失败：{e}"))?;
    if md.is_file() {
        out.push(root.to_path_buf());
        return Ok(());
    }
    if !md.is_dir() { return Ok(()); }
    // Do not follow directory junctions / symlinks: avoids infinite recursion.
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const REPARSE: u32 = 0x400;
        if md.file_attributes() & REPARSE != 0 { return Ok(()); }
    }
    let rd = std::fs::read_dir(root).map_err(|e| format!("读取目录失败：{e}"))?;
    for e in rd.flatten() {
        if out.len() >= budget { break; }
        let p = e.path();
        if let Ok(m) = std::fs::symlink_metadata(&p) {
            if m.is_dir() {
                #[cfg(windows)]
                {
                    use std::os::windows::fs::MetadataExt;
                    if m.file_attributes() & 0x400 != 0 { continue; }
                }
                let _ = walk(&p, out, budget);
            } else if m.is_file() {
                out.push(p);
            }
        }
    }
    Ok(())
}

/// Scan a file or an entire folder tree, computing real on-disk sizes.
pub fn scan(root: &Path, skips: &[String], efficient: bool) -> Snapshot {
    let mut paths = Vec::new();
    let mut snap = Snapshot::default();
    if let Err(e) = walk(root, &mut paths, 20000) {
        snap.error = Some(e);
        return snap;
    }
    for p in paths {
        let logical = std::fs::metadata(&p).map(|m| m.len()).unwrap_or(0);
        let disk = disk_size(&p);
        let ext = extension(&p);
        let compressed = is_compressed(&p, logical, disk);
        let skip = skips.iter().any(|s| s == &ext)
            || (efficient && low_efficiency(&ext));
        let modified = std::fs::metadata(&p)
            .and_then(|m| m.modified())
            .unwrap_or(SystemTime::UNIX_EPOCH);
        snap.total_logical += logical;
        snap.total_disk += disk;
        if compressed { snap.compressed_count += 1; }
        if skip { snap.skipped_count += 1; }
        snap.entries.push(Entry { path: p, logical, disk, compressed, skip, modified });
    }
    snap
}

/// Expected on-disk size after compressing with `fmt`. Cluster-aligned, never
/// larger than the logical size. An explicit estimate keeps the mode cards
/// meaningful before any file has actually been touched.
pub fn estimate(snap: &Snapshot, fmt: Format) -> u64 {
    let mut sum = 0u64;
    for e in &snap.entries {
        if e.skip || e.compressed {
            sum += e.disk;
            continue;
        }
        let ext = extension(&e.path);
        let base = match ext.as_str() {
            "txt" | "log" | "csv" | "json" | "xml" | "yaml" | "yml" | "sql"
            | "md" | "ini" | "cfg" | "conf" | "rs" | "py" | "js" | "ts"
            | "html" | "css" | "c" | "h" | "cpp" | "hpp" | "java" | "go"
            | "sh" | "ps1" | "bat" | "toml" | "svg" => 0.34,
            "exe" | "dll" | "sys" | "msi" | "bin" | "dat" | "db" | "sqlite" => 0.62,
            _ => 0.76,
        };
        let predicted = (e.logical as f64 * base * fmt.strength()).max(4096.0);
        let aligned = ((predicted / 4096.0).ceil() * 4096.0) as u64;
        sum += aligned.min(e.logical.max(4096));
    }
    sum
}

#[cfg(windows)]
fn compact_exe() -> PathBuf {
    let windir = std::env::var_os("WINDIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("C:\\Windows"));
    let p = windir.join("System32").join("compact.exe");
    if p.is_file() { p } else { PathBuf::from("compact.exe") }
}

#[cfg(windows)]
fn run_compact(args: &[String]) -> Result<String, String> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let out = std::process::Command::new(compact_exe())
        .args(args)
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| format!("无法启动 compact.exe：{e}"))?;
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr).into_owned();
        return Err(format!("compact.exe 失败：{}",
                           if err.trim().is_empty() { text.trim() } else { err.trim() }));
    }
    Ok(text)
}

#[cfg(not(windows))]
fn run_compact(_args: &[String]) -> Result<String, String> {
    Err("仅 Windows 支持透明压缩".into())
}

pub fn compress_file(path: &Path, fmt: Format) -> Result<u64, String> {
    let args = vec![
        "/c".to_string(),
        format!("/exe:{}", fmt.cli()),
        "/f".to_string(),
        path.to_string_lossy().into_owned(),
    ];
    let out = run_compact(&args)?;
    if out.contains("[ERR]") {
        return Err("compact.exe 拒绝压缩该文件（可能被占用或不支持 WOF）".into());
    }
    Ok(disk_size(path))
}

pub fn decompress_file(path: &Path) -> Result<u64, String> {
    let args = vec!["/u".to_string(), "/f".to_string(), path.to_string_lossy().into_owned()];
    let out = run_compact(&args)?;
    if out.contains("[ERR]") {
        return Err("compact.exe 拒绝解除压缩（可能被占用）".into());
    }
    Ok(disk_size(path))
}

fn set(p: &Arc<Mutex<Progress>>, f: impl FnOnce(&mut Progress)) {
    if let Ok(mut g) = p.lock() { f(&mut g); }
}

/// Compress every eligible file in `snap`. When `auto` is set, the worker then
/// keeps polling modification times and recompresses changed / newly added
/// files until `stop` is raised (the "自动压缩" option).
#[allow(clippy::too_many_arguments)]
pub fn start_compress(
    root: PathBuf,
    snap: Snapshot,
    fmt: Format,
    auto: bool,
    skips: Vec<String>,
    efficient: bool,
    scan_out: Arc<Mutex<Option<Snapshot>>>,
    progress: Arc<Mutex<Progress>>,
    stop: Arc<AtomicBool>,
) {
    stop.store(false, Ordering::SeqCst);
    let targets: Vec<Entry> = snap.entries.iter()
        .filter(|e| !e.skip && !e.compressed)
        .cloned().collect();
    set(&progress, |p| {
        *p = Progress {
            running: true,
            total: targets.len(),
            before: snap.total_disk,
            after: snap.total_disk,
            ..Default::default()
        };
    });
    let _ = std::thread::Builder::new()
        .name("zenfile-compact".into())
        .spawn(move || {
            let mut after = snap.total_disk;
            for (i, e) in targets.iter().enumerate() {
                if stop.load(Ordering::SeqCst) { break; }
                match compress_file(&e.path, fmt) {
                    Ok(new_disk) => {
                        after = after.saturating_sub(e.disk).saturating_add(new_disk);
                        set(&progress, |p| {
                            p.done = i + 1;
                            p.after = after;
                            p.last = e.path.file_name()
                                .map(|s| s.to_string_lossy().into_owned())
                                .unwrap_or_default();
                        });
                    }
                    Err(msg) => {
                        set(&progress, |p| {
                            p.done = i + 1;
                            p.error = Some(msg);
                            p.last = e.path.file_name()
                                .map(|s| s.to_string_lossy().into_owned())
                                .unwrap_or_default();
                        });
                    }
                }
            }
            // Publish the post-compression state so the panel can show the
            // "已压缩" notice and the real on-disk size without a manual
            // refresh. The old snapshot still says every file is uncompressed.
            let fresh = scan(&root, &skips, efficient);
            if let Ok(mut g) = scan_out.lock() { *g = Some(fresh); }
            if auto && !stop.load(Ordering::SeqCst) {
                set(&progress, |p| {
                    p.running = false;
                    p.finished = true;
                    p.monitoring = true;
                    p.last = "正在监控文件更新…".into();
                });
                auto_watch(root, fmt, skips, efficient, scan_out, progress, stop);
                return;
            }
            set(&progress, |p| {
                p.running = false;
                p.finished = true;
                p.monitoring = false;
                p.after = after;
            });
        });
}

/// Poll the watched tree; any file that changed or appeared is recompressed
/// with the chosen format. Stops as soon as `stop` is raised.
fn auto_watch(
    root: PathBuf, fmt: Format, skips: Vec<String>, efficient: bool,
    scan_out: Arc<Mutex<Option<Snapshot>>>,
    progress: Arc<Mutex<Progress>>, stop: Arc<AtomicBool>,
) {
    let mut seen: std::collections::HashMap<PathBuf, SystemTime> =
        std::collections::HashMap::new();
    for e in scan(&root, &skips, efficient).entries {
        seen.insert(e.path, e.modified);
    }
    while !stop.load(Ordering::SeqCst) {
        std::thread::sleep(Duration::from_millis(2500));
        if stop.load(Ordering::SeqCst) { break; }
        let fresh = scan(&root, &skips, efficient);
        let mut total_disk = 0u64;
        for e in &fresh.entries {
            total_disk += e.disk;
            let changed = seen.get(&e.path).is_none_or(|old| *old != e.modified);
            seen.insert(e.path.clone(), e.modified);
            if !changed || e.logical == 0 { continue; }
            if compress_file(&e.path, fmt).is_ok() {
                set(&progress, |pr| {
                    pr.last = format!("已重新压缩 {}",
                        e.path.file_name().map(|s| s.to_string_lossy().into_owned())
                            .unwrap_or_default());
                });
            }
        }
        set(&progress, |pr| { pr.after = total_disk; });
        if let Ok(mut g) = scan_out.lock() { *g = Some(fresh); }
    }
    set(&progress, |pr| { pr.monitoring = false; });
}

/// Scan then compress in one worker chain. Used when the user presses 开始
/// while a settings-driven re-scan is still in flight, so a stale/empty
/// snapshot can never make the button appear to do nothing.
#[allow(clippy::too_many_arguments)]
pub fn start_compress_with_scan(
    root: PathBuf,
    skips: Vec<String>,
    efficient: bool,
    fmt: Format,
    auto: bool,
    scan_out: Arc<Mutex<Option<Snapshot>>>,
    progress: Arc<Mutex<Progress>>,
    stop: Arc<AtomicBool>,
) {
    stop.store(false, Ordering::SeqCst);
    set(&progress, |p| {
        *p = Progress { running: true, last: "正在扫描文件…".into(), ..Default::default() };
    });
    let _ = std::thread::Builder::new()
        .name("zenfile-compact-scan".into())
        .spawn(move || {
            let snap = scan(&root, &skips, efficient);
            if let Ok(mut g) = scan_out.lock() { *g = Some(snap.clone()); }
            start_compress(root, snap, fmt, auto, skips, efficient,
                           scan_out, progress, stop);
        });
}

pub fn start_decompress(
    root: PathBuf, snap: Snapshot, skips: Vec<String>, efficient: bool,
    scan_out: Arc<Mutex<Option<Snapshot>>>,
    progress: Arc<Mutex<Progress>>, stop: Arc<AtomicBool>,
) {
    stop.store(false, Ordering::SeqCst);
    let targets: Vec<Entry> = snap.entries.iter().filter(|e| e.compressed).cloned().collect();
    set(&progress, |p| {
        *p = Progress {
            running: true,
            total: targets.len(),
            before: snap.total_disk,
            after: snap.total_disk,
            ..Default::default()
        };
    });
    let _ = std::thread::Builder::new()
        .name("zenfile-decompact".into())
        .spawn(move || {
            let mut after = snap.total_disk;
            for (i, e) in targets.iter().enumerate() {
                if stop.load(Ordering::SeqCst) { break; }
                match decompress_file(&e.path) {
                    Ok(new_disk) => {
                        after = after.saturating_sub(e.disk).saturating_add(new_disk);
                        set(&progress, |p| {
                            p.done = i + 1;
                            p.after = after;
                            p.last = e.path.file_name()
                                .map(|s| s.to_string_lossy().into_owned())
                                .unwrap_or_default();
                        });
                    }
                    Err(msg) => set(&progress, |p| { p.done = i + 1; p.error = Some(msg); }),
                }
            }
            let fresh = scan(&root, &skips, efficient);
            if let Ok(mut g) = scan_out.lock() { *g = Some(fresh); }
            set(&progress, |p| {
                p.running = false;
                p.finished = true;
                p.after = after;
            });
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skip_parser_normalizes_extensions() {
        assert_eq!(parse_skips(".JPG, png ; mp4  zip"),
                   vec!["jpg", "png", "mp4", "zip"]);
        assert!(parse_skips("  , ; ").is_empty());
    }

    fn fake_snapshot() -> Snapshot {
        let e = Entry {
            path: PathBuf::from("C:\\temp\\big.txt"),
            logical: 1 << 20,
            disk: 1 << 20,
            compressed: false,
            skip: false,
            modified: SystemTime::UNIX_EPOCH,
        };
        Snapshot {
            entries: vec![e.clone(), e.clone(), e],
            total_logical: 3 << 20,
            total_disk: 3 << 20,
            ..Default::default()
        }
    }

    #[test]
    fn stronger_formats_never_estimate_larger() {
        let s = fake_snapshot();
        let v: Vec<u64> = Format::ALL.iter().map(|f| estimate(&s, *f)).collect();
        assert!(v.windows(2).all(|w| w[0] >= w[1]),
                "LZX must not be estimated larger than XPRESS 4K: {v:?}");
        assert!(v[3] < s.total_disk);
    }

    #[test]
    fn skipped_and_compressed_entries_keep_their_current_size() {
        let mut s = fake_snapshot();
        for e in &mut s.entries { e.skip = true; }
        assert_eq!(estimate(&s, Format::Lzx), s.total_disk);
    }

    /// Real round-trip through compact.exe. Skips the assertion on systems
    /// where the WOF driver is unavailable, but still exercises the call.
    #[cfg(windows)]
    #[test]
    fn wof_roundtrip_on_a_temp_file() {
        let p = std::env::temp_dir().join(format!("zf_compact_{}.txt", std::process::id()));
        let line = "The quick brown fox jumps over the lazy dog. ".repeat(20);
        let body = line.repeat(1200);
        std::fs::write(&p, body.as_bytes()).expect("write probe");
        let before = disk_size(&p);
        if compress_file(&p, Format::Xpress8K).is_ok() {
            let after = disk_size(&p);
            assert!(after < before, "WOF compression did not reduce allocated size");
            assert!(decompress_file(&p).is_ok());
            assert!(disk_size(&p) >= after, "decompression must restore the size");
        }
        let _ = std::fs::remove_file(&p);
    }
}
