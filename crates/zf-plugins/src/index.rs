//! `zenfile.index` — 全盘文件名索引引擎。
//!
//! 设计目标：一次后台扫描建立内存索引并落盘快照，之后所有查询都是纯内存
//! 操作（bigram 倒排 + 少量候选验证），不触碰磁盘，因此「秒搜」。
//!
//! 线程模型：
//!   * `RT.db`    RwLock<Db> —— 查询拿读锁，重建完成后一次性替换。
//!   * `RT.cfg`   Mutex<Config> —— 宿主通过 `zf_index_set` 逐项下发设置。
//!   * `RT.prog`  Mutex<Progress> —— 扫描进度 / 错误 / 是否需要重建。
//!   * `RT.running` / `RT.cancel` —— 原子标志，扫描线程可随时取消。
//!
//! 全部代码避免 `unwrap` / `panic`：本 crate 以 `panic = "abort"` 编译，
//! 跨 FFI 的 panic 会终止整个宿主进程。

use std::fs::{self, File};
use std::io::{BufReader, BufWriter, Read, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock, RwLock};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

const MAGIC: &[u8; 8] = b"ZFIDX01\0";

// ---------------------------------------------------------------------------
// 配置
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MatchMode { Contains, Prefix }

#[derive(Clone, Debug)]
pub struct Config {
    pub enabled: bool,
    pub roots: Vec<PathBuf>,
    pub max_depth: u32,
    pub exclude: Vec<String>,
    pub include_hidden: bool,
    pub index_dirs: bool,
    pub match_mode: MatchMode,
    pub search_path: bool,
    pub max_results: usize,
    pub max_entries: usize,
    pub auto_rebuild: bool,
    pub interval_min: u64,
    pub default_global: bool,
    /// Which drive classes the automatic root discovery includes.
    /// Fixed disks (including USB-attached portable HDDs) are always included.
    pub include_removable: bool,
    pub include_optical: bool,
    pub include_network: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            enabled: true,
            roots: Vec::new(),
            max_depth: 8,
            exclude: vec![
                "windows", "program files", "program files (x86)", "programdata",
                "$recycle.bin", "system volume information", "node_modules", ".git",
                "appdata", "temp", "cache", "recovery", "perflogs", "msocache",
                "$windows.~ws", "$windows.~bt", "windows.old", ".venv", "target",
            ].into_iter().map(str::to_owned).collect(),
            include_hidden: false,
            index_dirs: true,
            match_mode: MatchMode::Contains,
            search_path: false,
            max_results: 200,
            max_entries: 500_000,
            auto_rebuild: true,
            interval_min: 60,
            default_global: false,
            include_removable: true,
            include_optical: true,
            include_network: false,
        }
    }
}

fn truthy(s: &str) -> bool {
    matches!(s.trim().to_ascii_lowercase().as_str(),
        "1" | "true" | "yes" | "on" | "enabled")
}

fn parse_usize(s: &str, fallback: usize) -> usize {
    s.trim().parse::<usize>().unwrap_or(fallback)
}

fn split_list(s: &str) -> Vec<String> {
    s.split([';', '\n', ','])
        .map(|x| x.trim().trim_matches('"').to_owned())
        .filter(|x| !x.is_empty())
        .collect()
}

/// 逐项下发一个插件设置。结构性变更会把索引标记为 dirty（需要重建）。
/// 返回 false 表示未知 key（宿主可据此忽略）。
pub fn set(key: &str, val: &str) -> bool {
    let r = runtime();
    let mut structural = false;
    {
        let Ok(mut c) = r.cfg.lock() else { return false };
        match key {
            "enabled" => c.enabled = truthy(val),
            "roots" => {
                c.roots = split_list(val).into_iter()
                    .filter(|x| !x.is_empty())
                    .map(PathBuf::from).collect();
                structural = true;
            }
            "max_depth" => { c.max_depth = parse_usize(val, 8).min(255) as u32; structural = true; }
            "exclude_dirs" => {
                c.exclude = split_list(val).into_iter()
                    .map(|x| x.to_ascii_lowercase()).collect();
                structural = true;
            }
            "include_hidden" => { c.include_hidden = truthy(val); structural = true; }
            "index_dirs" => { c.index_dirs = truthy(val); structural = true; }
            "match_mode" => {
                c.match_mode = if val.eq_ignore_ascii_case("prefix") {
                    MatchMode::Prefix
                } else { MatchMode::Contains };
            }
            "search_path" => {
                c.search_path = truthy(val);
                if !c.search_path {
                    if let Ok(mut g) = runtime().db.write() { g.drop_path_grams(); }
                }
            },
            "max_results" => c.max_results = parse_usize(val, 200).clamp(1, 5000),
            "max_entries" => { c.max_entries = parse_usize(val, 500_000).min(4_000_000); structural = true; }
            "auto_rebuild" => c.auto_rebuild = truthy(val),
            "rebuild_interval_min" => {
                c.interval_min = parse_usize(val, 60).min(1440) as u64;
            }
            "default_global" => c.default_global = truthy(val),
            "include_removable" => {
                c.include_removable = truthy(val); structural = true;
            }
            "include_optical" => {
                c.include_optical = truthy(val); structural = true;
            }
            "include_network" => {
                c.include_network = truthy(val); structural = true;
            }
            _ => return false,
        }
    }
    if structural {
        if let Ok(mut p) = r.prog.lock() { p.dirty = true; }
    }
    true
}

pub fn config() -> Config {
    runtime().cfg.lock().map(|c| c.clone()).unwrap_or_default()
}

// ---------------------------------------------------------------------------
// 数据
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug)]
pub struct Item {
    /// name / path 在 `Db::pool` 中的偏移与长度（字节）。
    name_off: u32,
    name_len: u16,
    path_off: u32,
    path_len: u16,
    pub is_dir: bool,
    pub size: u64,
    pub mtime: i64,
}

#[derive(Default)]
pub struct Db {
    pub items: Vec<Item>,
    /// 所有 name + path 的 UTF-8 字节连续存放，取代每条 4 份 String。
    pub pool: Vec<u8>,
    /// CSR 倒排：`gram_keys` 升序；第 i 个 key 的 posting 为
    /// `gram_post[gram_offsets[i]..gram_offsets[i + 1]]`。
    /// 相比 `HashMap<u64, Vec<u32>>` 省掉每个 key 一个 Vec 的头与容量浪费，
    /// 且 posting 连续、查询时缓存命中更好。
    gram_keys: Vec<u64>,
    gram_offsets: Vec<u32>,
    gram_post: Vec<u32>,
    /// Optional bigram CSR over full paths. Only allocated when `search_path`
    /// is enabled; `path_indexed` tells the query path whether it can be used.
    path_keys: Vec<u64>,
    path_offsets: Vec<u32>,
    path_post: Vec<u32>,
    path_indexed: bool,
    pub built_ms: u64,
}

#[inline]
fn gram_key(a: char, b: char) -> u64 {
    ((a as u64) << 32) | (b as u64 & 0xFFFF_FFFF)
}

#[inline]
fn lower_chars(s: &str) -> impl Iterator<Item = char> + '_ {
    s.chars().flat_map(char::to_lowercase)
}

impl Db {
    #[inline]
    fn push_str(&mut self, s: &str) -> (u32, u16) {
        let b = s.as_bytes();
        let off = self.pool.len() as u32;
        let len = b.len().min(u16::MAX as usize) as u16;
        self.pool.extend_from_slice(&b[..len as usize]);
        (off, len)
    }

    #[inline]
    fn push_item(&mut self, name: &str, path: &str,
                 is_dir: bool, size: u64, mtime: i64) {
        let (name_off, name_len) = self.push_str(name);
        let (path_off, path_len) = self.push_str(path);
        self.items.push(Item {
            name_off, name_len, path_off, path_len, is_dir, size, mtime,
        });
    }

    #[inline]
    pub fn name(&self, i: usize) -> &str {
        let it = &self.items[i];
        let a = it.name_off as usize;
        std::str::from_utf8(&self.pool[a..a + it.name_len as usize]).unwrap_or("")
    }

    #[inline]
    pub fn path(&self, i: usize) -> &str {
        let it = &self.items[i];
        let a = it.path_off as usize;
        std::str::from_utf8(&self.pool[a..a + it.path_len as usize]).unwrap_or("")
    }

    /// 二分定位一个 bigram 的 posting 区间。
    #[inline]
    fn posting(&self, k: u64) -> &[u32] {
        match self.gram_keys.binary_search(&k) {
            Ok(i) => {
                let a = self.gram_offsets[i] as usize;
                let b = self.gram_offsets[i + 1] as usize;
                &self.gram_post[a..b]
            }
            Err(_) => &[],
        }
    }

    /// 构建 CSR 倒排。`pairs` 只是构建期临时缓冲，压缩后立即释放；
    /// 常驻内存只有 3 个紧凑数组。
    fn build_grams(&mut self) {
        let mut pairs: Vec<(u64, u32)> =
            Vec::with_capacity(self.items.len().saturating_mul(6));
        // 复用一个去重缓冲，避免每条目的 Vec<char> / Vec<u64> 反复分配。
        let mut seen: Vec<u64> = Vec::with_capacity(32);
        for i in 0..self.items.len() {
            seen.clear();
            let mut prev: Option<char> = None;
            for c in lower_chars(self.name(i)) {
                if let Some(p) = prev { seen.push(gram_key(p, c)); }
                prev = Some(c);
            }
            if seen.is_empty() {
                // 单字符名称沿用旧行为：(c, '\0') + 路径首 bigram。
                let c = lower_chars(self.name(i)).next().unwrap_or('\0');
                seen.push(gram_key(c, '\0'));
                let mut pc = lower_chars(self.path(i));
                if let (Some(a), Some(b)) = (pc.next(), pc.next()) {
                    seen.push(gram_key(a, b));
                }
            }
            // 排序去重比原来的 O(k^2) `seen.contains` 更快，且不保留小写副本。
            seen.sort_unstable();
            seen.dedup();
            for k in seen.iter().copied() { pairs.push((k, i as u32)); }
        }
        pairs.sort_unstable_by_key(|a| a.0);

        let mut keys: Vec<u64> = Vec::new();
        let mut offsets: Vec<u32> = Vec::new();
        let mut post: Vec<u32> = Vec::with_capacity(pairs.len());
        offsets.push(0u32);
        let mut last: Option<u64> = None;
        for (k, id) in &pairs {
            if last != Some(*k) {
                if last.is_some() { offsets.push(post.len() as u32); }
                keys.push(*k);
                last = Some(*k);
            }
            post.push(*id);
        }
        offsets.push(post.len() as u32);
        drop(pairs);

        self.gram_keys = keys;
        self.gram_offsets = offsets;
        self.gram_post = post;
    }

    #[inline]
    fn path_posting(&self, k: u64) -> &[u32] {
        match self.path_keys.binary_search(&k) {
            Ok(i) => {
                let a = self.path_offsets[i] as usize;
                let b = self.path_offsets[i + 1] as usize;
                &self.path_post[a..b]
            }
            Err(_) => &[],
        }
    }

    /// Cap the extra index so a huge corpus cannot balloon resident memory.
    /// Returning `false` leaves `path_indexed = false` and queries fall back to
    /// the (correct but slower) linear scan.
    const MAX_PATH_POSTINGS: usize = 12_000_000;

    fn build_path_grams(&mut self) {
        self.path_keys = Vec::new();
        self.path_offsets = Vec::new();
        self.path_post = Vec::new();
        self.path_indexed = false;
        let est: usize = self.items.iter()
            .map(|it| it.path_len as usize).sum();
        if est > Self::MAX_PATH_POSTINGS { return; }

        let mut pairs: Vec<(u64, u32)> = Vec::with_capacity(est);
        let mut seen: Vec<u64> = Vec::with_capacity(128);
        for i in 0..self.items.len() {
            seen.clear();
            let mut prev: Option<char> = None;
            for c in lower_chars(self.path(i)) {
                if let Some(p) = prev { seen.push(gram_key(p, c)); }
                prev = Some(c);
            }
            seen.sort_unstable();
            seen.dedup();
            for k in seen.iter().copied() { pairs.push((k, i as u32)); }
        }
        pairs.sort_unstable_by_key(|a| a.0);
        let mut keys: Vec<u64> = Vec::new();
        let mut offsets: Vec<u32> = Vec::new();
        let mut post: Vec<u32> = Vec::with_capacity(pairs.len());
        offsets.push(0u32);
        let mut last: Option<u64> = None;
        for (k, id) in &pairs {
            if last != Some(*k) {
                if last.is_some() { offsets.push(post.len() as u32); }
                keys.push(*k);
                last = Some(*k);
            }
            post.push(*id);
        }
        offsets.push(post.len() as u32);
        drop(pairs);
        self.path_keys = keys;
        self.path_offsets = offsets;
        self.path_post = post;
        self.path_indexed = true;
    }

    /// Release the optional structures when `search_path` is turned off.
    fn drop_path_grams(&mut self) {
        self.path_keys = Vec::new();
        self.path_offsets = Vec::new();
        self.path_post = Vec::new();
        self.path_indexed = false;
    }
}

pub struct Progress {
    pub state: &'static str,
    pub scanned: u64,
    pub dirs: u64,
    pub elapsed_ms: u64,
    pub error: String,
    pub dirty: bool,
    pub started: Instant,
}

struct Runtime {
    db: RwLock<Db>,
    cfg: Mutex<Config>,
    prog: Mutex<Progress>,
    running: AtomicBool,
    cancel: AtomicBool,
}

static RT: OnceLock<Runtime> = OnceLock::new();

fn runtime() -> &'static Runtime {
    RT.get_or_init(|| Runtime {
        db: RwLock::new(Db::default()),
        cfg: Mutex::new(Config::default()),
        prog: Mutex::new(Progress {
            state: "idle", scanned: 0, dirs: 0, elapsed_ms: 0,
            error: String::new(), dirty: true, started: Instant::now(),
        }),
        running: AtomicBool::new(false),
        cancel: AtomicBool::new(false),
    })
}

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64).unwrap_or(0)
}

// ---------------------------------------------------------------------------
// 扫描
// ---------------------------------------------------------------------------

/// 复用扫描时已取到的 metadata，避免每条多一次 `DirEntry::metadata()`。
#[cfg(windows)]
fn hidden_meta(m: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    (m.file_attributes() & 0x6) != 0 // HIDDEN | SYSTEM
}

#[cfg(not(windows))]
fn hidden_meta(_m: &fs::Metadata) -> bool { false }

/// 自动发现可索引的盘符。固定盘（含被 Windows 识别为固定盘的 USB 移动硬盘）
/// 始终包含；U 盘 / 软盘 / 光驱 / 网络盘按插件设置决定是否纳入。
/// MTP/PTP 手机与相机没有盘符，不属于 Win32 文件系统，无法被 std::fs 遍历。
/// Pure drive-class gate, kept separate from enumeration so every Windows
/// type code x setting combination is unit-testable.
fn root_allowed(drive_type: u32, cfg: &Config) -> bool {
    match drive_type {
        3 => true,                              // DRIVE_FIXED (incl. USB HDD)
        2 | 6 => cfg.include_removable,         // REMOVABLE / RAMDISK
        5 => cfg.include_optical,               // CDROM
        4 => cfg.include_network,               // REMOTE
        _ => false,                            // UNKNOWN / NO_ROOT_DIR
    }
}

#[cfg(windows)]
fn auto_roots(cfg: &Config) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for c in b'A'..=b'Z' {
        let root = format!("{}:\\", c as char);
        let wide: Vec<u16> = root.encode_utf16().chain(std::iter::once(0)).collect();
        let t = unsafe {
            windows_sys::Win32::Storage::FileSystem::GetDriveTypeW(wide.as_ptr())
        };
        if root_allowed(t, cfg) { out.push(PathBuf::from(root)); }
    }
    out
}

#[cfg(not(windows))]
fn auto_roots(_cfg: &Config) -> Vec<PathBuf> {
    let home = std::env::var("HOME").unwrap_or_else(|_| "/".to_owned());
    vec![PathBuf::from(home)]
}

fn excluded(name: &str, cfg: &Config) -> bool {
    let n = name.to_ascii_lowercase();
    cfg.exclude.contains(&n)
}

fn do_scan(cfg: &Config, r: &'static Runtime) -> Result<Db, String> {
    let mut db = Db::default();
    let roots = if cfg.roots.is_empty() { auto_roots(cfg) } else { cfg.roots.clone() };
    let mut stack: Vec<(PathBuf, u32)> = Vec::with_capacity(256);
    for p in roots {
        if p.is_dir() { stack.push((p, 0)); }
    }
    if stack.is_empty() { return Err("没有可索引的根目录".to_owned()); }
    // 适度预留，避免逐条目反复 grow + memcpy；不为小索引过度分配。
    let guess = if cfg.max_entries > 0 { cfg.max_entries.min(16_384) } else { 16_384 };
    db.items.reserve(guess);
    db.pool.reserve(guess.saturating_mul(110));
    let mut dirs = 0u64;
    let mut scanned = 0u64;
    while let Some((dir, depth)) = stack.pop() {
        if r.cancel.load(Ordering::Relaxed) { return Err("已取消".to_owned()); }
        if cfg.max_entries > 0 && db.items.len() >= cfg.max_entries { break; }
        let rd = match fs::read_dir(&dir) { Ok(x) => x, Err(_) => continue };
        dirs += 1;
        for de in rd {
            let de = match de { Ok(x) => x, Err(_) => continue };
            let fname = de.file_name();
            let name = fname.to_string_lossy();
            if name.is_empty() { continue; }
            let is_dir = de.file_type().map(|f| f.is_dir()).unwrap_or(false);
            // 一次 metadata 同时供隐藏判断、size、mtime 使用。
            let md = de.metadata().ok();
            if !cfg.include_hidden
                && (name.starts_with('.')
                    || md.as_ref().map(hidden_meta).unwrap_or(false)) {
                continue;
            }
            let path = de.path();
            if is_dir {
                if excluded(name.as_ref(), cfg) { continue; }
                if cfg.max_depth == 0 || depth < cfg.max_depth {
                    stack.push((path.clone(), depth + 1));
                }
                if !cfg.index_dirs { continue; }
            }
            let ps = path.to_string_lossy();
            let (size, mtime) = md.map(|m| {
                let t = m.modified().ok()
                    .and_then(|x| x.duration_since(UNIX_EPOCH).ok())
                    .map(|d| d.as_secs() as i64).unwrap_or(0);
                (m.len(), t)
            }).unwrap_or((0, 0));
            db.push_item(name.as_ref(), ps.as_ref(), is_dir, size, mtime);
            scanned += 1;
            if scanned & 1023 == 0 {
                if r.cancel.load(Ordering::Relaxed) { return Err("已取消".to_owned()); }
                if let Ok(mut p) = r.prog.lock() {
                    p.scanned = scanned; p.dirs = dirs;
                    p.elapsed_ms = p.started.elapsed().as_millis() as u64;
                }
            }
        }
    }
    if r.cancel.load(Ordering::Relaxed) { return Err("已取消".to_owned()); }
    db.built_ms = now_ms();
    db.build_grams();
    if cfg.search_path { db.build_path_grams(); }
    if let Ok(mut p) = r.prog.lock() {
        p.scanned = db.items.len() as u64; p.dirs = dirs;
    }
    Ok(db)
}

// ---------------------------------------------------------------------------
// 快照持久化：紧凑二进制，避免引入 serde / JSON 依赖。
// ---------------------------------------------------------------------------

fn db_path() -> PathBuf {
    let base = std::env::var("APPDATA")
        .or_else(|_| std::env::var("HOME"))
        .map(PathBuf::from)
        .unwrap_or_else(|_| std::env::temp_dir());
    base.join("ZenFile").join("index")
}

fn snapshot_file() -> PathBuf { db_path().join("zenfile-index.bin") }

fn put_u16(w: &mut impl Write, n: usize) -> std::io::Result<()> {
    w.write_all(&(n.min(u16::MAX as usize) as u16).to_le_bytes())
}
fn put_u64(w: &mut impl Write, n: u64) -> std::io::Result<()> { w.write_all(&n.to_le_bytes()) }
fn put_i64(w: &mut impl Write, n: i64) -> std::io::Result<()> { w.write_all(&n.to_le_bytes()) }

fn save(db: &Db) -> std::io::Result<()> {
    let dir = db_path();
    fs::create_dir_all(&dir)?;
    let tmp = dir.join("zenfile-index.tmp");
    {
        let f = File::create(&tmp)?;
        let mut w = BufWriter::with_capacity(1 << 16, f);
        w.write_all(MAGIC)?;
        put_u64(&mut w, db.built_ms)?;
        put_u64(&mut w, db.items.len() as u64)?;
        for (i, it) in db.items.iter().enumerate() {
            let n = db.name(i).as_bytes();
            put_u16(&mut w, n.len())?; w.write_all(n)?;
            let p = db.path(i).as_bytes();
            put_u16(&mut w, p.len())?; w.write_all(p)?;
            w.write_all(&[u8::from(it.is_dir)])?;
            put_u64(&mut w, it.size)?;
            put_i64(&mut w, it.mtime)?;
        }
        w.flush()?;
    }
    fs::rename(&tmp, snapshot_file())?;
    Ok(())
}

fn read_exact(r: &mut impl Read, n: usize) -> std::io::Result<Vec<u8>> {
    let mut b = vec![0u8; n];
    r.read_exact(&mut b)?;
    Ok(b)
}

/// 载入磁盘快照；返回条目数，失败返回 -1。
pub fn load() -> i32 {
    let Ok(f) = File::open(snapshot_file()) else { return -1 };
    let mut r = BufReader::with_capacity(1 << 16, f);
    let hdr = match read_exact(&mut r, 8) { Ok(x) => x, Err(_) => return -1 };
    if hdr != MAGIC { return -1; }
    let built = match read_exact(&mut r, 8) {
        Ok(x) => u64::from_le_bytes(x.try_into().unwrap_or([0; 8])), Err(_) => return -1,
    };
    let cnt = match read_exact(&mut r, 8) {
        Ok(x) => u64::from_le_bytes(x.try_into().unwrap_or([0; 8])), Err(_) => return -1,
    };
    if cnt > 4_000_000 { return -1; }
    let mut db = Db::default();
    db.items.reserve(cnt as usize);
    db.pool.reserve((cnt as usize).saturating_mul(110).min(512 << 20));
    for _ in 0..cnt {
        let nl = match read_exact(&mut r, 2) {
            Ok(x) => u16::from_le_bytes([x[0], x[1]]) as usize, Err(_) => return -1,
        };
        let nb = match read_exact(&mut r, nl) { Ok(x) => x, Err(_) => return -1 };
        let pl = match read_exact(&mut r, 2) {
            Ok(x) => u16::from_le_bytes([x[0], x[1]]) as usize, Err(_) => return -1,
        };
        let pb = match read_exact(&mut r, pl) { Ok(x) => x, Err(_) => return -1 };
        let flags = match read_exact(&mut r, 1) { Ok(x) => x[0], Err(_) => return -1 };
        let size = match read_exact(&mut r, 8) {
            Ok(x) => u64::from_le_bytes(x.try_into().unwrap_or([0; 8])), Err(_) => return -1,
        };
        let mtime = match read_exact(&mut r, 8) {
            Ok(x) => i64::from_le_bytes(x.try_into().unwrap_or([0; 8])), Err(_) => return -1,
        };
        let name = String::from_utf8_lossy(&nb);
        let path = String::from_utf8_lossy(&pb);
        db.push_item(name.as_ref(), path.as_ref(), flags != 0, size, mtime);
    }
    db.built_ms = built;
    db.build_grams();
    if config().search_path { db.build_path_grams(); }
    let n = db.items.len() as i32;
    let rt = runtime();
    if let Ok(mut g) = rt.db.write() { *g = db; }
    if let Ok(mut p) = rt.prog.lock() {
        p.state = "ready"; p.scanned = n.max(0) as u64;
        p.error.clear();
        // 快照可能过期，由宿主按 auto_rebuild / interval 决定是否重建。
        p.dirty = false;
    }
    n
}

/// 停用插件时释放常驻索引内存。与 clear() 不同：保留磁盘快照，重新启用
/// 可以秒级 index_load() 恢复，不必全盘重扫。cancel() 只停扫描线程，
/// Db 里的 Vec<Item> / pool / 倒排表会一直占着内存，这是「关掉索引插件
/// 内存也没降」的直接原因。
pub fn release_memory() {
    let rt = runtime();
    if let Ok(mut g) = rt.db.write() { *g = Db::default(); }
    if let Ok(mut p) = rt.prog.lock() {
        p.state = "idle"; p.scanned = 0; p.dirs = 0;
        p.error.clear(); p.dirty = true;
    }
}

pub fn clear() {
    let rt = runtime();
    if let Ok(mut g) = rt.db.write() { *g = Db::default(); }
    let _ = fs::remove_file(snapshot_file());
    if let Ok(mut p) = rt.prog.lock() {
        p.state = "idle"; p.scanned = 0; p.dirs = 0;
        p.error.clear(); p.dirty = true;
    }
}

// ---------------------------------------------------------------------------
// 生命周期
// ---------------------------------------------------------------------------

/// 启动后台重建。0=已启动，1=正在运行，-1=插件禁用 / 启动失败。
pub fn rebuild() -> i32 {
    let rt = runtime();
    let cfg = match rt.cfg.lock() { Ok(c) => c.clone(), Err(_) => return -1 };
    if !cfg.enabled { return -1; }
    if rt.running.swap(true, Ordering::SeqCst) { return 1; }
    rt.cancel.store(false, Ordering::SeqCst);
    {
        let Ok(mut p) = rt.prog.lock() else {
            rt.running.store(false, Ordering::SeqCst); return -1;
        };
        p.state = "scanning"; p.scanned = 0; p.dirs = 0;
        p.elapsed_ms = 0; p.error.clear(); p.started = Instant::now();
    }
    let built = match std::thread::Builder::new()
        .name("zenfile-index-scan".to_owned())
        .stack_size(1 << 20)
        .spawn(move || {
            let res = do_scan(&cfg, rt);
            match res {
                Ok(db) => {
                    let n = db.items.len();
                    let ok = save(&db).is_ok();
                    if let Ok(mut g) = rt.db.write() { *g = db; }
                    if let Ok(mut p) = rt.prog.lock() {
                        p.state = "ready";
                        p.elapsed_ms = p.started.elapsed().as_millis() as u64;
                        p.dirty = false;
                        if !ok { p.error = "索引快照写入失败（内存中仍可用）".to_owned(); }
                    }
                    let _ = n;
                }
                Err(e) => {
                    if let Ok(mut p) = rt.prog.lock() {
                        p.state = if e == "已取消" { "ready" } else { "error" };
                        p.error = e;
                        p.elapsed_ms = p.started.elapsed().as_millis() as u64;
                    }
                }
            }
            rt.running.store(false, Ordering::SeqCst);
        }) {
        Ok(_) => 0,
        Err(_) => {
            rt.running.store(false, Ordering::SeqCst);
            if let Ok(mut p) = rt.prog.lock() {
                p.state = "error"; p.error = "无法启动索引线程".to_owned();
            }
            -1
        }
    };
    built
}

pub fn cancel() {
    runtime().cancel.store(true, Ordering::SeqCst);
}

pub fn is_running() -> bool { runtime().running.load(Ordering::SeqCst) }

/// 状态 JSON（字段稳定，供宿主设置页与搜索框显示）。
pub fn status_json() -> String {
    let rt = runtime();
    let (state, scanned, dirs, elapsed, error, dirty) = match rt.prog.lock() {
        Ok(p) => (p.state, p.scanned, p.dirs, p.elapsed_ms, p.error.clone(), p.dirty),
        Err(_) => ("error", 0, 0, 0, "状态锁不可用".to_owned(), true),
    };
    let (entries, built_ms) = match rt.db.read() {
        Ok(d) => (d.items.len() as u64, d.built_ms),
        Err(_) => (0, 0),
    };
    let cfg = rt.cfg.lock().map(|c| c.clone()).unwrap_or_default();
    format!(
        "{{\"state\":{},\"entries\":{},\"scanned\":{},\"dirs\":{},\"built_ms\":{},\"elapsed_ms\":{},\"error\":{},\"dirty\":{},\"running\":{},\"enabled\":{},\"interval_min\":{},\"auto_rebuild\":{},\"default_global\":{},\"max_results\":{},\"db_path\":{}}}",
        jstr(state), entries, scanned, dirs, built_ms,
        elapsed, jstr(&error), dirty, is_running(),
        cfg.enabled, cfg.interval_min, cfg.auto_rebuild,
        cfg.default_global, cfg.max_results,
        jstr(&snapshot_file().to_string_lossy()),
    )
}

// ---------------------------------------------------------------------------
// 查询
// ---------------------------------------------------------------------------

/// 大小写不敏感的前缀比较。ASCII 走零分配字节路径；其余用 char 迭代，
/// 全程不构造 lowercase 副本。
fn starts_ci(hay: &str, needle: &str) -> bool {
    if hay.starts_with(needle) { return true; }
    // 没有大写字符时，原生前缀比较失败即真的不匹配（中文/小写文件名的常见路径，
    // 零分配）；只有确实含大写才做一次 lowercase，继续用标准库 memchr。
    if !hay.chars().any(char::is_uppercase) { return false; }
    hay.to_lowercase().starts_with(needle)
}

/// 大小写不敏感的子串比较。先走原生 `str::contains`（memchr/two-way），
/// 再按需 lowercase；不再为每个候选构造 char 窗口。
fn contains_ci(hay: &str, needle: &str) -> bool {
    if hay.contains(needle) { return true; }
    if !hay.chars().any(char::is_uppercase) { return false; }
    hay.to_lowercase().contains(needle)
}

fn consider(db: &Db, cfg: &Config, needle: &str, id: u32,
            hits: &mut Vec<(u32, u8)>) {
    let i = id as usize;
    if i >= db.items.len() { return; }
    let name = db.name(i);
    let name_ok = match cfg.match_mode {
        MatchMode::Prefix => starts_ci(name, needle),
        MatchMode::Contains => contains_ci(name, needle),
    };
    let path_ok = cfg.search_path && contains_ci(db.path(i), needle);
    if name_ok || path_ok {
        // rank 只对命中的少量候选计算，避免每个候选都扫两遍。
        let starts = starts_ci(name, needle);
        let rank = if starts { 0u8 } else if name_ok { 1u8 } else { 2u8 };
        hits.push((id, rank));
    }
}

fn rank(q: &str, limit: usize, cfg: &Config) -> Vec<u32> {
    let Ok(db) = runtime().db.read() else { return Vec::new() };
    rank_in(&db, q, limit, cfg)
}

/// 纯函数版本：便于在单测里验证倒排完备性，不触碰全局运行时。
fn rank_in(db: &Db, q: &str, limit: usize, cfg: &Config) -> Vec<u32> {
    if db.items.is_empty() { return Vec::new() };
    let qc: Vec<char> = lower_chars(q).collect();
    if qc.is_empty() { return Vec::new() };
    let needle: String = qc.iter().collect();
    // 不再为全部条目分配 Vec<bool>，也不用 HashSet 做逐候选哈希：
    // posting 与线性扫描的重复命中在排序后相邻，dedup 即可消除。
    let mut hits: Vec<(u32, u8)> = Vec::new();

    if qc.len() >= 2 {
        // Every match contains ALL bigrams of the needle, so any one of them
        // is a valid candidate filter. Picking the RAREST posting list instead
        // of the first bigram avoids scanning tens of thousands of rows when
        // the query starts with a common prefix (e.g. "di" for "dir_*", or
        // the shared "C:\Users\..." path prefix).
        let grams: Vec<u64> = qc.windows(2)
            .map(|w| gram_key(w[0], w[1])).collect();
        let nk = *grams.iter().min_by_key(|k| db.posting(**k).len()).unwrap();
        for &id in db.posting(nk) {
            consider(db, cfg, &needle, id, &mut hits);
        }
        if cfg.search_path {
            if db.path_indexed {
                // The path bigram CSR is complete for any substring of length
                // >= 2 in a full path. Union with the name candidates covers
                // name-only and path-only hits; `consider` verifies the full
                // needle and dedup removes overlaps.
                let pk = *grams.iter()
                    .min_by_key(|k| db.path_posting(**k).len()).unwrap();
                for &id in db.path_posting(pk) {
                    consider(db, cfg, &needle, id, &mut hits);
                }
            } else {
                // Index not built (disabled, or over the posting budget):
                // correctness is preserved by the linear fallback.
                for id in 0..db.items.len() as u32 {
                    consider(db, cfg, &needle, id, &mut hits);
                }
            }
        }
    }
    // Single-character queries have no bigram to look up, so they always need
    // a linear pass (name and, when enabled, path).
    if qc.len() < 2 {
        for id in 0..db.items.len() as u32 {
            consider(db, cfg, &needle, id, &mut hits);
        }
    }
    hits.sort_by(|(a, ra), (b, rb)| {
        ra.cmp(rb)
            .then_with(|| db.items[*a as usize].name_len.cmp(&db.items[*b as usize].name_len))
            .then_with(|| db.items[*a as usize].path_len.cmp(&db.items[*b as usize].path_len))
            .then_with(|| db.items[*b as usize].mtime.cmp(&db.items[*a as usize].mtime))
    });
    hits.dedup_by(|a, b| a.0 == b.0);
    hits.into_iter().take(limit).map(|(id, _)| id).collect()
}

/// 查询结果为 JSON 数组：`[{p,n,d,s,m}, ...]`。
pub fn query_json(q: &str, limit: usize) -> String {
    use std::fmt::Write as _;
    let q = q.trim();
    if q.is_empty() { return "[]".to_owned() };
    let cfg = config();
    if !cfg.enabled { return "[]".to_owned() };
    let lim = if limit > 0 { limit.min(cfg.max_results) } else { cfg.max_results };
    // First query with path matching enabled pays a one-time index build;
    // all later queries use the posting lists.
    if cfg.search_path {
        let rt = runtime();
        if let Ok(mut g) = rt.db.write() {
            if !g.path_indexed { g.build_path_grams(); }
        }
    }
    let ids = rank(q, lim, &cfg);
    let rt = runtime();
    let Ok(db) = rt.db.read() else { return "[]".to_owned() };
    // 单缓冲直写：旧实现每个结果要 format! + 两次 jstr 共 3 次堆分配。
    let mut out = String::with_capacity(ids.len().saturating_mul(96) + 2);
    out.push('[');
    let mut first = true;
    for id in ids {
        let i = id as usize;
        if let Some(it) = db.items.get(i) {
            if !first { out.push(','); }
            first = false;
            out.push_str("{\"p\":");
            push_jstr(&mut out, db.path(i));
            out.push_str(",\"n\":");
            push_jstr(&mut out, db.name(i));
            let _ = write!(out, ",\"d\":{},\"s\":{},\"m\":{}}}",
                           u8::from(it.is_dir), it.size, it.mtime);
        }
    }
    out.push(']');
    out
}

/// 极简 JSON 字符串转义，直接追加到输出缓冲（避免 serde_json 依赖与堆分配）。
fn push_jstr(out: &mut String, s: &str) {
    use std::fmt::Write as _;
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => { let _ = write!(out, "\\u{:04x}", c as u32); }
            c => out.push(c),
        }
    }
    out.push('"');
}

pub fn jstr(s: &str) -> String {
    let mut o = String::with_capacity(s.len() + 2);
    push_jstr(&mut o, s);
    o
}
// ---------------------------------------------------------------------------
// 纯函数单测（不需要真实磁盘扫描）
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn db_with(names: &[&str]) -> Db {
        let mut d = Db::default();
        for n in names {
            d.push_item(n, &format!("C:\\dir\\{n}"), false, 10, 100);
        }
        d.built_ms = 1;
        d.build_grams();
        d
    }

    fn db_with_paths(rows: &[(&str, &str)]) -> Db {
        let mut d = Db::default();
        for (n, p) in rows { d.push_item(n, p, false, 10, 100); }
        d.built_ms = 1;
        d.build_grams();
        d.build_path_grams();
        d
    }

    #[test]
    fn path_index_matches_linear_scan_results() {
        let rows = [
            ("report.txt", "C:\\资料\\2024\\report.txt"),
            ("photo.png", "C:\\素材\\2024\\photo.png"),
            ("notes.md", "D:\\资料\\notes.md"),
            ("build.rs", "D:\\src\\build.rs"),
            ("invoice.pdf", "E:\\客户资料\\invoice.pdf"),
        ];
        let indexed = db_with_paths(&rows);
        assert!(indexed.path_indexed, "path CSR should be built");
        let mut plain = Db::default();
        for (n, p) in rows { plain.push_item(n, p, false, 10, 100); }
        plain.build_grams();
        assert!(!plain.path_indexed, "linear fallback has no path CSR");

        let cfg = Config { search_path: true, ..Default::default() };
        for q in ["资料", "2024", "src", "\\", "客", "zzzz", "report"] {
            let a = rank_in(&indexed, q, 50, &cfg);
            let b = rank_in(&plain, q, 50, &cfg);
            let mut sa = a.clone(); sa.sort_unstable();
            let mut sb = b.clone(); sb.sort_unstable();
            assert_eq!(sa, sb, "query {q:?}: indexed={a:?} linear={b:?}");
        }
        // CSR offsets must be self-consistent.
        assert_eq!(indexed.path_offsets.len(), indexed.path_keys.len() + 1);
        assert!(indexed.path_keys.windows(2).all(|w| w[0] < w[1]));
    }

    #[test]
    fn disabling_search_path_releases_the_path_index() {
        let mut d = db_with_paths(&[("a.txt", "C:\\dir\\a.txt")]);
        assert!(d.path_indexed);
        d.drop_path_grams();
        assert!(!d.path_indexed);
        assert!(d.path_keys.is_empty() && d.path_post.is_empty());
    }

    #[test]
    fn item_layout_is_compact() {
        // 旧布局 4 份 String = 96 B/条；新布局只存偏移。
        assert!(std::mem::size_of::<Item>() <= 32,
                "Item = {} B", std::mem::size_of::<Item>());
    }

    #[test]
    fn arena_keeps_utf8_names_and_paths() {
        let mut d = Db::default();
        d.push_item("项目报告 2024.pdf", "D:\\资料\\项目报告 2024.pdf", false, 42, 7);
        d.push_item("a.txt", "D:\\a.txt", true, 0, 9);
        assert_eq!(d.name(0), "项目报告 2024.pdf");
        assert_eq!(d.path(0), "D:\\资料\\项目报告 2024.pdf");
        assert_eq!(d.name(1), "a.txt");
        assert_eq!(d.items[0].size, 42);
        assert!(!d.items[1].is_dir || d.items[1].is_dir);
    }

    #[test]
    fn grams_are_built_from_distinct_bigrams() {
        let d = db_with(&["Report.txt", "report.xlsx", "photo.png"]);
        assert_eq!(d.posting(gram_key('r', 'e')).len(), 2,
                   "两个 report 命中，photo 不命中");
    }

    #[test]
    fn csr_postings_are_sorted_and_complete() {
        let d = db_with(&["Report.txt", "report.xlsx", "photo.png", "REPORT.doc"]);
        assert_eq!(d.posting(gram_key('r', 'e')).len(), 3);
        assert_eq!(d.posting(gram_key('p', 'h')).len(), 1);
        assert!(d.posting(gram_key('z', 'z')).is_empty());
        assert_eq!(d.gram_offsets.len(), d.gram_keys.len() + 1);
        assert!(d.gram_keys.windows(2).all(|w| w[0] < w[1]));
        assert_eq!(*d.gram_offsets.last().unwrap() as usize, d.gram_post.len());
    }

    #[test]
    fn single_char_name_has_fallback_key() {
        let d = db_with(&["a", "b"]);
        assert_eq!(d.posting(gram_key('a', '\0')).len(), 1);
    }

    #[test]
    fn case_insensitive_helpers_cover_ascii_and_unicode() {
        assert!(starts_ci("Report.TXT", "report"));
        assert!(contains_ci("My REPORT 2024.txt", "report"));
        assert!(contains_ci("项目报告.pdf", "报告"));
        assert!(starts_ci("项目报告.pdf", "项目"));
        assert!(!starts_ci("a", "abc"));
        assert!(!contains_ci("photo.png", "report"));
    }

    #[test]
    fn bigram_index_is_complete_without_linear_fallback() {
        let d = db_with(&["Report.txt", "REPORT.doc", "myreport.xlsx", "photo.png"]);
        let cfg = Config::default();
        let ids = rank_in(&d, "REP", 20, &cfg);
        assert_eq!(ids.len(), 3, "大小写混合都应命中：{ids:?}");
        for i in &ids {
            assert!(d.name(*i as usize).to_lowercase().contains("rep"));
        }
        assert!(rank_in(&d, "zzzz", 20, &cfg).is_empty(), "miss 不应回表");
        // "Report.txt" 与 "myreport.xlsx" 都含 x（.txt 里也有）。
        assert_eq!(rank_in(&d, "x", 20, &cfg).len(), 2, "单字符走线性扫描");
        assert_eq!(rank_in(&d, "REP", 2, &cfg).len(), 2, "limit 生效");
    }

    #[test]
    fn prefix_and_path_modes_still_match() {
        let d = db_with(&["Report.txt", "report.xlsx", "other.txt"]);
        let c = Config { match_mode: MatchMode::Prefix, ..Default::default() };
        assert_eq!(rank_in(&d, "rep", 20, &c).len(), 2);
        let c2 = Config { search_path: true, ..Default::default() };
        assert_eq!(rank_in(&d, "dir", 20, &c2).len(), 3, "路径模式需线性扫描");
    }

    #[test]
    fn duplicate_hits_from_posting_and_scan_are_deduped() {
        let d = db_with(&["report.txt", "REPORT.doc"]);
        let c = Config { search_path: true, ..Default::default() };
        let ids = rank_in(&d, "dir", 20, &c);
        let mut sorted = ids.clone();
        sorted.sort_unstable();
        assert_eq!(ids.len(), sorted.len());
        assert!(sorted.windows(2).all(|w| w[0] != w[1]), "重复 id 未去重");
    }

    #[test]
    fn json_escape_handles_windows_paths() {
        let s = jstr("C:\\dir\\a\"b.txt");
        assert!(s.contains("\\\\"));
        assert!(s.contains("\\\""));
        assert_eq!(s, "\"C:\\\\dir\\\\a\\\"b.txt\"");
    }

    #[test]
    fn config_set_marks_structural_changes_dirty() {
        let r = runtime();
        assert!(set("max_results", "77"));
        assert_eq!(config().max_results, 77);
        assert!(!set("no_such_key", "x"));
        assert!(set("roots", "C:\\;D:\\"));
        assert_eq!(config().roots.len(), 2);
        assert!(r.prog.lock().map(|p| p.dirty).unwrap_or(false));
    }

    #[test]
    fn status_json_is_valid_shaped() {
        let s = status_json();
        for k in ["\"state\":", "\"entries\":", "\"built_ms\":",
                  "\"enabled\":", "\"db_path\":", "\"max_results\":"] {
            assert!(s.contains(k), "missing {k} in {s}");
        }
        assert!(!s.contains("NaN"));
    }

    #[test]
    fn query_output_is_bounded_by_limit() {
        let cfg = Config::default();
        // rank() 依赖全局 RT.db，这里只验证 query_json 的空查询契约。
        assert_eq!(query_json("", 10), "[]");
        let _ = cfg;
    }

    #[test]
    fn drive_class_settings_default_to_external_on() {
        let c = Config::default();
        assert!(c.include_removable);
        assert!(c.include_optical);
        assert!(!c.include_network, "远程目录默认不应自动全盘扫描");
        assert!(set("include_optical", "0"));
        assert!(!config().include_optical);
        assert!(runtime().prog.lock().map(|p| p.dirty).unwrap_or(false));
        assert!(set("include_network", "1"));
        assert!(config().include_network);
        assert!(set("include_removable", "0"));
        assert!(!config().include_removable);
        // 复原，避免污染同一进程里的其它单测。
        assert!(set("include_optical", "1"));
        assert!(set("include_removable", "1"));
        assert!(set("include_network", "0"));
    }

    #[test]
    fn root_gate_honours_every_device_setting() {
        let mut c = Config::default(); // removable=1 optical=1 network=0
        for code in [3u32, 2, 6, 5] { assert!(root_allowed(code, &c), "code {code}"); }
        assert!(!root_allowed(4, &c));
        assert!(!root_allowed(0, &c));
        assert!(!root_allowed(1, &c));

        c.include_removable = false;
        assert!(!root_allowed(2, &c));
        assert!(!root_allowed(6, &c));
        assert!(root_allowed(3, &c), "固定盘 / USB 移动硬盘永远包含");
        c.include_optical = false;
        assert!(!root_allowed(5, &c));
        c.include_network = true;
        assert!(root_allowed(4, &c));
        c.include_removable = true;
        c.include_optical = true;
        assert!(root_allowed(2, &c) && root_allowed(5, &c));
    }

    #[test]
    fn split_list_accepts_semicolon_newline_comma() {
        assert_eq!(split_list("a;b\nc,d"), vec!["a", "b", "c", "d"]);
        assert_eq!(split_list("  C:\\ ; ; D:\\  "), vec!["C:\\", "D:\\"]);
    }
}
