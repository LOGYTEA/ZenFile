//! 内置压缩包插件后端。
//!
//! 策略：优先调用 7-Zip（`7z.exe`）以覆盖 rar / alz / egg / ace / cab / iso /
//! wim 等私有与镜像格式以及全部分卷卷组；7-Zip 缺失时降级到内置的纯 Rust
//! ZIP（store + deflate）与 GZip 实现。这样「插件随产品自带、不可卸载」不依赖
//! 用户机器上是否安装了第三方工具，而格式的完整覆盖由可选后端提供。
//!
//! 所有对外签名由宿主 `loader.rs` 的 C ABI 封装调用，不可随意改动。

use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// 列举与解压时的硬上限。大包只读取中央目录（通常几十 KB～几 MB），
/// 绝不把整个压缩包读进内存；这几道闸门同时挡住损坏包里的伪造长度。
const MAX_ZIP_ENTRIES: usize = 50_000;
const MAX_CENTRAL_DIR: usize = 64 << 20;
const MAX_ZIP_MEMBER: usize = 512 << 20;

/// 宿主在「设置 > 插件 > 7-Zip 路径」里指定的路径。DLL 常驻，因此
/// 这个覆盖值跨帧保留；留空则回到自动探测。
static CUSTOM_7Z: Mutex<Option<PathBuf>> = Mutex::new(None);

pub fn set_sevenzip(path: Option<PathBuf>) {
    if let Ok(mut g) = CUSTOM_7Z.lock() {
        *g = path.filter(|p| p.is_file());
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ArchiveFamily {
    Zip, SevenZip, Rar, Tar, Gzip, Bzip2, Xz, Zstd,
    Cab, Iso, Wim, Split, Other,
}

#[derive(Clone, Copy, Debug)]
pub struct FormatInfo {
    pub ext: &'static str,
    pub name: &'static str,
    pub family: ArchiveFamily,
    /// 7-Zip 是否支持创建该格式（只读格式仍可解压与浏览）。
    pub writable: bool,
}

use ArchiveFamily as F;

/// 用户列出的全部格式。组合扩展（tar.gz 等）单独列出，便于「压缩为」菜单
/// 直接选择。`writable=false` 的格式只能解压。
const FORMATS: &[FormatInfo] = &[
    FormatInfo { ext: "zip",     name: "ZIP",        family: F::Zip,      writable: true },
    FormatInfo { ext: "zipx",    name: "ZIPX",       family: F::Zip,      writable: false },
    FormatInfo { ext: "rar",     name: "RAR",        family: F::Rar,      writable: false },
    FormatInfo { ext: "7z",      name: "7-Zip",      family: F::SevenZip, writable: true },
    FormatInfo { ext: "alz",     name: "ALZip",      family: F::Other,    writable: false },
    FormatInfo { ext: "egg",     name: "EGG",        family: F::Other,    writable: false },
    FormatInfo { ext: "cab",     name: "CAB",        family: F::Cab,      writable: false },
    FormatInfo { ext: "bh",      name: "BlakHole",   family: F::Other,    writable: false },
    FormatInfo { ext: "001",     name: "分卷",        family: F::Split,    writable: false },
    FormatInfo { ext: "arj",     name: "ARJ",        family: F::Other,    writable: false },
    FormatInfo { ext: "lhz",     name: "LHA",        family: F::Other,    writable: false },
    FormatInfo { ext: "lzh",     name: "LHA",        family: F::Other,    writable: false },
    FormatInfo { ext: "rma",     name: "RMA",        family: F::Other,    writable: false },
    FormatInfo { ext: "ace",     name: "ACE",        family: F::Other,    writable: false },
    FormatInfo { ext: "arc",     name: "ARC",        family: F::Other,    writable: false },
    FormatInfo { ext: "aes",     name: "AES",        family: F::Other,    writable: false },
    FormatInfo { ext: "zpaq",    name: "ZPAQ",       family: F::Other,    writable: false },
    FormatInfo { ext: "zstd",    name: "Zstandard",  family: F::Zstd,     writable: true },
    FormatInfo { ext: "br",      name: "Brotli",     family: F::Other,    writable: false },
    FormatInfo { ext: "pea",     name: "PEA",        family: F::Other,    writable: false },
    FormatInfo { ext: "tar",     name: "TAR",        family: F::Tar,      writable: true },
    FormatInfo { ext: "gz",      name: "GZip",       family: F::Gzip,     writable: true },
    FormatInfo { ext: "tgz",     name: "TAR.GZ",     family: F::Gzip,     writable: true },
    FormatInfo { ext: "bz",      name: "BZip2",      family: F::Bzip2,    writable: true },
    FormatInfo { ext: "bz2",     name: "BZip2",      family: F::Bzip2,    writable: true },
    FormatInfo { ext: "tbz",     name: "TAR.BZ2",    family: F::Bzip2,    writable: true },
    FormatInfo { ext: "tbz2",    name: "TAR.BZ2",    family: F::Bzip2,    writable: true },
    FormatInfo { ext: "xz",      name: "XZ",         family: F::Xz,       writable: true },
    FormatInfo { ext: "txz",     name: "TAR.XZ",     family: F::Xz,       writable: true },
    FormatInfo { ext: "lzma",    name: "LZMA",       family: F::Other,    writable: false },
    FormatInfo { ext: "tlz",     name: "TAR.LZMA",   family: F::Other,    writable: false },
    FormatInfo { ext: "lz",      name: "Lzip",       family: F::Other,    writable: false },
    FormatInfo { ext: "uu",      name: "UUencode",   family: F::Other,    writable: false },
    FormatInfo { ext: "uue",     name: "UUencode",   family: F::Other,    writable: false },
    FormatInfo { ext: "xxe",     name: "XXencode",   family: F::Other,    writable: false },
    FormatInfo { ext: "z",       name: "Compress",   family: F::Other,    writable: false },
    FormatInfo { ext: "lz4",     name: "LZ4",        family: F::Other,    writable: false },
    FormatInfo { ext: "jar",     name: "JAR",        family: F::Zip,      writable: true },
    FormatInfo { ext: "war",     name: "WAR",        family: F::Zip,      writable: true },
    FormatInfo { ext: "apk",     name: "APK",        family: F::Zip,      writable: false },
    FormatInfo { ext: "ipa",     name: "IPA",        family: F::Zip,      writable: false },
    FormatInfo { ext: "xpi",     name: "XPI",        family: F::Zip,      writable: true },
    FormatInfo { ext: "deb",     name: "DEB",        family: F::Other,    writable: false },
    FormatInfo { ext: "asar",    name: "ASAR",       family: F::Other,    writable: false },
    FormatInfo { ext: "iso",     name: "ISO",        family: F::Iso,      writable: false },
    FormatInfo { ext: "img",     name: "IMG",        family: F::Iso,      writable: false },
    FormatInfo { ext: "isz",     name: "ISZ",        family: F::Iso,      writable: false },
    FormatInfo { ext: "udf",     name: "UDF",        family: F::Iso,      writable: false },
    FormatInfo { ext: "wim",     name: "WIM",        family: F::Wim,      writable: true },
    FormatInfo { ext: "bin",     name: "BIN",        family: F::Iso,      writable: false },
    FormatInfo { ext: "ioo",     name: "IOO",        family: F::Other,    writable: false },
    FormatInfo { ext: "tar.gz",  name: "TAR.GZ",     family: F::Gzip,     writable: true },
    FormatInfo { ext: "tar.bz2", name: "TAR.BZ2",    family: F::Bzip2,    writable: true },
    FormatInfo { ext: "tar.xz",  name: "TAR.XZ",     family: F::Xz,       writable: true },
    FormatInfo { ext: "tar.zst", name: "TAR.ZST",    family: F::Zstd,     writable: true },
    FormatInfo { ext: "tar.lzma",name: "TAR.LZMA",   family: F::Other,    writable: false },
];

pub fn formats() -> Vec<FormatInfo> { FORMATS.to_vec() }

fn json_escape(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}

pub fn formats_json() -> String {
    let parts: Vec<String> = FORMATS.iter().map(|f| format!(
        "{{\"ext\":\"{}\",\"name\":\"{}\",\"family\":\"{:?}\",\"writable\":{}}}",
        f.ext, json_escape(f.name), f.family, f.writable)).collect();
    format!("[{}]", parts.join(","))
}

/// 返回规范格式名（扩展名），支持 tar.gz 这类两级扩展。
fn format_of(path: &str) -> Option<String> {
    let lower = path.to_ascii_lowercase();
    let name = lower.rsplit(['/', '\\']).next().unwrap_or(&lower);
    for two in ["tar.gz", "tar.bz2", "tar.xz", "tar.zst", "tar.lzma"] {
        if name.ends_with(&format!(".{two}")) { return Some(two.to_owned()); }
    }
    let ext = name.rfind('.').map(|i| &name[i + 1..]).unwrap_or("");
    if ext.is_empty() { return None; }
    FORMATS.iter().find(|f| f.ext.eq_ignore_ascii_case(ext)).map(|f| f.ext.to_owned())
}

/// 识别分卷文件，返回 (卷组基名, 卷号)。
/// 覆盖 `.001`、`.z01/.r00/.a01`、`.part1.rar`、`.7z.001` 等。
pub fn volume_group(path: &str) -> Option<(String, u32)> {
    let lower = path.to_ascii_lowercase();
    // .partN.rar / .partNN.rar → 基名是去掉 .partN 后的完整路径
    if let Some(pos) = lower.find(".part") {
        let rest = &lower[pos + 5..];
        let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
        if !digits.is_empty() {
            if let Ok(idx) = digits.parse::<u32>() {
                let tail = &rest[digits.len()..];
                let base = format!("{}{}", &path[..pos], tail);
                if !tail.is_empty() { return Some((base, idx)); }
            }
        }
    }
    let name = lower.rsplit(['/', '\\']).next().unwrap_or(&lower);
    let dot = name.rfind('.')?;
    let tail = &name[dot + 1..];
    // 三位纯数字：.001 / .002
    if tail.len() == 3 && tail.bytes().all(|b| b.is_ascii_digit()) {
        let idx = tail.parse::<u32>().ok()?;
        if idx >= 1 { return Some((path[..path.len() - 4].to_owned(), idx)); }
    }
    // 一位字母 + 两位数字：.z01 / .r00 / .a01
    if tail.len() == 3 && matches!(tail.as_bytes()[0], b'z' | b'r' | b'a')
        && tail[1..].bytes().all(|b| b.is_ascii_digit()) {
        let idx = tail[1..].parse::<u32>().ok()?;
        return Some((path[..path.len() - 4].to_owned(), idx));
    }
    None
}

#[derive(Clone, Debug)]
pub enum ArchiveClass {
    NotArchive,
    Single(String),
    VolumePart { base: String, index: u32, format: String },
}

pub fn classify(path: &str) -> ArchiveClass {
    if let Some((base, index)) = volume_group(path) {
        let format = format_of(&base).unwrap_or_else(|| "auto".to_owned());
        return ArchiveClass::VolumePart { base, index, format };
    }
    match format_of(path) {
        Some(format) => ArchiveClass::Single(format),
        None => ArchiveClass::NotArchive,
    }
}

/// 找出分卷组的第一卷（.001 / .part1.rar / .z01 …），用于交给 7-Zip。
fn first_volume(src: &Path) -> PathBuf {
    let s = src.to_string_lossy();
    let Some((base, _)) = volume_group(&s) else { return src.to_owned() };
    let lower = s.to_ascii_lowercase();
    if lower.contains(".part") {
        // base 已经是去掉 .partN 的路径（例如 x.rar）
        return PathBuf::from(base);
    }
    for cand in [format!("{base}.001"), format!("{base}.000"),
                 format!("{base}.part1.rar"), format!("{base}.zip"),
                 format!("{base}.rar"), format!("{base}.7z"), base.clone()] {
        if Path::new(&cand).exists() { return PathBuf::from(cand); }
    }
    src.to_owned()
}

/// 删除同组的所有分卷，避免删除原文件时留下残缺卷。
fn delete_volume_group(src: &Path) {
    let s = src.to_string_lossy();
    let Some((base, _)) = volume_group(&s) else {
        let _ = std::fs::remove_file(src);
        return;
    };
    let parent = src.parent().map(Path::to_path_buf).unwrap_or_else(|| PathBuf::from("."));
    let stem = Path::new(&base).file_name().map(|x| x.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    if let Ok(rd) = std::fs::read_dir(&parent) {
        for e in rd.flatten() {
            let n = e.file_name().to_string_lossy().to_ascii_lowercase();
            if n.starts_with(&stem) && volume_group(&n).is_some() {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }
    let _ = std::fs::remove_file(src);
}

// ---------------------------------------------------------------------------
// 7-Zip 后端
// ---------------------------------------------------------------------------

pub fn sevenzip() -> Option<PathBuf> {
    if let Ok(g) = CUSTOM_7Z.lock() {
        if let Some(p) = g.as_ref() {
            if p.is_file() { return Some(p.clone()); }
        }
    }
    if let Ok(p) = std::env::var("ZENFILE_7Z") {
        let q = PathBuf::from(p);
        if q.is_file() { return Some(q); }
    }
    #[cfg(windows)]
    {
        // 发行包内随附的组件优先（tools/deploy_7zip.py 会放到 exe 同目录）。
        if let Some(dir) = std::env::current_exe().ok()
            .and_then(|p| p.parent().map(Path::to_path_buf)) {
            for exe in ["7za.exe", "7z.exe"] {
                let q = dir.join(exe);
                if q.is_file() { return Some(q); }
            }
        }
        for p in [
            r"C:\Program Files\7-Zip\7z.exe",
            r"C:\Program Files\7-Zip\7za.exe",
            r"C:\Program Files (x86)\7-Zip\7z.exe",
        ] {
            let q = PathBuf::from(p);
            if q.is_file() { return Some(q); }
        }
        if let Ok(path) = std::env::var("PATH") {
            for dir in std::env::split_paths(&path) {
                for exe in ["7z.exe", "7za.exe"] {
                    let q = dir.join(exe);
                    if q.is_file() { return Some(q); }
                }
            }
        }
    }
    None
}

#[cfg(windows)]
fn command(program: &Path) -> std::process::Command {
    use std::os::windows::process::CommandExt;
    let mut c = std::process::Command::new(program);
    // CREATE_NO_WINDOW：压缩包操作不能弹出控制台窗口。
    c.creation_flags(0x0800_0000);
    c
}

#[cfg(not(windows))]
fn command(program: &Path) -> std::process::Command {
    std::process::Command::new(program)
}

fn sevenzip_type(format: &str) -> Option<&'static str> {
    match format.to_ascii_lowercase().as_str() {
        "zip" | "zipx" | "jar" | "war" | "apk" | "ipa" | "xpi" => Some("zip"),
        "7z" => Some("7z"), "tar" => Some("tar"),
        "gz" | "tgz" | "tar.gz" => Some("gzip"),
        "bz" | "bz2" | "tbz" | "tbz2" | "tar.bz2" => Some("bzip2"),
        "xz" | "txz" | "tar.xz" => Some("xz"),
        "zstd" | "zst" | "tar.zst" => Some("zstd"),
        "wim" => Some("wim"),
        _ => None,
    }
}

/// Windows 10 1803+ 自带的 bsdtar（libarchive），零依赖覆盖 zip / 7z 读取、
/// tar 全系、gz / bz2 / xz、iso、cab 等。 rar / alz / egg / ace 仍需 7-Zip。
#[cfg(windows)]
pub fn bsdtar() -> Option<PathBuf> {
    let q = PathBuf::from(r"C:\Windows\System32\tar.exe");
    if q.is_file() { Some(q) } else { None }
}

#[cfg(not(windows))]
pub fn bsdtar() -> Option<PathBuf> { None }

/// Bandizip 控制台程序。Windows 自带的 bsdtar 编译时未带 liblzma，遇到
/// 7z / RAR / ALZ / EGG 会直接报 "LZMA codec is unsupported"；Bandizip 的
/// `bz.exe` 覆盖这些格式，探测用户已安装的程序即可，不随产品分发二进制。
#[cfg(windows)]
pub fn bandizip() -> Option<PathBuf> {
    if let Ok(p) = std::env::var("ZENFILE_BZ") {
        let q = PathBuf::from(p);
        if q.is_file() { return Some(q); }
    }
    for p in [
        r"C:\Program Files\Bandizip\bz.exe",
        r"C:\Program Files (x86)\Bandizip\bz.exe",
    ] {
        let q = PathBuf::from(p);
        if q.is_file() { return Some(q); }
    }
    if let Ok(path) = std::env::var("PATH") {
        for dir in std::env::split_paths(&path) {
            let q = dir.join("bz.exe");
            if q.is_file() { return Some(q); }
        }
    }
    None
}

#[cfg(not(windows))]
pub fn bandizip() -> Option<PathBuf> { None }

/// 当前真正生效的后端，供设置页展示。
pub fn backend() -> &'static str {
    if sevenzip().is_some() { "sevenzip" }
    else if bandizip().is_some() { "bandizip" }
    else if bsdtar().is_some() { "bsdtar" }
    else { "builtin" }
}

fn run_bz(args: &[String]) -> Result<String, String> {
    let exe = bandizip().ok_or_else(|| "未检测到 Bandizip".to_owned())?;
    let out = command(&exe).args(args).output()
        .map_err(|e| format!("启动 Bandizip 失败：{e}"))?;
    let text = format!("{}{}", String::from_utf8_lossy(&out.stdout),
                       String::from_utf8_lossy(&out.stderr));
    if !out.status.success() {
        return Err(format!("Bandizip 执行失败：{}",
                           text.trim().chars().take(400).collect::<String>()));
    }
    Ok(text)
}

/// 解析 `bz l` 的一行：`Date Time Attr Size CompSize Name`。前五列按空白
/// 切分，剩下的整段原样作为文件名（文件名允许含空格）。返回 (是否目录, 名称)。
fn bz_row(line: &str) -> Option<(bool, String)> {
    let mut rest = line.trim_start();
    let mut head: [&str; 5] = ["", "", "", "", ""];
    for slot in head.iter_mut() {
        let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
        *slot = &rest[..end];
        rest = rest[end..].trim_start();
    }
    // 表头/分隔线不是日期开头；尾部 "16 files, 8 folders" 汇总行同样以
    // 日期开头，用 time(HH:MM:SS) 与 4 字符 Attr 列把它排除掉。
    let date = head[0].as_bytes();
    if date.len() != 10 || date[4] != b'-' || date[7] != b'-' { return None; }
    if head[1].len() != 8 || !head[1].contains(':') || head[2].len() != 4 { return None; }
    let is_dir = head[2].starts_with('D');
    let name = rest.trim().trim_end_matches(['\\', '/']).to_owned();
    if name.is_empty() { return None; }
    Some((is_dir, if is_dir { format!("{name}/") } else { name }))
}

fn bandizip_names(file: &Path) -> Result<Vec<String>, String> {
    let text = run_bz(&["l".into(), arg_path(&file.to_string_lossy())])?;
    let names: Vec<String> = text.lines()
        .filter_map(bz_row)
        .map(|(_, name)| name)
        .collect();
    Ok(normalize_names(names))
}

fn bandizip_extract(src: &Path, dst: &Path, opt: &Options) -> Result<usize, String> {
    let mut args = vec!["x".into(), "-aoa".into(),
                        format!("-o:{}", dst.to_string_lossy())];
    if let Some(pw) = opt.password.as_ref().filter(|s| !s.is_empty()) {
        args.push(format!("-p:{pw}"));
    }
    args.push(arg_path(&src.to_string_lossy()));
    run_bz(&args)?;
    list(src).map(|v| v.len()).or_else(|_| Ok(count_files(dst)))
}

fn run_bsdtar(args: &[String]) -> Result<String, String> {
    let exe = bsdtar().ok_or_else(|| "系统未提供 bsdtar".to_owned())?;
    let out = command(&exe).args(args).output()
        .map_err(|e| format!("启动 bsdtar 失败：{e}"))?;
    let text = format!("{}{}", String::from_utf8_lossy(&out.stdout),
                       String::from_utf8_lossy(&out.stderr));
    if !out.status.success() {
        return Err(format!("bsdtar 执行失败：{}",
                           text.trim().chars().take(300).collect::<String>()));
    }
    Ok(text)
}

fn run_7z(args: &[String]) -> Result<String, String> {
    let exe = sevenzip().ok_or_else(|| "未检测到 7-Zip".to_owned())?;
    let out = command(&exe).args(args).output()
        .map_err(|e| format!("启动 7-Zip 失败：{e}"))?;
    let text = format!("{}{}", String::from_utf8_lossy(&out.stdout),
                       String::from_utf8_lossy(&out.stderr));
    if !out.status.success() {
        return Err(format!("7-Zip 执行失败：{}", text.trim().chars().take(400).collect::<String>()));
    }
    Ok(text)
}

/// `std::process::Command` 已经负责参数分隔，绝对不能再给路径加引号，
/// 否则 7-Zip 会把引号当成文件名的一部分。
fn arg_path(s: &str) -> String { s.to_owned() }

// ---------------------------------------------------------------------------
// 内置 ZIP（store + deflate）与 GZip 降级实现
// ---------------------------------------------------------------------------

fn read_u16(b: &[u8], i: usize) -> Option<u16> {
    Some(u16::from_le_bytes([*b.get(i)?, *b.get(i + 1)?]))
}
fn read_u32(b: &[u8], i: usize) -> Option<u32> {
    Some(u32::from_le_bytes([*b.get(i)?, *b.get(i + 1)?, *b.get(i + 2)?, *b.get(i + 3)?]))
}

struct ZipEntry {
    name: String,
    method: u16,
    comp: u32,
    uncomp: u32,
    local: u32,
}

/// 解析中央目录。`start` 是中央目录在 `data` 内的起始偏移（整块读取时为 0，
/// 兼容内存缓冲区时指向 EOCD 记录的偏移）。只遍历固定数量的目录项。
fn parse_central_dir(data: &[u8], start: usize, count: usize) -> Vec<ZipEntry> {
    let mut pos = start;
    let mut out = Vec::new();
    for _ in 0..count.min(MAX_ZIP_ENTRIES) {
        if read_u32(data, pos) != Some(0x0201_4b50) { break; }
        let method = read_u16(data, pos + 10).unwrap_or(0);
        let comp = read_u32(data, pos + 20).unwrap_or(0);
        let uncomp = read_u32(data, pos + 24).unwrap_or(0);
        let nlen = read_u16(data, pos + 28).unwrap_or(0) as usize;
        let xlen = read_u16(data, pos + 30).unwrap_or(0) as usize;
        let clen = read_u16(data, pos + 32).unwrap_or(0) as usize;
        let local = read_u32(data, pos + 42).unwrap_or(0);
        let ns = pos + 46;
        let name = String::from_utf8_lossy(
            data.get(ns..ns + nlen).unwrap_or(&[])).into_owned();
        out.push(ZipEntry { name, method, comp, uncomp, local });
        let next = pos.saturating_add(46 + nlen + xlen + clen);
        if next <= pos { break; }
        pos = next;
        if pos >= data.len() { break; }
    }
    out
}

/// 内存缓冲区版本，供写入后的自测与内建 GZip 路径复用。
fn zip_entries(data: &[u8]) -> Result<Vec<ZipEntry>, String> {
    // EOCD 固定 22 字节，无注释时签名恰好位于 len-22；范围必须包含它。
    let eocd = (0..=data.len().saturating_sub(22)).rev()
        .find(|&i| read_u32(data, i) == Some(0x0605_4b50))
        .ok_or_else(|| "不是有效的 ZIP 文件（未找到 EOCD）".to_owned())?;
    let count = read_u32(data, eocd + 10).unwrap_or(0) as usize;
    let start = read_u32(data, eocd + 16).unwrap_or(0) as usize;
    Ok(parse_central_dir(data, start, count))
}

/// 只读 ZIP 的尾部（EOCD 最多 22 + 65535 字节）与中央目录。旧实现把整个
/// 文件 `std::fs::read` 进内存，打开几 GB 的包会瞬间吃掉同等大小的内存，
/// 并且从文件末尾逐字节倒扫找 EOCD，界面会长时间卡死。
fn zip_central_dir(path: &Path) -> Result<Vec<ZipEntry>, String> {
    let mut f = File::open(path).map_err(|e| format!("读取压缩包失败：{e}"))?;
    let len = f.metadata().map_err(|e| format!("读取压缩包信息失败：{e}"))?.len() as usize;
    if len < 22 { return Err("不是有效的 ZIP 文件（文件过短）".to_owned()); }
    let tail_len = (22 + 65535).min(len);
    f.seek(SeekFrom::End(-(tail_len as i64)))
        .map_err(|e| format!("定位 ZIP 尾部失败：{e}"))?;
    let mut tail = vec![0u8; tail_len];
    f.read_exact(&mut tail).map_err(|e| format!("读取 ZIP 尾部失败：{e}"))?;
    let eocd = (0..=tail_len.saturating_sub(22)).rev()
        .find(|&i| read_u32(&tail, i) == Some(0x0605_4b50))
        .ok_or_else(|| "不是有效的 ZIP 文件（未找到 EOCD）".to_owned())?;
    let count = read_u32(&tail, eocd + 10).unwrap_or(0) as usize;
    let cd_off = read_u32(&tail, eocd + 16).unwrap_or(0) as usize;
    let cd_size = read_u32(&tail, eocd + 12).unwrap_or(0) as usize;
    // Zip64 的哨兵值交给外部后端，内建解析器只处理 32 位偏移。
    if count == 0xFFFF || cd_off == 0xFFFF_FFFF || cd_size == 0xFFFF_FFFF {
        return Err("Zip64 需要外部后端".to_owned());
    }
    if cd_size > MAX_CENTRAL_DIR {
        return Err("ZIP 中央目录过大".to_owned());
    }
    // 自解压包 / 前置数据：EOCD 里的偏移是相对「ZIP 数据起点」的，
    // 直接用它 seek 会落在前缀数据里，读出的目录全是乱码，界面就成了空包。
    let eocd_abs = len - tail_len + eocd;
    let base = eocd_abs.saturating_sub(cd_off.saturating_add(cd_size));
    if base > u32::MAX as usize {
        return Err("ZIP 前置数据过大，需要外部后端".to_owned());
    }
    let real_off = base.saturating_add(cd_off);
    if real_off.saturating_add(cd_size) > len {
        return Err("ZIP 中央目录越界".to_owned());
    }
    f.seek(SeekFrom::Start(real_off as u64))
        .map_err(|e| format!("定位 ZIP 中央目录失败：{e}"))?;
    let mut cd = vec![0u8; cd_size];
    f.read_exact(&mut cd).map_err(|e| format!("读取 ZIP 中央目录失败：{e}"))?;
    let mut entries = parse_central_dir(&cd, 0, count);
    // 条目里的 local header 偏移同样是相对 ZIP 数据起点的。
    if base > 0 {
        for e in &mut entries { e.local = e.local.saturating_add(base as u32); }
    }
    Ok(entries)
}

fn zip_extract(src: &Path, dst: &Path, opt: &Options) -> Result<usize, String> {
    let entries = zip_central_dir(src)?;
    let mut f = File::open(src).map_err(|e| format!("读取压缩包失败：{e}"))?;
    let mut n = 0usize;
    for e in entries {
        if e.name.ends_with('/') || e.name.ends_with('\\') { continue; }
        // 防目录穿越：拒绝绝对路径与 .. 段。
        if e.name.contains("..") || e.name.starts_with('/') || e.name.contains(':') { continue; }
        if e.comp as usize > MAX_ZIP_MEMBER || e.uncomp as usize > MAX_ZIP_MEMBER {
            return Err("ZIP 条目过大，已跳过以保证内存安全".to_owned());
        }
        f.seek(SeekFrom::Start(e.local as u64))
            .map_err(|x| format!("定位 ZIP 条目失败：{x}"))?;
        let mut head = [0u8; 30];
        f.read_exact(&mut head).map_err(|x| format!("读取 ZIP 条目头失败：{x}"))?;
        if read_u32(&head, 0) != Some(0x0403_4b50) { continue; }
        let name_len = read_u16(&head, 26).unwrap_or(0) as usize;
        let extra_len = read_u16(&head, 28).unwrap_or(0) as usize;
        let start = (e.local as u64)
            .saturating_add(30 + name_len as u64 + extra_len as u64);
        f.seek(SeekFrom::Start(start))
            .map_err(|x| format!("定位 ZIP 数据失败：{x}"))?;
        let mut raw = vec![0u8; e.comp as usize];
        f.read_exact(&mut raw).map_err(|x| format!("读取 ZIP 数据失败：{x}"))?;
        let bytes: Vec<u8> = match e.method {
            0 => raw,
            8 => {
                let mut dec = flate2::read::DeflateDecoder::new(&raw[..]);
                let mut out = Vec::with_capacity((e.uncomp as usize).min(1 << 20));
                dec.read_to_end(&mut out).map_err(|x| format!("deflate 解压失败：{x}"))?;
                out
            }
            _ => return Err(format!("不支持的 ZIP 压缩方法 {}", e.method)),
        };
        let target = dst.join(&e.name);
        if target.exists() && !opt.overwrite { continue; }
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).map_err(|x| format!("创建目录失败：{x}"))?;
        }
        std::fs::write(&target, bytes).map_err(|x| format!("写入失败：{x}"))?;
        n += 1;
    }
    Ok(n)
}

/// 把目录递归展开成 (磁盘路径, ZIP 内相对路径) 列表。
fn collect_items(items: &[PathBuf], prefix: &str,
                 out: &mut Vec<(PathBuf, String)>) {
    for p in items {
        let name = p.file_name().map(|x| x.to_string_lossy().into_owned())
            .unwrap_or_else(|| "item".to_owned());
        let rel = if prefix.is_empty() { name.clone() }
                  else { format!("{prefix}/{name}") };
        if p.is_dir() {
            let mut children = Vec::new();
            if let Ok(rd) = std::fs::read_dir(p) {
                children.extend(rd.flatten().map(|e| e.path()));
            }
            children.sort();
            collect_items(&children, &rel, out);
        } else {
            out.push((p.clone(), rel));
        }
    }
}

fn zip_write(dst: &Path, entries: &[(PathBuf, String)], opt: &Options) -> Result<usize, String> {
    let mut central: Vec<u8> = Vec::new();
    let mut body: Vec<u8> = Vec::new();
    let mut offsets: Vec<u32> = Vec::new();
    let mut crcs: Vec<u32> = Vec::new();
    let mut comps: Vec<u32> = Vec::new();
    let mut uncomps: Vec<u32> = Vec::new();
    let level = flate2::Compression::new((opt.level.min(9) as u32).max(1));

    for (path, rel) in entries {
        let raw = std::fs::read(path).map_err(|e| format!("读取 {rel} 失败：{e}"))?;
        let crc = crc32fast::hash(&raw);
        let mut enc = flate2::write::DeflateEncoder::new(Vec::new(), level);
        enc.write_all(&raw).map_err(|e| format!("压缩 {rel} 失败：{e}"))?;
        let packed = enc.finish().map_err(|e| format!("压缩 {rel} 失败：{e}"))?;
        // deflate 反而更大时退回 store，避免小文件膨胀。
        let (method, payload) = if packed.len() < raw.len() {
            (8u16, packed)
        } else { (0u16, raw.clone()) };
        let offset = body.len() as u32;
        offsets.push(offset);
        crcs.push(crc);
        comps.push(payload.len() as u32);
        uncomps.push(raw.len() as u32);
        let nb = rel.as_bytes();
        body.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        body.extend_from_slice(&20u16.to_le_bytes()); // version needed
        body.extend_from_slice(&0x0800u16.to_le_bytes()); // UTF-8 文件名
        body.extend_from_slice(&method.to_le_bytes());
        body.extend_from_slice(&0u16.to_le_bytes()); // time
        body.extend_from_slice(&0u16.to_le_bytes()); // date
        body.extend_from_slice(&crc.to_le_bytes());
        body.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        body.extend_from_slice(&(raw.len() as u32).to_le_bytes());
        body.extend_from_slice(&(nb.len() as u16).to_le_bytes());
        body.extend_from_slice(&0u16.to_le_bytes()); // extra
        body.extend_from_slice(nb);
        body.extend_from_slice(&payload);

        central.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes()); // version made by
        central.extend_from_slice(&20u16.to_le_bytes()); // version needed
        central.extend_from_slice(&0x0800u16.to_le_bytes());
        central.extend_from_slice(&method.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&crc.to_le_bytes());
        central.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        central.extend_from_slice(&(raw.len() as u32).to_le_bytes());
        central.extend_from_slice(&(nb.len() as u16).to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes()); // extra
        central.extend_from_slice(&0u16.to_le_bytes()); // comment
        central.extend_from_slice(&0u16.to_le_bytes()); // disk
        central.extend_from_slice(&0u16.to_le_bytes()); // internal attrs
        central.extend_from_slice(&0u32.to_le_bytes()); // external attrs
        central.extend_from_slice(&offset.to_le_bytes());
        central.extend_from_slice(nb);
    }
    if entries.is_empty() { return Err("没有可压缩的文件".to_owned()); }
    let cd_off = body.len() as u32;
    let cd_len = central.len() as u32;
    body.extend_from_slice(&central);
    body.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    body.extend_from_slice(&0u16.to_le_bytes());
    body.extend_from_slice(&0u16.to_le_bytes());
    body.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    body.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    body.extend_from_slice(&cd_len.to_le_bytes());
    body.extend_from_slice(&cd_off.to_le_bytes());
    body.extend_from_slice(&0u16.to_le_bytes());
    let _ = (offsets, crcs, comps, uncomps);
    if let Some(parent) = dst.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("创建目录失败：{e}"))?;
    }
    std::fs::write(dst, body).map_err(|e| format!("写入压缩包失败：{e}"))?;
    Ok(entries.len())
}

fn gz_extract(src: &Path, dst: &Path, opt: &Options) -> Result<usize, String> {
    let f = std::fs::File::open(src).map_err(|e| format!("打开失败：{e}"))?;
    let mut dec = flate2::read::GzDecoder::new(f);
    let mut out = Vec::new();
    dec.read_to_end(&mut out).map_err(|e| format!("GZip 解压失败：{e}"))?;
    let name = src.file_stem().map(|x| x.to_string_lossy().into_owned())
        .unwrap_or_else(|| "output".to_owned());
    let target = dst.join(name);
    if target.exists() && !opt.overwrite { return Ok(0); }
    std::fs::create_dir_all(dst).map_err(|e| format!("创建目录失败：{e}"))?;
    std::fs::write(&target, out).map_err(|e| format!("写入失败：{e}"))?;
    Ok(1)
}

fn gz_write(items: &[PathBuf], dst: &Path, opt: &Options) -> Result<usize, String> {
    let src = items.first().ok_or_else(|| "GZip 只能压缩单个文件".to_owned())?;
    let raw = std::fs::read(src).map_err(|e| format!("读取失败：{e}"))?;
    let mut enc = flate2::write::GzEncoder::new(
        Vec::new(), flate2::Compression::new((opt.level.min(9) as u32).max(1)));
    enc.write_all(&raw).map_err(|e| format!("压缩失败：{e}"))?;
    let packed = enc.finish().map_err(|e| format!("压缩失败：{e}"))?;
    std::fs::write(dst, packed).map_err(|e| format!("写入失败：{e}"))?;
    Ok(1)
}

// ---------------------------------------------------------------------------
// 对外操作
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct Options {
    pub delete_after: bool,
    pub overwrite: bool,
    pub password: Option<String>,
    pub level: u8,
}

impl Default for Options {
    fn default() -> Self {
        Self { delete_after: false, overwrite: false, password: None, level: 5 }
    }
}

fn need_7z() -> String {
    "该格式需要外部后端：请安装 7-Zip（设置 > 插件 > 7-Zip 路径 指定 7z.exe）"
        .to_owned()
        + "或 Bandizip（自动探测 bz.exe），也可运行 tools/deploy_7zip.py 把 7za.exe 放入发行目录。"
        + "当前系统 bsdtar 与内置 ZIP/GZ 均不可用。"
}

fn normalize_names<I: IntoIterator<Item = String>>(names: I) -> Vec<String> {
    // 目录条目的尾斜杠必须保留：它是「显式空目录」的唯一标记。若在这里
    // 去掉，"空目录/" 会和宿主由子路径推导出的目录同名，界面出现重复项。
    // 同名条目按「目录形态优先」合并，避免不同后端给出 "foo" / "foo/" 两种
    // 写法时产生两行。
    let mut merged: std::collections::BTreeMap<String, bool> =
        std::collections::BTreeMap::new();
    for s in names {
        let t = s.trim().replace('\\', "/");
        if t.is_empty() || t.starts_with("bsdtar:") || t.starts_with("tar:") { continue; }
        let is_dir = t.ends_with('/');
        let body = t.trim_matches('/');
        if body.is_empty() { continue; }
        merged.entry(body.to_owned()).and_modify(|d| *d |= is_dir).or_insert(is_dir);
    }
    merged.into_iter()
        .map(|(k, is_dir)| if is_dir { format!("{k}/") } else { k })
        .collect()
}

fn sevenzip_names(file: &Path) -> Result<Vec<String>, String> {
    let text = run_7z(&[
        "l".into(), "-slt".into(), "-y".into(), arg_path(&file.to_string_lossy()),
    ])?;
    let self_name = file.file_name()
        .map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let mut out = Vec::new();
    for line in text.lines() {
        if let Some(rest) = line.trim().strip_prefix("Path = ") {
            // -slt 的第一条 Path 是压缩包自身，不是内部条目。
            if rest == self_name && out.is_empty() { continue; }
            out.push(rest.to_owned());
        }
    }
    Ok(normalize_names(out))
}

fn bsdtar_names(file: &Path) -> Result<Vec<String>, String> {
    let text = run_bsdtar(&["-tf".into(), arg_path(&file.to_string_lossy())])?;
    Ok(normalize_names(text.lines().map(|s| s.to_owned())))
}

/// 列举取「最全的一份」结果：内建 ZIP 只解析到 1 条、或 bsdtar 因缺
/// LZMA 解码失败时，继续问后续后端，而不是把残缺结果当成整个压缩包返回。
/// 全部失败才给出明确中文错误，宿主据此显示提示而不是空白虚拟目录。
pub fn list(src: &Path) -> Result<Vec<String>, String> {
    let file = first_volume(src);
    let ext = format_of(&file.to_string_lossy()).unwrap_or_default();
    let zip_like = matches!(ext.as_str(),
        "zip" | "zipx" | "jar" | "war" | "apk" | "ipa" | "xpi" | "asar");
    let mut best: Vec<String> = Vec::new();
    let mut errs: Vec<String> = Vec::new();

    if zip_like {
        match zip_central_dir(&file) {
            Ok(v) if !v.is_empty() => {
                best = normalize_names(v.into_iter().map(|e| e.name));
                // 结果完整时不再起外部进程：大 APK 可省掉一整轮列举。
                if best.len() > 1 { return Ok(best); }
            }
            Ok(_) => errs.push("内建解析器未找到条目".to_owned()),
            Err(e) => errs.push(e),
        }
    }
    // 覆盖能力从强到弱；已拿到 >1 条就停止，避免对同一大包重复列举。
    if best.len() <= 1 && sevenzip().is_some() {
        match sevenzip_names(&file) {
            Ok(v) if v.len() > best.len() => best = v,
            Ok(_) => {}
            Err(e) => errs.push(e),
        }
    }
    if best.len() <= 1 && bandizip().is_some() {
        match bandizip_names(&file) {
            Ok(v) if v.len() > best.len() => best = v,
            Ok(_) => {}
            Err(e) => errs.push(e),
        }
    }
    if best.len() <= 1 && bsdtar().is_some() {
        match bsdtar_names(&file) {
            Ok(v) if v.len() > best.len() => best = v,
            Ok(_) => {}
            Err(e) => errs.push(e),
        }
    }
    if !best.is_empty() { return Ok(best); }
    if !zip_like && sevenzip().is_none() && bandizip().is_none() && ext == "gz" {
        return Ok(vec![file.file_stem().map(|x| x.to_string_lossy().into_owned())
            .unwrap_or_else(|| "content".to_owned())]);
    }
    let name = file.file_name().unwrap_or_default().to_string_lossy();
    Err(match errs.last() {
        Some(e) => format!("无法读取 {name}：{e}（可安装 7-Zip 或 Bandizip）"),
        None => format!("无法读取 {name}：压缩包为空或格式不受支持（可安装 7-Zip 或 Bandizip）"),
    })
}

pub fn extract(src: &Path, dst: &Path, opt: &Options) -> Result<usize, String> {
    std::fs::create_dir_all(dst).map_err(|e| format!("创建目标目录失败：{e}"))?;
    let file = first_volume(src);
    let ext = format_of(&file.to_string_lossy()).unwrap_or_default();
    let n = match ext.as_str() {
        "zip" | "zipx" | "jar" | "war" | "apk" | "ipa" | "xpi" | "asar" => {
            // 内置 ZIP 能处理绝大多数常见包；加密包或 Zip64 交给 7-Zip。
            match zip_extract(&file, dst, opt) {
                Ok(n) => n,
                Err(inner) => {
                    if sevenzip().is_some() { sevenzip_extract(&file, dst, opt)? }
                    else if bandizip().is_some() { bandizip_extract(&file, dst, opt)? }
                    else { return Err(inner); }
                }
            }
        }
        "gz" | "tgz" | "tar.gz" => {
            if sevenzip().is_some() {
                let n = sevenzip_extract(&file, dst, opt)?;
                // 7-Zip 解 .tar.gz 会先产出 .tar，再展开一次。
                expand_tar_in(dst)?;
                n
            } else if bsdtar().is_some() {
                // bsdtar 直接展开 tar.gz / tgz / 单文件 gz。
                run_bsdtar(&[
                    "-xf".into(), arg_path(&file.to_string_lossy()),
                    "-C".into(), arg_path(&dst.to_string_lossy()),
                ])?;
                count_files(dst)
            } else { gz_extract(&file, dst, opt)? }
        }
        _ => {
            if sevenzip().is_some() {
                sevenzip_extract(&file, dst, opt)?
            } else if bandizip().is_some() {
                bandizip_extract(&file, dst, opt)?
            } else if bsdtar().is_some() {
                run_bsdtar(&[
                    "-xf".into(), arg_path(&file.to_string_lossy()),
                    "-C".into(), arg_path(&dst.to_string_lossy()),
                ])?;
                count_files(dst)
            } else {
                return Err(need_7z());
            }
        }
    };
    if opt.delete_after {
        if volume_group(&src.to_string_lossy()).is_some() { delete_volume_group(src); }
        else { let _ = std::fs::remove_file(src); }
    }
    Ok(n)
}

fn expand_tar_in(dir: &Path) -> Result<(), String> {
    let tars: Vec<PathBuf> = std::fs::read_dir(dir).ok()
        .map(|rd| rd.flatten().map(|e| e.path())
            .filter(|p| p.extension().map(|x| x.eq_ignore_ascii_case("tar")).unwrap_or(false))
            .collect()).unwrap_or_default();
    for tar in tars {
        let out = tar.with_extension("");
        let _ = std::fs::create_dir_all(&out);
        let _ = run_7z(&["x".into(), "-y".into(),
            format!("-o{}", out.to_string_lossy()), arg_path(&tar.to_string_lossy())]);
        let _ = std::fs::remove_file(tar);
    }
    Ok(())
}

fn sevenzip_extract(src: &Path, dst: &Path, opt: &Options) -> Result<usize, String> {
    let mut args = vec![
        "x".into(), "-y".into(),
        format!("-o{}", dst.to_string_lossy()),
    ];
    if let Some(pw) = opt.password.as_ref().filter(|s| !s.is_empty()) {
        args.push(format!("-p{pw}"));
    }
    args.push(arg_path(&src.to_string_lossy()));
    run_7z(&args)?;
    // 用条目清单给出可靠计数，失败时退回统计目标目录。
    list(src).map(|v| v.len()).or_else(|_| Ok(count_files(dst)))
}

fn count_files(dir: &Path) -> usize {
    let mut n = 0usize;
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            if e.path().is_dir() { n += count_files(&e.path()); } else { n += 1; }
        }
    }
    n
}

pub fn compress(items: &[PathBuf], dst: &Path, format: &str,
                opt: &Options) -> Result<usize, String> {
    if items.is_empty() { return Err("没有选中可压缩的项目".to_owned()); }
    let f = format.to_ascii_lowercase();
    let mut entries = Vec::new();
    collect_items(items, "", &mut entries);
    let n = match f.as_str() {
        "zip" | "zipx" | "jar" | "war" | "xpi" => {
            if sevenzip().is_some() && opt.password.as_ref().is_some_and(|s| !s.is_empty()) {
                sevenzip_compress(items, dst, "zip", opt)?
            } else { zip_write(dst, &entries, opt)? }
        }
        "gz" | "tgz" | "tar.gz" => {
            if entries.len() > 1 || items.iter().any(|p| p.is_dir()) {
                if sevenzip().is_some() {
                    sevenzip_compress(items, dst, "gzip", opt)?
                } else if bsdtar().is_some() {
                    let mut args = vec!["-a".into(), "-cf".into(),
                                       arg_path(&dst.to_string_lossy())];
                    for it in items { args.push(arg_path(&it.to_string_lossy())); }
                    run_bsdtar(&args)?;
                    entries.len()
                } else { return Err(need_7z()); }
            } else { gz_write(items, dst, opt)? }
        }
        _ => {
            if sevenzip().is_some() {
                let ty = sevenzip_type(&f).ok_or_else(|| format!("暂不支持创建 {f} 格式"))?;
                sevenzip_compress(items, dst, ty, opt)?
            } else if bsdtar().is_some() {
                let mut args = vec!["-a".into(), "-cf".into(),
                                   arg_path(&dst.to_string_lossy())];
                for it in items { args.push(arg_path(&it.to_string_lossy())); }
                run_bsdtar(&args)?;
                let mut n = 0usize;
                for p in items { if p.is_dir() { n += count_files(p) + 1; } else { n += 1; } }
                n
            } else {
                return Err(need_7z());
            }
        }
    };
    if opt.delete_after {
        for p in items {
            if p.is_dir() { let _ = std::fs::remove_dir_all(p); }
            else { let _ = std::fs::remove_file(p); }
        }
    }
    Ok(n)
}

fn sevenzip_compress(items: &[PathBuf], dst: &Path, ty: &str,
                     opt: &Options) -> Result<usize, String> {
    let mut args = vec![
        "a".into(), "-y".into(), format!("-t{ty}"),
        format!("-mx{}", opt.level.min(9)),
    ];
    if let Some(pw) = opt.password.as_ref().filter(|s| !s.is_empty()) {
        args.push(format!("-p{pw}"));
    }
    args.push(arg_path(&dst.to_string_lossy()));
    for p in items { args.push(arg_path(&p.to_string_lossy())); }
    run_7z(&args)?;
    let mut n = 0usize;
    for p in items { if p.is_dir() { n += count_files(p) + 1; } else { n += 1; } }
    Ok(n)
}

pub fn capabilities_json() -> String {
    let seven = sevenzip().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
    let bz = bandizip().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
    let bs = bsdtar().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
    format!(
        "{{\"sevenzip\":\"{}\",\"bandizip\":\"{}\",\"bsdtar\":\"{}\",\"backend\":\"{}\",\"builtin\":[\"zip\",\"gz\"],\"formats\":{},\"volumes\":true}}",
        json_escape(&seven), json_escape(&bz), json_escape(&bs), backend(), FORMATS.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: &[&str] = &[
        "zip", "zipx", "rar", "7z", "alz", "egg", "cab", "bh", "001", "arj",
        "lhz", "lzh", "rma", "ace", "arc", "aes", "zpaq", "zstd", "br", "pea",
        "tar", "gz", "tgz", "bz", "bz2", "tbz", "tbz2", "xz", "txz", "lzma",
        "tlz", "lz", "uu", "uue", "xxe", "z", "lz4", "jar", "war", "apk",
        "ipa", "xpi", "deb", "asar", "iso", "img", "isz", "udf", "wim", "bin",
        "ioo", "tar.gz", "tar.bz2", "tar.xz", "tar.zst", "tar.lzma",
    ];

    #[test]
    fn every_requested_extension_is_registered() {
        for ext in ALL {
            assert!(FORMATS.iter().any(|f| f.ext == *ext), "缺少格式: {ext}");
        }
    }

    #[test]
    fn volume_detection() {
        assert_eq!(volume_group(r"C:\a\pack.001"), Some((r"C:\a\pack".into(), 1)));
        assert_eq!(volume_group(r"C:\a\pack.7z.002"), Some((r"C:\a\pack.7z".into(), 2)));
        assert_eq!(volume_group(r"C:\a\pack.z01"), Some((r"C:\a\pack".into(), 1)));
        assert_eq!(volume_group(r"C:\a\pack.part01.rar"), Some((r"C:\a\pack.rar".into(), 1)));
        assert_eq!(volume_group(r"C:\a\normal.txt"), None);
    }

    #[test]
    fn classify_distinguishes_single_and_volume() {
        assert_eq!(format_of("A.ZIP").as_deref(), Some("zip"));
        assert_eq!(format_of("a.tar.gz").as_deref(), Some("tar.gz"));
        assert!(matches!(classify("x.txt"), ArchiveClass::NotArchive));
        assert!(matches!(classify("x.rar"), ArchiveClass::Single(_)));
        assert!(matches!(classify("x.7z.001"),
            ArchiveClass::VolumePart { index: 1, .. }));
    }

    fn tmp(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("zf_arc_{}_{name}", std::process::id()))
    }

    #[test]
    fn zip_round_trip_store_and_deflate() {
        let dir = tmp("zip");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("src/sub")).unwrap();
        // 可压缩文本强制 deflate；短随机串会退回 store。
        std::fs::write(dir.join("src/hello.txt"), b"hello ".repeat(200)).unwrap();
        std::fs::write(dir.join("src/sub/short.bin"), b"\x01\x02\x03").unwrap();
        let zip = dir.join("out.zip");
        let n = compress(&[dir.join("src")], &zip, "zip", &Options::default()).unwrap();
        assert_eq!(n, 2);
        assert_eq!(list(&zip).unwrap().len(), 2);
        let out = dir.join("out");
        let n2 = extract(&zip, &out, &Options::default()).unwrap();
        assert_eq!(n2, 2);
        assert_eq!(std::fs::read(out.join("src/hello.txt")).unwrap(), b"hello ".repeat(200));
        assert_eq!(std::fs::read(out.join("src/sub/short.bin")).unwrap(), b"\x01\x02\x03");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn gz_round_trip() {
        let dir = tmp("gz");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("payload.txt");
        std::fs::write(&src, b"zenfile gzip payload").unwrap();
        let gz = dir.join("payload.txt.gz");
        assert_eq!(gz_write(std::slice::from_ref(&src), &gz, &Options::default()).unwrap(), 1);
        let out = dir.join("out");
        assert_eq!(gz_extract(&gz, &out, &Options::default()).unwrap(), 1);
        assert_eq!(std::fs::read(out.join("payload.txt")).unwrap(), b"zenfile gzip payload");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn bandizip_rows_keep_names_with_spaces_and_mark_directories() {
        let file = bz_row("2026-10-19 12:50:31 A___      1308773      1183564 03_提交结果\\RRR_res.csv")
            .expect("file row");
        assert_eq!(file, (false, "03_提交结果\\RRR_res.csv".to_owned()));
        let spaced = bz_row("2026-11-06 23:13:13 ____          300          241 my folder\\a b c.txt")
            .expect("spaced file name");
        assert_eq!(spaced.1, "my folder\\a b c.txt");
        let dir = bz_row("2026-11-06 23:13:13 D___            0            0 00_说明文档")
            .expect("directory row");
        assert_eq!(dir, (true, "00_说明文档/".to_owned()));
        let dir_slash = bz_row("2026-11-06 23:13:13 D___            0            0 root\\")
            .expect("directory row with trailing slash");
        assert_eq!(dir_slash, (true, "root/".to_owned()));
        // tar.gz 里 CompSize 可以是 -1，不能被当成解析失败。
        assert!(bz_row("1970-01-01 08:00:00 ____            7           -1 root\\dir0\\f0.txt").is_some());
        // 表头、分隔线、汇总行必须全部跳过。
        for junk in [
            "      Date  Time    Attr         Size     CompSize Name",
            "------------------- ---- ------------ ------------ ----------",
            "2026-10-19 14:02:58          94864585      1183564 16 files, 8 folders",
            "bz 8.0(Beta,x64) - Bandizip console tool.",
            "Listing archive: C:\\x\\a.7z",
        ] {
            assert!(bz_row(junk).is_none(), "must ignore: {junk}");
        }
    }

    #[test]
    fn bandizip_normalisation_matches_archive_view() {
        let names = vec![
            "root\\a.txt/".to_owned(),          // 目录形态
            "root\\sub\\b.txt".to_owned(),     // 反斜杠 + 含空格
            "root\\sub\\c d.txt".to_owned(),
        ];
        let v = normalize_names(names);
        assert!(v.contains(&"root/a.txt/".to_owned()), "directory keeps its trailing slash");
        assert!(v.contains(&"root/sub/b.txt".to_owned()));
        assert!(v.contains(&"root/sub/c d.txt".to_owned()));
    }
}
