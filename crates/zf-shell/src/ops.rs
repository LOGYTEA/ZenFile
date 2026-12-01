//! Bounded file-operation queue with atomic progress.
//!
//! Performance design (five target workloads)
//! ------------------------------------------
//! * Single large file: one `CopyFileExW` call. The kernel uses large, aligned
//!   chunks and copies attributes/timestamps/streams in the same operation;
//!   the progress callback keeps the percentage and speed moving.
//! * Single small file: one `CopyFileExW` call instead of the old
//!   `open + create + read/write + flush + metadata + set_permissions`
//!   sequence, i.e. 2-3 syscalls instead of 6-8.
//! * Many small / medium files: a bounded producer/consumer pipeline runs up
//!   to 4 files concurrently. Directory entries are classified with the
//!   cached `DirEntry::file_type()` (no extra stat), target directories are
//!   created once (HashSet cache), and no per-file permission round-trip.
//! * Many large files: the same pipeline overlaps I/O across files while each
//!   individual file still goes through the kernel fast path.
//! * Moving within one volume: `rename` short-circuits the whole tree. A
//!   directory move is O(1) - not a single file is read.
//!
//! The task queue is bounded (128 slots per worker), so a million-file tree
//! never materialises in memory. Pause / cancel are checked at every task and
//! inside the Win32 progress callback, so a multi-GB copy stops immediately.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};

use crate::loader;
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{sync_channel, SyncSender, TrySendError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Normalize a drive-letter path to its root before consulting `devices`' cache.
/// Classifying every full file path would make the cache grow per file and keep
/// querying the same device. UNC paths need no device query; unusual or relative
/// paths deliberately fall back to the original classifier behavior.
#[cfg(windows)]
fn drive_root(path: &Path) -> Option<PathBuf> {
    use std::path::{Component, Prefix};
    if !path.has_root() { return None; }
    match path.components().next()? {
        Component::Prefix(prefix) => match prefix.kind() {
            Prefix::Disk(letter) | Prefix::VerbatimDisk(letter) => {
                Some(PathBuf::from(format!("{}:\\", char::from(letter).to_ascii_uppercase())))
            }
            _ => None,
        },
        _ => None,
    }
}

#[cfg(windows)]
fn is_unc_path(path: &Path) -> bool {
    use std::path::{Component, Prefix};
    match path.components().next() {
        Some(Component::Prefix(prefix)) => matches!(
            prefix.kind(),
            Prefix::UNC(_, _) | Prefix::VerbatimUNC(_, _)
        ),
        _ => false,
    }
}

fn classify_drive(path: &Path) -> crate::devices::DriveClass {
    #[cfg(windows)]
    {
        if is_unc_path(path) {
            crate::devices::DriveClass::Network
        } else if let Some(root) = drive_root(path) {
            crate::devices::classify(&root)
        } else {
            crate::devices::classify(path)
        }
    }
    #[cfg(not(windows))]
    {
        crate::devices::classify(path)
    }
}

/// A stable, case-insensitive volume key for Windows path prefixes. Relative
/// paths have no trustworthy volume identity and are never treated as same-volume.
#[cfg(windows)]
fn volume_key(path: &Path) -> Option<String> {
    use std::path::{Component, Prefix};
    if !path.has_root() { return None; }
    let Component::Prefix(prefix) = path.components().next()? else { return None; };
    match prefix.kind() {
        Prefix::Disk(letter) | Prefix::VerbatimDisk(letter) => {
            Some(format!("disk:{}", char::from(letter).to_ascii_uppercase()))
        }
        Prefix::UNC(server, share) | Prefix::VerbatimUNC(server, share) => Some(format!(
            "unc:{}:{}",
            server.to_string_lossy().to_ascii_lowercase(),
            share.to_string_lossy().to_ascii_lowercase(),
        )),
        _ => None,
    }
}

#[cfg(windows)]
fn same_volume(a: &Path, b: &Path) -> bool {
    match (volume_key(a), volume_key(b)) {
        (Some(a), Some(b)) => a == b,
        _ => false,
    }
}

#[cfg(not(windows))]
fn same_volume(_a: &Path, _b: &Path) -> bool { false }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OpKind {
    Copy, Move, Delete, NewFolder, Download,
    /// 回收站操作：与复制/移动共用同一套进度窗口与取消/暂停机制。
    RecycleRestore, RecyclePurge, RecycleEmpty,
}

/// What `done` / `total` count. Copy and move stream bytes; recycle-bin jobs
/// advance once per Shell item. Formatting them with the same byte formatter
/// produced labels like "120 B / 352 B" for 352 recycle-bin items.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OpUnit { Bytes, Items }

/// 目标同名冲突策略，对齐资源管理器粘贴对话框的三种选择。
/// `Replace` 覆盖目标文件；`KeepBoth` 按「X - 副本」「X - 副本 (2)」重命名；
/// `Skip` 跳过冲突项并计入 `Progress::skipped`。默认 `KeepBoth`（粘贴到
/// 原目录等 Explorer 从不弹窗的场景按此语义自动改名）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum ConflictPolicy { Replace, #[default] KeepBoth, Skip }

pub use zenfile_core::model::CopyPolicy;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AutoCandidate {
    pub bucket: &'static str,
    pub policy: CopyPolicy,
}

/// 安全线程上限。线程数不是越多越好：实测 8 线程比串行更慢，且每个分段
/// worker 持有 4 MiB 缓冲，多个 job 同时跑时线程总数必须封顶，避免内存
/// 耗尽导致系统假死。上限随 CPU 核数缩放，但硬性不超过 16。
pub fn safe_thread_ceiling() -> usize {
    let cpu = std::thread::available_parallelism()
        .map(|n| n.get()).unwrap_or(4);
    cpu.saturating_mul(2).clamp(1, 16)
}

/// 单个 job 可用的线程数：总安全上限按并发 job 数分摊。
pub fn effective_thread_limit(max_concurrency: usize) -> usize {
    (safe_thread_ceiling() / max_concurrency.max(1)).clamp(1, 16)
}

/// 自动模式的实测基准库。速度口径严格按需求：从操作开始到操作完成的
/// 墙钟时间，系统缓存命中也照计，不做任何"排除缓存"的修正。
mod autopilot {
    use super::*;
    use std::collections::HashMap;
    use std::sync::OnceLock;

    #[derive(Clone, Serialize, Deserialize)]
    struct Record { bucket: String, policy: String, bytes: u64, ms: u64 }

    #[derive(Default, Serialize, Deserialize)]
    struct Store { records: Vec<Record> }

    const MAX_RECORDS: usize = 400;
    static STORE: OnceLock<Mutex<Store>> = OnceLock::new();

    fn path() -> Option<PathBuf> {
        dirs::config_dir().map(|p| p.join(crate::edition::PRODUCT).join("op_bench.json"))
    }

    fn store() -> &'static Mutex<Store> {
        STORE.get_or_init(|| {
            let mut s = Store::default();
            if let Some(p) = path() {
                if let Ok(t) = std::fs::read_to_string(&p) {
                    if let Ok(v) = serde_json::from_str::<Store>(&t) { s = v; }
                }
            }
            Mutex::new(s)
        })
    }

    /// 基准分桶：小文件各策略差异极小；网络与可移动介质单独保守分桶，
    /// 只有本地固定盘同卷且扇区对齐时才沿用无缓冲基准。
    pub fn bucket(
        size: u64,
        same_volume: bool,
        aligned: bool,
        source: crate::devices::DriveClass,
        dest: crate::devices::DriveClass,
    ) -> &'static str {
        use crate::devices::DriveClass::{Network, Removable, UsbDisk, UsbFlash};
        if size < 64 * 1024 * 1024 { "small" }
        else if source == Network || dest == Network { "remote_large" }
        else if matches!(source, UsbFlash | UsbDisk | Removable)
            || matches!(dest, UsbFlash | UsbDisk | Removable) { "removable_large" }
        else if same_volume && aligned { "same_aligned" }
        else { "other" }
    }

    fn policy_name(p: CopyPolicy) -> String { format!("{p:?}") }

    fn parse_policy(s: &str) -> Option<CopyPolicy> {
        match s {
            "Single" => Some(CopyPolicy::Single),
            "NoBuffer" => Some(CopyPolicy::NoBuffer),
            _ if s.starts_with("Multi(") => {
                let n = s.trim_start_matches("Multi(").trim_end_matches(')').parse().ok()?;
                Some(CopyPolicy::Multi(n))
            }
            _ => None,
        }
    }

    /// 同桶下实测最快的策略及其吞吐（bytes/ms）。
    pub fn best(bucket: &str) -> Option<(CopyPolicy, f64)> {
        let g = store().lock().ok()?;
        let mut by_policy: HashMap<CopyPolicy, f64> = HashMap::new();
        for r in g.records.iter().filter(|r| r.bucket == bucket && r.ms > 0 && r.bytes > 0) {
            let rate = r.bytes as f64 / r.ms as f64;
            if let Some(p) = parse_policy(&r.policy) {
                let e = by_policy.entry(p).or_insert(0.0);
                if rate > *e { *e = rate; }
            }
        }
        by_policy.into_iter().max_by(|a, b| a.1.partial_cmp(&b.1).unwrap())
    }

    /// 自动模式选策略：有历史数据用历史最快；无历史时只有同卷对齐桶使用
    /// `NoBuffer`，其余桶（包括新网络/可移动介质桶）一律保守使用 `Single`。
    /// 线程数按安全上限钳制。
    pub fn choose(policy: CopyPolicy, bucket: &str, limit: usize) -> (CopyPolicy, usize) {
        let best = if policy == CopyPolicy::Auto { best(bucket) } else { None };
        choose_from_best(policy, bucket, limit, best)
    }

    pub fn choose_from_best(
        policy: CopyPolicy,
        bucket: &str,
        limit: usize,
        best: Option<(CopyPolicy, f64)>,
    ) -> (CopyPolicy, usize) {
        let limit = limit.clamp(1, 16);
        let chosen = if policy == CopyPolicy::Auto {
            best.map(|(p, _)| p).unwrap_or_else(|| {
                if bucket == "same_aligned" { CopyPolicy::NoBuffer } else { CopyPolicy::Single }
            })
        } else { policy };
        let chosen = match chosen {
            CopyPolicy::Multi(n) => CopyPolicy::Multi(n.clamp(1, limit as u8)),
            p => p,
        };
        (chosen, chosen.threads().min(limit))
    }

    /// 一次复制结束即登记实测总耗时（含缓存）。只累计到内存：批量小文件
    /// 时每个文件都写 JSON 会产生上万次磁盘写入，反而拖慢操作。落盘由
    /// run_job 结束时统一 flush。
    pub fn record(bucket: &str, policy: CopyPolicy, bytes: u64, ms: u64) {
        if policy == CopyPolicy::Auto || bytes < 1024 * 1024 || ms == 0 { return; }
        if let Ok(mut g) = store().lock() {
            g.records.push(Record {
                bucket: bucket.into(), policy: policy_name(policy), bytes, ms,
            });
            if g.records.len() > MAX_RECORDS {
                let extra = g.records.len() - MAX_RECORDS;
                g.records.drain(..extra);
            }
        }
    }

    /// 多文件任务整体基准。口径与单文件不同：bytes 是任务总字节，ms 是
    /// 从任务开始到完成的墙钟时间（含缓存、含枚举/建目录开销）。策略名
    /// 用 `Batch<N>` 表示 N 个 worker，避免与单文件策略混淆。
    pub fn record_batch(files: usize, bytes: u64, ms: u64, workers: usize) {
        if files < 2 || bytes == 0 || ms == 0 { return; }
        if let Ok(mut g) = store().lock() {
            g.records.push(Record {
                bucket: format!("batch_{}", batch_scale(files)),
                policy: format!("Batch({workers})"), bytes, ms,
            });
            if g.records.len() > MAX_RECORDS {
                let extra = g.records.len() - MAX_RECORDS;
                g.records.drain(..extra);
            }
        }
    }

    /// 按文件数分桶：少量 / 中量 / 大量。不同规模的并发收益差异很大。
    pub fn batch_scale(files: usize) -> &'static str {
        if files < 16 { "few" } else if files < 256 { "mid" } else { "many" }
    }

    /// 多文件任务里，历史最快的 worker 数。返回 None 表示无可靠历史。
    pub fn best_batch_workers(files: usize) -> Option<usize> {
        let bucket = format!("batch_{}", batch_scale(files));
        let g = store().lock().ok()?;
        let mut by_workers: HashMap<usize, f64> = HashMap::new();
        for r in g.records.iter().filter(|r| r.bucket == bucket && r.ms > 0 && r.bytes > 0) {
            if let Some(w) = r.policy.strip_prefix("Batch(").and_then(|s| s.trim_end_matches(')').parse().ok()) {
                let rate = r.bytes as f64 / r.ms as f64;
                let e = by_workers.entry(w).or_insert(0.0);
                if rate > *e { *e = rate; }
            }
        }
        by_workers.into_iter().max_by(|a, b| a.1.partial_cmp(&b.1).unwrap()).map(|(w, _)| w)
    }

    pub fn flush() { save(); }

    fn save() {
        let txt = {
            let g = match store().lock() { Ok(g) => g, Err(_) => return };
            serde_json::to_string_pretty(&*g).unwrap_or_default()
        };
        if let Some(p) = path() {
            let _ = std::fs::create_dir_all(p.parent().unwrap_or_else(|| Path::new(".")));
            let _ = std::fs::write(p, txt);
        }
    }

    /// 文件边界处的自动纠偏。有历史基准时用「已用时间 / 已完成字节」外推
    /// 总耗时，偏慢 40% 以上就切到历史最快方案；没有可靠证据时，每 4 个
    /// 文件主动探测一个尚未试过的候选策略，把结果登记进基准库，最终收敛
    /// 到当前机器上最快的方案。
    pub fn should_switch(p: &Progress, bucket: &str, limit: usize, files_done: usize) -> Option<CopyPolicy> {
        if *p.policy.lock().ok()? != CopyPolicy::Auto { return None; }
        let mut tried = p.auto_tried.lock().ok()?;
        let current = *p.effective_policy.lock().ok()?;

        let done = p.done.load(Ordering::Relaxed);
        let total = p.effective_total();
        let elapsed_ms = p.started.elapsed().as_millis() as f64;
        if done >= 256 * 1024 && total > done && elapsed_ms >= 1500.0 {
            if let Some((best, rate)) = best(bucket) {
                let projected = elapsed_ms * total as f64 / done as f64;
                let best_ms = total as f64 / rate;
                if projected > best_ms * 1.4 && best != current && best.threads() <= limit {
                    tried.push(best);
                    return Some(best);
                }
            }
        }

        if files_done > 0 && files_done.is_multiple_of(4) {
            const CANDIDATES: [CopyPolicy; 4] = [
                CopyPolicy::NoBuffer, CopyPolicy::Multi(2), CopyPolicy::Multi(4), CopyPolicy::Single,
            ];
            for c in CANDIDATES {
                if c.threads() <= limit && c != current && !tried.contains(&c) {
                    tried.push(c);
                    return Some(c);
                }
            }
        }
        None
    }
}

pub struct Progress {
    pub id: u64,
    pub kind: OpKind,
    pub label: String,
    /// Human-readable source -> destination line for the operations window.
    pub detail: String,
    pub started: Instant,
    pub done: Arc<AtomicU64>,
    /// Known total at submit time. Byte jobs start at 0 while the worker
    /// accumulates `total_live`; item jobs carry an explicit item count.
    pub total: u64,
    /// Byte total discovered by the worker while walking/copying the tree.
    /// `counting` distinguishes an unknown total from a real zero-byte job.
    pub total_live: Arc<AtomicU64>,
    /// True only while a copy/move worker is still discovering byte totals.
    pub counting: AtomicBool,
    /// Unit of `done` / `total`; see `OpUnit`.
    pub unit: OpUnit,
    /// Real payload size when progress is counted in items (recycle bin).
    pub total_bytes: u64,
    pub files_done: Arc<AtomicUsize>,
    pub files_total: usize,
    /// 按冲突策略（Skip / KeepBoth 的同名自跳过）放弃的项目数，用于完成
    /// 提示「跳过 N 项」。文件级计数，顶层与嵌套冲突共用。
    pub skipped: Arc<AtomicUsize>,
    pub finished: Arc<AtomicBool>,
    /// 当前任务选择的策略；操作窗口切换时只改这个原子锁，worker 在下一个
    /// 文件边界读到新值。Auto 会在 `effective_policy` 里记录解析结果。
    pub policy: Arc<Mutex<CopyPolicy>>,
    pub effective_policy: Arc<Mutex<CopyPolicy>>,
    /// 自动模式探测到的候选策略，只允许应用到产生它的介质分桶。
    pub auto_candidate: Arc<Mutex<Option<AutoCandidate>>>,
    pub auto_tried: Arc<Mutex<Vec<CopyPolicy>>>,
    pub thread_limit: usize,
    /// Exact completion time. `tick()` keeps a finished job in `active` for a
    /// short grace period so the transfer window can actually show 100% and
    /// the real byte/file counts instead of flipping straight to 暂无任务 / 0.
    pub finished_at: Arc<Mutex<Option<Instant>>>,
    /// Guards the completion toast against being pushed on every frame while
    /// the job is held for its grace period.
    pub reported: AtomicBool,
    pub cancelled: Arc<AtomicBool>,
    pub paused: Arc<AtomicBool>,
    pub error: Arc<Mutex<Option<String>>>,
}

/// Cooperative control point for the worker. Cancelling wins over pausing;
/// a paused job sleeps briefly instead of spinning.
pub const CANCEL_TOKEN: &str = "__ZENFILE_CANCELLED__";
pub fn control(p: &Arc<Progress>) -> Result<(), String> {
    loop {
        if p.cancelled.load(Ordering::Relaxed) { return Err(CANCEL_TOKEN.into()); }
        if !p.paused.load(Ordering::Relaxed) { return Ok(()); }
        std::thread::sleep(Duration::from_millis(40));
    }
}

impl Progress {
    /// Byte total to display. Byte jobs rely on the worker's live total;
    /// item jobs retain their explicit submit-time count. `max` keeps a known
    /// denominator from shrinking if both sources are populated.
    pub fn effective_total(&self) -> u64 {
        self.total_live.load(Ordering::Relaxed).max(self.total)
    }

    pub fn fraction(&self) -> f32 {
        let t = self.effective_total();
        let f = if t == 0 {
            if self.finished.load(Ordering::Relaxed) { 1.0 } else { 0.0 }
        } else {
            (self.done.load(Ordering::Relaxed) as f32 / t as f32).clamp(0.0, 1.0)
        };
        // 统计期间 worker 已经在复制：不能再把整个进度钉死在 0，否则用户会
        // 看到「文件在写、百分比不动」。但目录还没走完，分母仍会增长，所以
        // 99% 是这一阶段的上限，完成态只能由 counting=false 后的真实比值给出。
        if self.counting.load(Ordering::Relaxed) { f.min(0.99) } else { f }
    }
}

struct Pending {
    kind: OpKind,
    label: String,
    sources: Vec<PathBuf>,
    dest: Option<PathBuf>,
    total: u64,
    unit: OpUnit,
    total_bytes: u64,
    files: usize,
    detail: String,
    policy: CopyPolicy,
    /// 复制/移动的同名冲突策略；其余任务类型不使用。
    conflict: ConflictPolicy,
    cloud_download: Option<crate::cloud::download::DownloadSpec>,
}

pub struct OpQueue {
    pending: VecDeque<Pending>,
    active: Vec<Arc<Progress>>,
    next_id: AtomicU64,
    /// Adaptive-ish ceiling: 4 for SSD-class, lower it for spinning disks.
    max_active: usize,
    default_policy: CopyPolicy,
    thread_limit: usize,
    cloud_manager: Option<Arc<crate::cloud::CloudManager>>,
    /// Case-insensitive destination reservations. Zero marks a pending job;
    /// starting replaces it with the operation id so a finished worker can
    /// release only its own failed/cancelled reservation.
    download_dests: Arc<Mutex<HashMap<String, u64>>>,
    pub messages: VecDeque<(String, bool)>,
    /// 本帧有新任务提交。UI 不能再只靠 is_busy 的上升沿开窗口：秒删 / 秒建
    /// 的操作可能在两帧之间完成，上升沿会漏掉，窗口压根不出现。
    just_submitted: AtomicBool,
}

impl OpQueue {
    pub fn new() -> Self {
        Self {
            pending: VecDeque::new(),
            active: Vec::new(),
            next_id: AtomicU64::new(1),
            max_active: 4,
            default_policy: CopyPolicy::Auto,
            thread_limit: effective_thread_limit(4),
            cloud_manager: None,
            download_dests: Arc::new(Mutex::new(HashMap::new())),
            messages: VecDeque::new(),
            just_submitted: AtomicBool::new(false),
        }
    }

    pub fn with_policy(policy: CopyPolicy, max_concurrency: usize) -> Self {
        let mut q = Self::new();
        q.max_active = max_concurrency.clamp(1, 8);
        q.set_policy(policy);
        q
    }

    pub fn set_concurrency(&mut self, n: usize) {
        self.max_active = n.clamp(1, 8);
        // 并发 job 变多时自动收紧单 job 的线程上限，总线程不超安全封顶。
        self.thread_limit = effective_thread_limit(self.max_active);
    }

    pub fn set_policy(&mut self, policy: CopyPolicy) {
        self.default_policy = policy;
        self.thread_limit = effective_thread_limit(self.max_active);
    }

    pub fn default_policy(&self) -> CopyPolicy { self.default_policy }
    pub fn thread_limit(&self) -> usize { self.thread_limit }
    /// 读取并清掉「本帧有新提交」标记，保证只开一次窗口。
    pub fn take_just_submitted(&self) -> bool {
        self.just_submitted.swap(false, Ordering::Relaxed)
    }

    /// Install the App's authoritative cloud manager once. Download workers
    /// receive clones; no second vault, session cache or credential singleton
    /// is created by the operation queue.
    pub fn install_cloud_manager(&mut self, manager: Arc<crate::cloud::CloudManager>) {
        self.cloud_manager = Some(manager);
    }

    /// Queue a cloud download using metadata already carried by the current
    /// remote Entry. This UI-thread method intentionally performs no network or
    /// filesystem metadata calls; the worker resolves a fresh signed target.
    pub fn submit_download(&mut self, mut spec: crate::cloud::download::DownloadSpec) {
        if self.cloud_manager.is_none() {
            self.push_msg("云盘下载服务不可用".into(), true);
            return;
        }
        if let Err(error) = crate::cloud::download::validate_download_spec(&spec) {
            self.push_msg(error, true);
            return;
        }
        if self.pending.len() >= 32 {
            self.push_msg("操作队列已满，请稍后再试".into(), true);
            return;
        }
        let original = spec.dest.clone();
        spec.dest = self.allocate_pending_download_dest(&original);
        self.download_dests
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .insert(download_dest_key(&spec.dest), 0);
        self.just_submitted.store(true, Ordering::Relaxed);
        let detail = format!(
            "{} · {} → {}",
            spec.provider,
            spec.remote_path,
            spec.dest.display()
        );
        self.pending.push_back(Pending {
            kind: OpKind::Download,
            label: "正在下载 1 个文件".into(),
            sources: Vec::new(),
            dest: Some(spec.dest.clone()),
            total: spec.size,
            unit: OpUnit::Bytes,
            total_bytes: spec.size,
            files: 1,
            detail,
            policy: self.default_policy,
            conflict: ConflictPolicy::KeepBoth,
            cloud_download: Some(spec),
        });
    }

    fn start_download_job(&self, id: u64, job: &Pending) {
        if job.kind != OpKind::Download { return; }
        let Some(dest) = job.dest.as_deref() else { return; };
        let key = download_dest_key(dest);
        let mut reservations = self.download_dests.lock().unwrap_or_else(|error| error.into_inner());
        if reservations.get(&key) == Some(&0) {
            reservations.insert(key, id);
        }
    }

    fn allocate_pending_download_dest(&self, dest: &Path) -> PathBuf {
        let reservations = self.download_dests.lock().unwrap_or_else(|error| error.into_inner());
        if !reservations.contains_key(&download_dest_key(dest)) {
            return dest.to_path_buf();
        }
        let stem = dest
            .file_stem()
            .and_then(|stem| stem.to_str())
            .unwrap_or_default();
        let extension = dest
            .extension()
            .and_then(|extension| extension.to_str())
            .map(|extension| format!(".{extension}"))
            .unwrap_or_default();
        for index in 2..1000 {
            let candidate = dest.with_file_name(format!("{stem} - 副本 ({index}){extension}"));
            if !reservations.contains_key(&download_dest_key(&candidate)) {
                return candidate;
            }
        }
        dest.to_path_buf()
    }


    pub fn submit(&mut self, kind: OpKind, sources: Vec<PathBuf>, dest: Option<PathBuf>) {
        self.submit_with_conflict(kind, sources, dest, ConflictPolicy::KeepBoth)
    }

    /// 带冲突策略的提交。UI 线程照旧不做文件系统采样：同名检测在弹窗阶段
    /// 由调用方完成，worker 只按 `conflict` 执行。
    pub fn submit_with_conflict(&mut self, kind: OpKind, sources: Vec<PathBuf>,
                                dest: Option<PathBuf>, conflict: ConflictPolicy) {
        if sources.is_empty() { return; }
        if kind == OpKind::Download {
            self.push_msg("请从云盘文件打开入口提交下载".into(), true);
            return;
        }
        if self.pending.len() >= 32 {
            self.push_msg("操作队列已满，请稍后再试".into(), true);
            return;
        }
        self.just_submitted.store(true, Ordering::Relaxed);
        // `submit` runs on the UI thread, so it must not touch the filesystem.
        // Byte totals start unknown and are accumulated by the worker in
        // `Progress::total_live`; the source count is already known here.
        let (total, unit) = match kind {
            OpKind::Delete => (sources.len() as u64, OpUnit::Items),
            OpKind::NewFolder => (1, OpUnit::Items),
            _ => (0, OpUnit::Bytes),
        };
        let files = sources.len();
        let label = match kind {
            OpKind::Copy => format!("正在复制 {} 个项目", sources.len()),
            OpKind::Move => format!("正在移动 {} 个项目", sources.len()),
            OpKind::Delete => format!("正在删除 {} 个项目", sources.len()),
            OpKind::NewFolder => "正在新建文件夹".into(),
            OpKind::Download => "正在下载".into(),
            OpKind::RecycleRestore => "正在处理回收站".into(),
            OpKind::RecyclePurge => "正在处理回收站".into(),
            OpKind::RecycleEmpty => "正在处理回收站".into(),
        };
        let from = sources.first()
            .and_then(|s| s.parent())
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default();
        let to = dest.as_ref().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
        let detail = match kind {
            OpKind::Delete => format!("移至回收站 · {from}"),
            OpKind::NewFolder => to.clone(),
            OpKind::Download => "云盘下载".into(),
            OpKind::RecycleRestore | OpKind::RecyclePurge | OpKind::RecycleEmpty
                => "回收站".into(),
            _ => format!("{from}  →  {to}"),
        };
        self.pending.push_back(Pending {
            kind, label, sources, dest, total, files, detail,
            unit, total_bytes: 0,
            policy: self.default_policy,
            conflict,
            cloud_download: None,
        });
    }

    /// 提交回收站操作。伪路径不存在于文件系统，而 submit() 不在 UI 线程
    /// 采样文件系统；这里直接给出真实条目数与合计字节，进度按条目推进，
    /// 卡片按「项」而不是「B」显示。
    pub fn submit_recycle(&mut self, kind: OpKind, paths: Vec<PathBuf>,
                          count: usize, total_bytes: u64) {
        let n = count.max(1);
        let label = match kind {
            OpKind::RecycleRestore => format!("正在还原 {n} 个项目"),
            OpKind::RecyclePurge => format!("正在永久删除 {n} 个项目"),
            OpKind::RecycleEmpty => format!("正在清空回收站（{n} 项）"),
            _ => "正在处理回收站".into(),
        };
        let detail = match kind {
            OpKind::RecycleRestore => "从回收站还原到原位置",
            OpKind::RecyclePurge => "永久删除，无法撤销",
            OpKind::RecycleEmpty => "清空回收站，无法撤销",
            _ => "回收站",
        }.to_owned();
        self.pending.push_back(Pending {
            kind, label, sources: paths, dest: None,
            total: n as u64, unit: OpUnit::Items, total_bytes,
            files: n, detail,
            policy: self.default_policy,
            conflict: ConflictPolicy::KeepBoth,
            cloud_download: None,
        });
    }

    pub fn tick(&mut self) {
        const GRACE: Duration = Duration::from_millis(3000);
        let now = Instant::now();
        let finished: Vec<Arc<Progress>> = self
            .active
            .iter()
            .filter(|p| p.finished.load(Ordering::Relaxed))
            .cloned()
            .collect();
        for p in &finished {
            if p.reported.swap(true, Ordering::Relaxed) { continue; }
            if p.cancelled.load(Ordering::Relaxed) {
                self.push_msg(format!("已取消：{}", p.label), false);
            } else if let Some(e) = p.error.lock().ok().and_then(|g| g.clone()) {
                if e != CANCEL_TOKEN { self.push_msg(format!("操作失败：{e}"), true); }
            } else {
                let verb = match p.kind {
                    OpKind::Copy => "复制",
                    OpKind::Move => "移动",
                    OpKind::Delete => "删除",
                    OpKind::NewFolder => "新建",
                    OpKind::Download => "下载",
                    OpKind::RecycleRestore => "还原",
                    OpKind::RecyclePurge | OpKind::RecycleEmpty => "删除",
                };
                let skipped = p.skipped.load(Ordering::Relaxed);
                let extra = if skipped > 0 { format!("，跳过 {skipped} 项") } else { String::new() };
                self.push_msg(format!("{verb}完成（{} 个文件{extra}）", p.files_done.load(Ordering::Relaxed)), false);
            }
        }
        // Keep a finished card visible long enough to be seen. Only finished
        // jobs are held; `max_active` counts RUNNING jobs so a held card never
        // blocks the next queued transfer.
        self.active.retain(|p| {
            if !p.finished.load(Ordering::Relaxed) { return true; }
            let at = p.finished_at.lock().ok().and_then(|g| *g);
            match at { Some(t) => now.duration_since(t) < GRACE, None => true }
        });
        let running = self.active.iter()
            .filter(|p| !p.finished.load(Ordering::Relaxed)).count();
        let mut slots = self.max_active.saturating_sub(running);
        let cloud_manager = self.cloud_manager.clone();
        while slots > 0 {
            let Some(job) = self.pending.pop_front() else { break; };
            slots -= 1;
            let id = self.next_id.fetch_add(1, Ordering::Relaxed);
            self.start_download_job(id, &job);
            let p = start_job(id, &job, self.thread_limit);
            let pc = p.clone();
            let worker_manager = cloud_manager.clone();
            let worker_dests = self.download_dests.clone();
            std::thread::Builder::new()
                .name(format!("zenfile-op-{id}"))
                .stack_size(256 * 1024)
                .spawn(move || run_job(pc, job, worker_manager, worker_dests))
                .ok();
            self.active.push(p);
        }
        while self.messages.len() > 6 { self.messages.pop_front(); }
    }

    pub fn active(&self) -> &[Arc<Progress>] { &self.active }
    pub fn pending_len(&self) -> usize { self.pending.len() }
    pub fn is_busy(&self) -> bool { !self.active.is_empty() || !self.pending.is_empty() }
    /// True only while a worker is actually running. Unlike `is_busy()` this
    /// ignores finished cards held for their grace period, so the directory
    /// view refreshes the instant a transfer ends instead of 1.4 s later.
    pub fn running(&self) -> bool {
        !self.pending.is_empty()
            || self.active.iter().any(|p| !p.finished.load(Ordering::Relaxed))
    }
    pub fn cancel(&self, id: u64) {
        if let Some(p) = self.active.iter().find(|p| p.id == id) {
            p.cancelled.store(true, Ordering::Relaxed);
            p.paused.store(false, Ordering::Relaxed);
        }
    }
    pub fn cancel_all(&self) {
        for p in &self.active {
            p.cancelled.store(true, Ordering::Relaxed);
            p.paused.store(false, Ordering::Relaxed);
        }
    }
    pub fn set_paused(&self, id: u64, paused: bool) {
        if let Some(p) = self.active.iter().find(|p| p.id == id) {
            p.paused.store(paused, Ordering::Relaxed);
        }
    }
    pub fn push_msg(&mut self, text: String, error: bool) {
        // 同步发到全局浮层：messages 队列本身没有 UI 消费者，只靠它会
        // 出现「新建失败却一点提示都没有」。
        crate::notify::push(text.clone(), error);
        self.messages.push_back((text, error));
    }
}

fn download_dest_key(dest: &Path) -> String {
    dest.to_string_lossy().to_lowercase()
}

fn release_download_reservation(
    reservations: &Mutex<HashMap<String, u64>>,
    id: u64,
    dest: Option<&Path>,
) {
    let Some(dest) = dest else { return; };
    let mut reservations = reservations.lock().unwrap_or_else(|error| error.into_inner());
    let key = download_dest_key(dest);
    if reservations.get(&key) == Some(&id) {
        reservations.remove(&key);
    }
}

fn release_finished_download_reservation(
    p: &Progress,
    job: &Pending,
    ok: bool,
    reservations: &Mutex<HashMap<String, u64>>,
) {
    if job.kind == OpKind::Download && !ok {
        release_download_reservation(reservations, p.id, job.dest.as_deref());
    }
}

fn start_job(id: u64, job: &Pending, thread_limit: usize) -> Arc<Progress> {
    Arc::new(Progress {
        id,
        kind: job.kind,
        label: job.label.clone(),
        detail: job.detail.clone(),
        started: Instant::now(),
        done: Arc::new(AtomicU64::new(0)),
        total: job.total,
        total_live: Arc::new(AtomicU64::new(0)),
        counting: AtomicBool::new(matches!(job.kind, OpKind::Copy | OpKind::Move)),
        unit: job.unit,
        total_bytes: job.total_bytes,
        files_done: Arc::new(AtomicUsize::new(0)),
        files_total: job.files,
        skipped: Arc::new(AtomicUsize::new(0)),
        finished: Arc::new(AtomicBool::new(false)),
        policy: Arc::new(Mutex::new(job.policy)),
        effective_policy: Arc::new(Mutex::new(job.policy)),
        auto_candidate: Arc::new(Mutex::new(None)),
        auto_tried: Arc::new(Mutex::new(Vec::new())),
        thread_limit,
        finished_at: Arc::new(Mutex::new(None)),
        reported: AtomicBool::new(false),
        cancelled: Arc::new(AtomicBool::new(false)),
        paused: Arc::new(AtomicBool::new(false)),
        error: Arc::new(Mutex::new(None)),
    })
}

fn finish_new_folder(p: &Progress, result: Result<(), String>) -> Result<(), String> {
    if result.is_ok() {
        p.files_done.fetch_add(1, Ordering::Relaxed);
        p.done.fetch_add(1, Ordering::Relaxed);
    }
    result
}

fn finalize_progress(p: &Progress, ok: bool, cancelled: bool) {
    p.counting.store(false, Ordering::Relaxed);
    if ok && !cancelled {
        p.done.store(p.effective_total(), Ordering::Relaxed);
    }
}

fn run_job(
    p: Arc<Progress>,
    job: Pending,
    cloud_manager: Option<Arc<crate::cloud::CloudManager>>,
    download_dests: Arc<Mutex<HashMap<String, u64>>>,
) {
    let is_copy_move = matches!(job.kind, OpKind::Copy | OpKind::Move);
    let files = job.files;
    let avg_source_size = if is_copy_move {
        sample_average_source_size(&job.sources)
    } else {
        0
    };
    let workers = batch_workers(&p, avg_source_size);
    let result = match job.kind {
        OpKind::Copy => copy_or_move(&p, &job.sources, job.dest.as_deref(), false,
                                     job.conflict, avg_source_size),
        OpKind::Move => copy_or_move(&p, &job.sources, job.dest.as_deref(), true,
                                     job.conflict, avg_source_size),
        OpKind::Delete => delete_all(&p, &job.sources),
        OpKind::NewFolder => {
            let r = job.dest.as_deref().map(loader::core_create_dir).unwrap_or(Ok(()));
            finish_new_folder(&p, r)
        }
        OpKind::Download => {
            let result = (|| {
                let spec = job
                    .cloud_download
                    .as_ref()
                    .ok_or_else(|| "缺少云盘下载信息".to_owned())?;
                let manager = cloud_manager
                    .ok_or_else(|| "云盘下载服务不可用".to_owned())?;
                crate::cloud::download::run(&p, spec, &manager)
            })();
            result
        }
        OpKind::RecycleRestore | OpKind::RecyclePurge | OpKind::RecycleEmpty => {
            let ak = match job.kind {
                OpKind::RecycleRestore => crate::recycle::ActionKind::Restore,
                OpKind::RecyclePurge => crate::recycle::ActionKind::Purge,
                _ => crate::recycle::ActionKind::Empty,
            };
            crate::recycle::run_chunked(&p, ak, &job.sources)
        }
    };
    let ok = result.is_ok();
    if let Err(e) = result {
        if let Ok(mut g) = p.error.lock() { *g = Some(e); }
    }
    let cancelled = p.cancelled.load(Ordering::Relaxed);
    finalize_progress(&p, ok, cancelled);
    // 多文件任务整体基准：只在成功、未取消时登记一个样本。
    if is_copy_move && !cancelled && ok {
        let used = p.started.elapsed().as_millis() as u64;
        autopilot::record_batch(files, p.effective_total(), used, workers);
    }
    // 任务级统一落盘：自动模式的基准数据一个 job 只写一次。
    autopilot::flush();
    release_finished_download_reservation(&p, &job, ok, &download_dests);
    if let Ok(mut g) = p.finished_at.lock() { *g = Some(Instant::now()); }
    p.finished.store(true, Ordering::Release);
}

/// Allocate a non-conflicting destination name. `used` is producer-local:
/// with async workers the first file may not exist on disk yet, so two
/// top-level sources sharing a basename must not be handed the same path.
/// 命名序列对齐资源管理器：首个副本「X - 副本」，从第二个起「X - 副本 (i)」。
fn alloc_dest(dest: &Path, name: &str, used: &mut HashSet<PathBuf>) -> PathBuf {
    let candidate = dest.join(name);
    if used.insert(candidate.clone()) && !candidate.exists() { return candidate; }
    let stem = Path::new(name).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let ext = Path::new(name).extension().map(|s| format!(".{}", s.to_string_lossy())).unwrap_or_default();
    let first = dest.join(format!("{stem} - 副本{ext}"));
    if used.insert(first.clone()) && !first.exists() { return first; }
    for i in 2..1000 {
        let c = dest.join(format!("{stem} - 副本 ({i}){ext}"));
        if used.insert(c.clone()) && !c.exists() { return c; }
    }
    candidate
}

/// 顶层项目按冲突策略落位。返回 `None` = 该项目被跳过（已计入 skipped）。
/// - 移动到其原目录：no-op（Explorer 语义），计入 skipped；
/// - Replace：目标路径原样返回，worker 覆盖写入；对「复制到原目录」
///   （源即目标）退化为 Skip，避免把文件复制到自身；
/// - Skip：目标已存在则放弃；
/// - KeepBoth：目标已存在则经 `alloc_dest` 改名（「X - 副本」序列）。
fn resolve_top(src: &Path, dest: &Path, conflict: ConflictPolicy, is_move: bool,
               used: &mut HashSet<PathBuf>, p: &Progress) -> Option<PathBuf> {
    let name = src.file_name().map(|n| n.to_string_lossy().into_owned())?;
    let candidate = dest.join(&name);
    let onto_self = src == candidate;
    if onto_self && is_move {
        p.skipped.fetch_add(1, Ordering::Relaxed);
        return None;
    }
    let exists = onto_self || candidate.exists();
    match conflict {
        ConflictPolicy::Replace => {
            if onto_self {
                p.skipped.fetch_add(1, Ordering::Relaxed);
                None
            } else {
                Some(candidate)
            }
        }
        ConflictPolicy::Skip => {
            if exists {
                p.skipped.fetch_add(1, Ordering::Relaxed);
                None
            } else {
                Some(candidate)
            }
        }
        ConflictPolicy::KeepBoth => {
            Some(if exists { alloc_dest(dest, &name, used) } else { candidate })
        }
    }
}

/// 目标目录是否位于源目录内部（含相等）。资源管理器会拦截这种提交，
/// 否则生产者在往目标写入的同时遍历源树，会递归复制直到塞满磁盘。
fn dest_inside_source(src: &Path, dest: &Path) -> bool {
    let (o, i) = match (src.canonicalize(), dest.canonicalize()) {
        (Ok(o), Ok(i)) => (o, i),
        _ => (src.to_path_buf(), dest.to_path_buf()),
    };
    i.starts_with(&o)
}

/// Fallback used only when the Win32 fast path is rejected by the volume
/// (uncommon network / filter-driver setups). One buffer per worker, sized
/// for the file; no per-file `metadata` + `set_permissions` round-trip.
fn copy_stream_fallback(p: &Arc<Progress>, from: &Path, to: &Path) -> Result<(), String> {
    use std::io::{Read, Write};
    let mut src = std::fs::File::open(from).map_err(|e| e.to_string())?;
    let mut dst = std::fs::File::create(to).map_err(|e| e.to_string())?;
    let big = src.metadata().map(|m| m.len() >= 16 * 1024 * 1024).unwrap_or(false);
    let cap = if big { 4 * 1024 * 1024 } else { 512 * 1024 };
    let mut buf = vec![0u8; cap];
    loop {
        control(p)?;
        let n = match src.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e.to_string()),
        };
        dst.write_all(&buf[..n]).map_err(|e| e.to_string())?;
        p.done.fetch_add(n as u64, Ordering::Relaxed);
    }
    dst.flush().map_err(|e| e.to_string())?;
    Ok(())
}

/// Windows kernel fast path: CopyFileExW with a progress callback.
///
/// `std::fs::copy` / a manual read-write loop cannot report intra-file
/// progress, and a manual loop costs 6-8 syscalls per file (open, create,
/// N×read/write, flush, metadata, set_permissions). CopyFileExW does the
/// whole copy - including attributes, timestamps and alternate streams -
/// in one call, and calls us back at every chunk so pause/cancel stay live.
#[cfg(windows)]
mod fast_copy {
    use super::{auto_policy_for_bucket, classify_drive, control, copy_stream_fallback, same_volume, CopyPolicy, Progress, CANCEL_TOKEN};
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::sync::Arc;
    use std::time::{Duration, Instant};
    use windows_sys::Win32::Foundation::{GetLastError, HANDLE};
    use windows_sys::Win32::Storage::FileSystem::{
        CopyFileExW, GetDriveTypeW, SetFileAttributesW,
        FILE_ATTRIBUTE_COMPRESSED, FILE_ATTRIBUTE_ENCRYPTED,
        FILE_ATTRIBUTE_REPARSE_POINT, FILE_ATTRIBUTE_SPARSE_FILE,
    };

    const PROGRESS_CONTINUE: u32 = 0;
    const PROGRESS_CANCEL: u32 = 1;
    const REASON_CHUNK_FINISHED: u32 = 0;
    const REASON_STREAM_SWITCH: u32 = 1;
    const ERROR_REQUEST_ABORTED: u32 = 1235;
    const PROGRESS_WINDOW_MS: u64 = 16;

    /// A single CopyFileExW call has only one I/O request in flight. On SSD /
    /// NVMe that leaves most of the device queue empty, so a big file sees no
    /// gain over the old 512 KiB loop. Above this size we split the file into
    /// disjoint byte ranges and copy them with independent handles in parallel.
    const PARALLEL_MIN: u64 = 64 * 1024 * 1024;
    const SEGMENT_TARGET: u64 = 64 * 1024 * 1024;
    const CHUNK: usize = 4 * 1024 * 1024;
    const MAX_WORKERS: usize = 8;
    /// GetDriveTypeW results: DRIVE_REMOTE / DRIVE_CDROM. Parallel random-ish
    /// access hurts those devices and can be much slower than a serial copy.
    const DRIVE_REMOTE: u32 = 4;
    const DRIVE_CDROM: u32 = 5;

    pub(crate) fn flush_due(last_ms: u64, now_ms: u64, window_ms: u64) -> bool {
        now_ms.saturating_sub(last_ms) >= window_ms
    }

    /// Lives on the worker's stack for the duration of one synchronous
    /// CopyFileExW call, so the raw pointer handed to Win32 is always valid.
    struct Ctx<'a> {
        p: &'a Arc<Progress>,
        abort: &'a AtomicBool,
        /// Bytes seen for THIS file, including bytes still buffered locally.
        /// Per-file deltas avoid overwriting progress from other copy workers.
        committed: AtomicU64,
        /// Increment not yet published to the shared `p.done` counter.
        local: AtomicU64,
        /// Bytes actually published for THIS file; failure subtracts only these.
        flushed: AtomicU64,
        /// Millisecond window base, relative to `p.started`.
        last_flush_ms: AtomicU64,
    }

    fn credit_transferred(ctx: &Ctx<'_>, transferred: u64, now_ms: u64) {
        let previous = ctx.committed.load(Ordering::Relaxed);
        if transferred <= previous { return; }
        ctx.committed.store(transferred, Ordering::Relaxed);
        ctx.local.fetch_add(transferred - previous, Ordering::Relaxed);
        if flush_due(ctx.last_flush_ms.load(Ordering::Relaxed), now_ms, PROGRESS_WINDOW_MS) {
            flush_pending(ctx);
            ctx.last_flush_ms.store(now_ms, Ordering::Relaxed);
        }
    }

    fn flush_pending(ctx: &Ctx<'_>) {
        let pending = ctx.local.swap(0, Ordering::Relaxed);
        if pending == 0 { return; }
        ctx.p.done.fetch_add(pending, Ordering::Relaxed);
        ctx.flushed.fetch_add(pending, Ordering::Relaxed);
    }

    fn rollback_file_progress(ctx: &Ctx<'_>) {
        let flushed = ctx.flushed.swap(0, Ordering::Relaxed);
        if flushed > 0 { ctx.p.done.fetch_sub(flushed, Ordering::Relaxed); }
        ctx.local.store(0, Ordering::Relaxed);
        ctx.committed.store(0, Ordering::Relaxed);
        ctx.last_flush_ms.store(0, Ordering::Relaxed);
    }

    unsafe extern "system" fn on_progress(
        _total_file_size: i64,
        total_bytes_transferred: i64,
        _stream_size: i64,
        _stream_bytes_transferred: i64,
        _stream_number: u32,
        callback_reason: u32,
        _h_source: HANDLE,
        _h_destination: HANDLE,
        data: *const c_void,
    ) -> u32 {
        if data.is_null() { return PROGRESS_CONTINUE; }
        let ctx = &*(data as *const Ctx<'_>);
        let p = ctx.p;

        if p.cancelled.load(Ordering::Relaxed) || ctx.abort.load(Ordering::Relaxed) {
            return PROGRESS_CANCEL;
        }
        // Pausing inside the callback blocks only this worker; the UI thread
        // and the other workers keep running normally.
        while p.paused.load(Ordering::Relaxed) {
            if p.cancelled.load(Ordering::Relaxed) || ctx.abort.load(Ordering::Relaxed) {
                return PROGRESS_CANCEL;
            }
            std::thread::sleep(Duration::from_millis(40));
        }

        if callback_reason == REASON_CHUNK_FINISHED || callback_reason == REASON_STREAM_SWITCH {
            let transferred = total_bytes_transferred.max(0) as u64;
            let now_ms = p.started.elapsed().as_millis() as u64;
            credit_transferred(ctx, transferred, now_ms);
        }
        PROGRESS_CONTINUE
    }

    fn wide(path: &Path) -> Vec<u16> {
        path.as_os_str().encode_wide().chain(std::iter::once(0)).collect()
    }

    /// 按任务当前策略执行单文件复制。Auto 先查实测基准库选最快方案；
    /// 任何策略失败都清理半成品回退到缓冲串行，保证不因策略选择而失败。
    pub fn copy(p: &Arc<Progress>, from: &Path, to: &Path, abort: &AtomicBool) -> Result<(), String> {
        let policy = *p.policy.lock().unwrap_or_else(|e| e.into_inner());
        let limit = p.thread_limit;
        let md = std::fs::metadata(from).ok();
        let size = md.as_ref().map(|m| m.len()).unwrap_or(0);
        let same = same_volume(from, to);
        let source = classify_drive(from);
        let dest = classify_drive(to);
        let aligned = size.is_multiple_of(SECTOR);
        let bucket = super::autopilot::bucket(size, same, aligned, source, dest);
        let candidate = p.auto_candidate.lock().ok().and_then(|g| *g);
        let chosen = auto_policy_for_bucket(policy, candidate, bucket);
        let (effective, threads) = super::autopilot::choose(chosen, bucket, limit);
        if let Ok(mut g) = p.effective_policy.lock() { *g = effective; }

        let started = Instant::now();
        let result = match effective {
            CopyPolicy::NoBuffer if aligned && same => {
                copy_file_ex(p, from, to, abort, COPY_FILE_NO_BUFFERING)
            }
            // 文件内分段只服务单文件任务。批量任务已有 worker 级并发，
            // 再叠加文件内分段会变成 worker×segments 的线程爆炸。
            CopyPolicy::Multi(_) if threads > 1 && size >= PARALLEL_MIN
                && p.files_total <= 1
                && md.as_ref().map(simple_attributes).unwrap_or(false)
                && is_local_volume(from) && is_local_volume(to)
                && !has_seek_penalty(from) && !has_seek_penalty(to) => {
                copy_parallel(p, from, to, abort, size, threads)
            }
            _ => copy_file_ex(p, from, to, abort, 0),
        };
        // 墙钟总耗时（含系统缓存）登记进基准库，供自动模式选策略。
        if result.is_ok() {
            super::autopilot::record(bucket, effective, size, started.elapsed().as_millis() as u64);
        }
        result
    }

    /// Measured on the 6.90 GiB ISO, same volume: 7.47 s buffered -> 6.13 s
    /// unbuffered (+22%). Requires a sector-aligned file and (per measurement)
    /// a same-volume destination; cross-volume unbuffered took 14.56 s.
    const COPY_FILE_NO_BUFFERING: u32 = 0x1000;
    const SECTOR: u64 = 4096;

    fn simple_attributes(md: &std::fs::Metadata) -> bool {
        use std::os::windows::fs::MetadataExt;
        const SPECIAL: u32 = FILE_ATTRIBUTE_COMPRESSED | FILE_ATTRIBUTE_SPARSE_FILE
            | FILE_ATTRIBUTE_ENCRYPTED | FILE_ATTRIBUTE_REPARSE_POINT;
        md.file_attributes() & SPECIAL == 0
    }

    fn is_local_volume(path: &Path) -> bool {
        let s = path.to_string_lossy();
        if s.starts_with("\\\\") { return false; } // UNC network share
        let Some(root) = s.get(..3) else { return true; }; // relative path
        let wide: Vec<u16> = root.encode_utf16().chain(std::iter::once(0)).collect();
        let kind = unsafe { GetDriveTypeW(wide.as_ptr()) };
        kind != DRIVE_REMOTE && kind != DRIVE_CDROM
    }

    /// Parallel ranges help SSD/NVMe (deep queues, no seek cost) but make a
    /// spinning disk thrash its heads between ranges. Query the storage
    /// device's seek-penalty flag; on any failure assume SSD so the fast path
    /// is still available - the query is a hint, not a correctness gate.
    fn has_seek_penalty(path: &Path) -> bool {
        use std::mem::size_of;
        use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
        use windows_sys::Win32::Storage::FileSystem::{
            CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
        };
        use windows_sys::Win32::System::IO::DeviceIoControl;
        use windows_sys::Win32::System::Ioctl::{
            DEVICE_SEEK_PENALTY_DESCRIPTOR, IOCTL_STORAGE_QUERY_PROPERTY,
            PropertyStandardQuery, STORAGE_PROPERTY_QUERY,
            StorageDeviceSeekPenaltyProperty,
        };

        let Some(root) = path.to_string_lossy().get(..2).map(str::to_owned) else { return false; };
        if !root.ends_with(':') { return false; } // UNC / relative: no drive to query
        let device = format!("\\\\.\\{root}");
        let wide: Vec<u16> = device.encode_utf16().chain(std::iter::once(0)).collect();
        let h = unsafe {
            CreateFileW(wide.as_ptr(), 0, FILE_SHARE_READ | FILE_SHARE_WRITE,
                std::ptr::null(), OPEN_EXISTING, 0, std::ptr::null_mut())
        };
        if h == INVALID_HANDLE_VALUE { return false; }
        let query = STORAGE_PROPERTY_QUERY {
            PropertyId: StorageDeviceSeekPenaltyProperty,
            QueryType: PropertyStandardQuery,
            AdditionalParameters: [0],
        };
        let mut info: DEVICE_SEEK_PENALTY_DESCRIPTOR = unsafe { std::mem::zeroed() };
        let mut returned = 0u32;
        let ok = unsafe {
            DeviceIoControl(h, IOCTL_STORAGE_QUERY_PROPERTY,
                &query as *const _ as *const c_void, size_of::<STORAGE_PROPERTY_QUERY>() as u32,
                &mut info as *mut _ as *mut c_void, size_of::<DEVICE_SEEK_PENALTY_DESCRIPTOR>() as u32,
                &mut returned, std::ptr::null_mut())
        };
        unsafe { CloseHandle(h); }
        ok != 0 && info.IncursSeekPenalty != 0
    }

    /// Copy `size` bytes using `workers` independent handle pairs at disjoint
    /// offsets. Pre-sizing the destination avoids file-growth metadata churn
    /// and guarantees a clean EOF even though writes finish out of order.
    pub(super) fn copy_parallel(
        p: &Arc<Progress>,
        from: &Path,
        to: &Path,
        abort: &AtomicBool,
        size: u64,
        workers: usize,
    ) -> Result<(), String> {
        use std::fs::FileTimes;
        use std::io::{Read, Seek, SeekFrom, Write};
        use std::os::windows::fs::MetadataExt;
        use std::time::SystemTime;

        let md = std::fs::metadata(from).map_err(|e| e.to_string())?;
        {
            let dst = std::fs::File::create(to).map_err(|e| e.to_string())?;
            dst.set_len(size).map_err(|e| e.to_string())?;
        }

        let segment = size.div_ceil(workers as u64);
        let credited: Arc<AtomicU64> = Arc::new(AtomicU64::new(0));
        let outcomes: Vec<Result<(), String>> = std::thread::scope(|scope| {
            let mut handles = Vec::with_capacity(workers);
            for i in 0..workers {
                let start = (i as u64).saturating_mul(segment);
                let end = ((i + 1) as u64).saturating_mul(segment).min(size);
                if start >= end { continue; }
                let p = p.clone();
                let credited = credited.clone();
                handles.push(scope.spawn(move || -> Result<(), String> {
                    // Separate OS handles give each worker its own file
                    // pointer; a cloned handle would share it and corrupt the
                    // ranges. 4 MiB chunks keep syscalls coarse but progress
                    // and pause/cancel responsive.
                    let mut src = std::fs::File::open(from).map_err(|e| e.to_string())?;
                    let mut dst = std::fs::OpenOptions::new().write(true).open(to)
                        .map_err(|e| e.to_string())?;
                    src.seek(SeekFrom::Start(start)).map_err(|e| e.to_string())?;
                    dst.seek(SeekFrom::Start(start)).map_err(|e| e.to_string())?;
                    let mut buf = vec![0u8; CHUNK];
                    let mut pos = start;
                    while pos < end {
                        control(&p)?;
                        if abort.load(Ordering::Relaxed) {
                            return Err(CANCEL_TOKEN.into());
                        }
                        let want = (end - pos).min(CHUNK as u64) as usize;
                        let n = src.read(&mut buf[..want]).map_err(|e| e.to_string())?;
                        if n == 0 { return Err("源文件在复制过程中变短".into()); }
                        dst.write_all(&buf[..n]).map_err(|e| e.to_string())?;
                        pos += n as u64;
                        p.done.fetch_add(n as u64, Ordering::Relaxed);
                        credited.fetch_add(n as u64, Ordering::Relaxed);
                    }
                    Ok(())
                }));
            }
            handles.into_iter()
                .map(|h| h.join().unwrap_or_else(|_| Err("并行复制线程异常退出".into())))
                .collect()
        });

        if let Some(e) = outcomes.iter().filter_map(|r| r.as_ref().err()).next() {
            p.done.fetch_sub(credited.load(Ordering::Relaxed), Ordering::Relaxed);
            let _ = std::fs::remove_file(to);
            return Err(e.clone());
        }

        // Metadata must be applied after all writers finish, otherwise their
        // writes would immediately bump the destination's modified time again.
        if let Ok(f) = std::fs::OpenOptions::new().write(true).open(to) {
            let times = FileTimes::new()
                .set_accessed(md.accessed().unwrap_or(SystemTime::now()))
                .set_modified(md.modified().unwrap_or(SystemTime::now()));
            let _ = f.set_times(times);
        }
        let _ = std::fs::set_permissions(to, md.permissions());
        // set_permissions only carries the read-only bit; copy the other
        // user-visible attributes explicitly (hidden / system / archive).
        let attrs = md.file_attributes() & (0x1 | 0x2 | 0x4 | 0x20);
        if attrs != 0 {
            unsafe { SetFileAttributesW(wide(to).as_ptr(), attrs); }
        }
        Ok(())
    }

    pub(super) fn copy_file_ex(
        p: &Arc<Progress>, from: &Path, to: &Path, abort: &AtomicBool, flags: u32,
    ) -> Result<(), String> {
        let w_from = wide(from);
        let w_to = wide(to);
        let ctx = Ctx {
            p, abort,
            committed: AtomicU64::new(0),
            local: AtomicU64::new(0),
            flushed: AtomicU64::new(0),
            last_flush_ms: AtomicU64::new(0),
        };
        let ok = unsafe {
            CopyFileExW(
                w_from.as_ptr(),
                w_to.as_ptr(),
                Some(on_progress),
                &ctx as *const Ctx<'_> as *const c_void,
                std::ptr::null_mut(),
                flags,
            )
        };
        if ok != 0 {
            flush_pending(&ctx);
            return Ok(());
        }

        let code = unsafe { GetLastError() };
        rollback_file_progress(&ctx);

        if p.cancelled.load(Ordering::Relaxed) || abort.load(Ordering::Relaxed)
            || code == ERROR_REQUEST_ABORTED {
            let _ = std::fs::remove_file(to);
            return Err(CANCEL_TOKEN.into());
        }
        // A handful of filter drivers / remote volumes reject CopyFileEx.
        // Discard the partial destination and fall back; the byte counter was
        // rolled back above, so the stream loop re-credits from zero.
        if matches!(code, 1 | 5 | 50 | 87 | 120) {
            let _ = std::fs::remove_file(to);
            match copy_stream_fallback(p, from, to) {
                Ok(()) => return Ok(()),
                Err(e) if e == CANCEL_TOKEN || p.cancelled.load(Ordering::Relaxed) => {
                    let _ = std::fs::remove_file(to);
                    return Err(CANCEL_TOKEN.into());
                }
                Err(_) => {}
            }
        }
        Err(format!("复制 {} 失败：Windows 错误 {code}", from.display()))
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use super::super::{AtomicUsize, Mutex, OpKind, OpUnit};

        fn progress(total: u64) -> Arc<Progress> {
            Arc::new(Progress {
                id: 1, kind: OpKind::Copy, label: "copy".into(), detail: String::new(),
                started: Instant::now(), done: Arc::new(AtomicU64::new(0)), total,
                total_live: Arc::new(AtomicU64::new(0)),
                counting: AtomicBool::new(false),
                unit: OpUnit::Bytes, total_bytes: total,
                files_done: Arc::new(AtomicUsize::new(0)), files_total: 1,
                skipped: Arc::new(AtomicUsize::new(0)),
                finished: Arc::new(AtomicBool::new(false)),
                policy: Arc::new(Mutex::new(CopyPolicy::Single)),
                effective_policy: Arc::new(Mutex::new(CopyPolicy::Single)),
                auto_candidate: Arc::new(Mutex::new(None)),
                auto_tried: Arc::new(Mutex::new(Vec::new())),
                thread_limit: super::super::effective_thread_limit(4),
                finished_at: Arc::new(Mutex::new(None)),
                reported: AtomicBool::new(false),
                cancelled: Arc::new(AtomicBool::new(false)),
                paused: Arc::new(AtomicBool::new(false)),
                error: Arc::new(Mutex::new(None)),
            })
        }

        fn ctx<'a>(p: &'a Arc<Progress>, abort: &'a AtomicBool) -> Ctx<'a> {
            Ctx {
                p, abort,
                committed: AtomicU64::new(0),
                local: AtomicU64::new(0),
                flushed: AtomicU64::new(0),
                last_flush_ms: AtomicU64::new(0),
            }
        }

        #[test]
        fn flush_due_obeys_window_and_clock_rollback() {
            assert!(!flush_due(10, 15, 16), "5ms must remain buffered");
            assert!(flush_due(10, 26, 16), "16ms must become due");
            assert!(!flush_due(26, 20, 16), "clock rollback must not flush");
        }

        #[test]
        fn flush_progress_waits_for_window_then_writes_once() {
            let p = progress(32);
            p.done.store(10, Ordering::Relaxed);
            let no_abort = AtomicBool::new(false);
            let ctx = ctx(&p, &no_abort);

            credit_transferred(&ctx, 4, 5);
            assert_eq!(p.done.load(Ordering::Relaxed), 10);
            assert_eq!(ctx.local.load(Ordering::Relaxed), 4);
            credit_transferred(&ctx, 10, 15);
            assert_eq!(p.done.load(Ordering::Relaxed), 10);
            assert_eq!(ctx.local.load(Ordering::Relaxed), 10);

            credit_transferred(&ctx, 16, 16);
            assert_eq!(p.done.load(Ordering::Relaxed), 26);
            assert_eq!(ctx.committed.load(Ordering::Relaxed), 16);
            assert_eq!(ctx.local.load(Ordering::Relaxed), 0);
            assert_eq!(ctx.flushed.load(Ordering::Relaxed), 16);
            assert_eq!(ctx.last_flush_ms.load(Ordering::Relaxed), 16);
        }

        #[test]
        fn flush_success_writes_tail_bytes() {
            let p = progress(20);
            p.done.store(7, Ordering::Relaxed);
            let no_abort = AtomicBool::new(false);
            let ctx = ctx(&p, &no_abort);

            credit_transferred(&ctx, 4, 5);
            credit_transferred(&ctx, 10, 16);
            credit_transferred(&ctx, 13, 20);
            assert_eq!(p.done.load(Ordering::Relaxed), 17);
            flush_pending(&ctx);
            assert_eq!(p.done.load(Ordering::Relaxed), 20);
            assert_eq!(ctx.local.load(Ordering::Relaxed), 0);
            assert_eq!(ctx.flushed.load(Ordering::Relaxed), 13);
            flush_pending(&ctx);
            assert_eq!(p.done.load(Ordering::Relaxed), 20, "empty flush must be a no-op");
        }

        #[test]
        fn flush_failure_rolls_back_only_published_bytes() {
            let p = progress(32);
            let no_abort = AtomicBool::new(false);
            let ctx = ctx(&p, &no_abort);

            credit_transferred(&ctx, 4, 5);
            credit_transferred(&ctx, 10, 16);
            credit_transferred(&ctx, 13, 20);
            assert_eq!(p.done.load(Ordering::Relaxed), 10);
            assert_eq!(ctx.local.load(Ordering::Relaxed), 3);

            rollback_file_progress(&ctx);
            assert_eq!(p.done.load(Ordering::Relaxed), 0, "unflushed bytes must not underflow done");
            assert_eq!(ctx.committed.load(Ordering::Relaxed), 0);
            assert_eq!(ctx.local.load(Ordering::Relaxed), 0);
            assert_eq!(ctx.flushed.load(Ordering::Relaxed), 0);
        }

        #[test]
        fn flush_rollback_allows_fallback_to_restart_from_zero() {
            let p = progress(14);
            p.done.store(40, Ordering::Relaxed);
            let no_abort = AtomicBool::new(false);
            let ctx = ctx(&p, &no_abort);
            credit_transferred(&ctx, 3, 5);
            credit_transferred(&ctx, 8, 16);
            credit_transferred(&ctx, 10, 20);
            rollback_file_progress(&ctx);
            assert_eq!(p.done.load(Ordering::Relaxed), 40);

            let nonce = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
            let dir = std::env::temp_dir().join(format!(
                "zf-task8-fallback-{}-{nonce}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            let from = dir.join("src.bin");
            let to = dir.join("dst.bin");
            std::fs::write(&from, b"fallback bytes").unwrap();
            copy_stream_fallback(&p, &from, &to).unwrap();
            assert_eq!(std::fs::read(&to).unwrap(), b"fallback bytes");
            assert_eq!(p.done.load(Ordering::Relaxed), 54);
            let _ = std::fs::remove_dir_all(&dir);
        }
    }
}

struct CopyTask {
    from: PathBuf,
    to: PathBuf,
    /// Cross-volume move: unlink the source after the copy succeeded.
    move_after: bool,
}

/// Try every worker's queue without blocking first. Only when all queues are
/// full do we block on one of them, which is the memory ceiling (128 × N).
/// `try_send` gives the task back on Full/Disconnected, so no cloning needed.
///
/// The round-robin start matters: always probing sender[0] first would keep
/// that one queue busy forever while the other three workers sit idle, i.e.
/// the "parallel" pipeline would silently degrade to one worker.
fn dispatch(senders: &[SyncSender<CopyTask>], mut task: CopyTask) -> bool {
    if senders.is_empty() { return false; }
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let start = NEXT.fetch_add(1, Ordering::Relaxed) % senders.len();
    for k in 0..senders.len() {
        let s = &senders[(start + k) % senders.len()];
        match s.try_send(task) {
            Ok(()) => return true,
            Err(TrySendError::Full(t)) | Err(TrySendError::Disconnected(t)) => { task = t; }
        }
    }
    senders[start].send(task).is_ok()
}

fn auto_policy_for_bucket(
    policy: CopyPolicy,
    candidate: Option<AutoCandidate>,
    bucket: &str,
) -> CopyPolicy {
    if policy == CopyPolicy::Auto {
        candidate.filter(|c| c.bucket == bucket).map(|c| c.policy).unwrap_or(policy)
    } else {
        policy
    }
}

fn may_probe_bucket(bucket: &str, has_history: bool) -> bool {
    has_history || !matches!(bucket, "remote_large" | "removable_large")
}

/// 文件边界处给自动模式一次纠偏机会。worker 在下一个文件会读到新的候选。
/// 分桶必须使用该文件真实的源/目的路径，不能假设所有文件都在同卷。
fn auto_probe(p: &Arc<Progress>, size: u64, from: &Path, to: &Path) {
    let same = same_volume(from, to);
    let source = classify_drive(from);
    let dest = classify_drive(to);
    let bucket = autopilot::bucket(size, same, size.is_multiple_of(4096), source, dest);
    if !may_probe_bucket(bucket, autopilot::best(bucket).is_some()) { return; }
    if let Some(next) = autopilot::should_switch(
        p, bucket, p.thread_limit, p.files_done.load(Ordering::Relaxed)) {
        if let Ok(mut g) = p.auto_candidate.lock() {
            *g = Some(AutoCandidate { bucket, policy: next });
        }
    }
}

/// Sample top-level source sizes off the UI thread. Only `run_job` calls this
/// in production; `submit` must remain free of filesystem I/O.
fn sample_average_source_size(sources: &[PathBuf]) -> u64 {
    const SAMPLE: usize = 64;
    let sampled = sources.len().min(SAMPLE);
    if sampled == 0 { return 0; }
    let total = sources.iter().take(SAMPLE).fold(0u64, |total, source| {
        let size = match std::fs::metadata(source) {
            Ok(m) if m.is_file() => m.len(),
            // A directory's real size is unknown until the worker walks it.
            Ok(m) if m.is_dir() => 64 * 1024,
            _ => 4096,
        };
        total.saturating_add(size)
    });
    total / sampled as u64
}

/// Auto 无历史时的纯启发式：只有"多且小"（≥16 个且平均 <8 MiB）
/// 才上高并发，其余单线程；结果始终钳制在安全线程上限内。
fn heuristic_batch_workers(files: usize, avg_source_size: u64, limit: usize) -> usize {
    let limit = limit.clamp(1, 16);
    if files >= 16 && avg_source_size < 8 * 1024 * 1024 {
        limit.clamp(1, 8)
    } else {
        1
    }
}

/// 多文件批量的 worker 数由策略决定。`Single`/`NoBuffer` 是严格单线程；
/// `Multi(n)` 用 n 个 worker 重叠文件 I/O；`Auto` 查实测基准挑最快策略，
/// 无历史时按来源平均大小选择保守启发式。所有结果都钳制到 `p.thread_limit`
/// （已按并发路数分摊的安全上限），防止线程/内存失控。
fn batch_workers(p: &Progress, avg_source_size: u64) -> usize {
    let limit = p.thread_limit.clamp(1, 16);
    let requested = p.policy.lock().ok().map(|g| *g).unwrap_or(CopyPolicy::Auto);
    match requested {
        CopyPolicy::Single | CopyPolicy::NoBuffer => 1,
        CopyPolicy::Multi(n) => (n as usize).clamp(1, limit),
        CopyPolicy::Auto => {
            // 优先用本机多文件实测历史。没有历史时按真机基准（E: NVMe
            // 同盘）的启发式：
            //   200×1 MiB   Single 0.129s → Multi8 0.034s（快 3.8×）
            //   40×16 MiB   各策略 0.19–0.20s（无差异）
            //   8×128 MiB   Single 0.266s 最快，多线程反而 0.34–0.44s
            // 故只有"多且小"（≥16 个且平均 <8 MiB）才上高并发，其余单线程。
            if let Some(w) = autopilot::best_batch_workers(p.files_total) {
                w.clamp(1, limit)
            } else {
                heuristic_batch_workers(p.files_total, avg_source_size, limit)
            }
        },
    }
}

fn ensure_dir(path: &Path, made: &mut HashSet<PathBuf>) -> Result<(), String> {
    if made.contains(path) { return Ok(()); }
    // `made` 只收录本次任务真正新建的目录（对齐 Explorer 的合并语义判断）：
    // 嵌套文件的冲突检测只在「目标目录已存在」时进行，新建目录里不可能
    // 有同名项，省掉整树 exists() 扫描。
    let existed = path.exists();
    // The DLL export is a one-line `create_dir_all` wrapper. Calling it here
    // would add an FFI hop plus a UTF-8 encode/decode for every directory,
    // which dominates a folder tree made of thousands of empty directories.
    // This is the same local, idempotent operation the core component uses.
    std::fs::create_dir_all(path).map_err(|e| e.to_string())?;
    if !existed { made.insert(path.to_path_buf()); }
    Ok(())
}

fn run_copy_task(p: &Arc<Progress>, task: &CopyTask, abort: &AtomicBool) -> Result<(), String> {
    control(p)?;
    #[cfg(windows)]
    fast_copy::copy(p, &task.from, &task.to, abort)?;
    #[cfg(not(windows))]
    {
        let _ = abort;
        copy_stream_fallback(p, &task.from, &task.to)?;
    }
    if task.move_after { loader::core_remove_file(&task.from)?; }
    p.files_done.fetch_add(1, Ordering::Relaxed);
    Ok(())
}

/// Iterative bounded walk + bounded parallel copy. The producer (this thread)
/// serialises path allocation and directory creation, so two workers can never
/// race for the same destination name; workers only touch disjoint files.
fn copy_or_move(p: &Arc<Progress>, sources: &[PathBuf], dest: Option<&Path>, is_move: bool,
                conflict: ConflictPolicy, avg_source_size: u64) -> Result<(), String> {
    let dest = dest.ok_or("缺少目标目录")?;
    // Explorer 会拒绝「目标位于源内部」的提交；放行会让生产者在往目标写入
    // 的同时遍历同一棵源树，递归复制直到塞满磁盘。
    for src in sources {
        if dest_inside_source(src, dest) {
            return Err(format!(
                "无法将「{}」复制或移动到其自身内部，请选择其他目标文件夹",
                src.file_name().map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| src.to_string_lossy().into_owned())));
        }
    }
    // Single file: no worker thread and no queue. For a 1 KiB file a thread
    // spawn plus a channel hop would be a large fraction of the whole copy.
    if sources.len() == 1 {
        let name = sources[0].file_name().map(|n| n.to_string_lossy().into_owned());
        if let (Some(_), Ok(md)) = (name, std::fs::metadata(&sources[0])) {
            if !md.is_dir() {
                let mut used = HashSet::new();
                let Some(to) = resolve_top(&sources[0], dest, conflict, is_move,
                                           &mut used, p) else { return Ok(()); };
                let size = md.len();
                p.total_live.fetch_add(size, Ordering::Relaxed);
                p.counting.store(false, Ordering::Relaxed);
                if is_move && loader::core_rename(&sources[0], &to).is_ok() {
                    p.done.fetch_add(size, Ordering::Relaxed);
                    p.files_done.fetch_add(1, Ordering::Relaxed);
                    return Ok(());
                }
                let no_abort = AtomicBool::new(false);
                let task = CopyTask { from: sources[0].clone(), to, move_after: is_move };
                return run_copy_task(p, &task, &no_abort);
            }
        }
    }
    // Worker count follows the selected copy policy (safe-clamped). A single
    // large file is already handled above by one synchronous kernel call.
    let workers = batch_workers(p, avg_source_size);
    let mut senders: Vec<SyncSender<CopyTask>> = Vec::with_capacity(workers);
    let mut receivers = Vec::with_capacity(workers);
    for _ in 0..workers {
        let (tx, rx) = sync_channel::<CopyTask>(128);
        senders.push(tx);
        receivers.push(rx);
    }

    let abort = Arc::new(AtomicBool::new(false));
    let job_err: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let mut moved_trees: Vec<PathBuf> = Vec::new();

    let produced: Result<(), String> = std::thread::scope(|scope| {
        for rx in receivers.drain(..) {
            let p = p.clone();
            let abort = abort.clone();
            let job_err = job_err.clone();
            scope.spawn(move || {
                while let Ok(task) = rx.recv() {
                    if p.cancelled.load(Ordering::Relaxed) || abort.load(Ordering::Relaxed) {
                        break;
                    }
                    if let Err(e) = run_copy_task(&p, &task, &abort) {
                        if e != CANCEL_TOKEN {
                            if let Ok(mut g) = job_err.lock() {
                                if g.is_none() { *g = Some(e); }
                            }
                            abort.store(true, Ordering::Relaxed);
                        }
                        break;
                    }
                }
            });
        }
        let r = produce_tasks(p, &senders, sources, dest, is_move, conflict, &abort, &mut moved_trees);
        p.counting.store(false, Ordering::Relaxed);
        // Closing every sender drains the workers and joins them at scope end.
        senders.clear();
        r
    });

    let reported_err = job_err.lock().ok().and_then(|g| g.clone());
    // Never remove a source tree after a failed / cancelled / aborted move:
    // some files may not have been copied yet. The original serial worker had
    // the same guarantee because `?` returned before `core_remove_tree`.
    let clean = reported_err.is_none()
        && produced.is_ok()
        && !p.cancelled.load(Ordering::Relaxed)
        && !abort.load(Ordering::Relaxed);
    if let Some(e) = reported_err { return Err(e); }
    produced?;
    // Cross-volume directory moves: files are already unlinked by the workers,
    // only the empty source tree remains.
    if clean {
        for d in moved_trees { let _ = loader::core_remove_tree(&d); }
    }
    Ok(())
}

fn produce_tasks(
    p: &Arc<Progress>,
    senders: &[SyncSender<CopyTask>],
    sources: &[PathBuf],
    dest: &Path,
    is_move: bool,
    conflict: ConflictPolicy,
    abort: &AtomicBool,
    moved_trees: &mut Vec<PathBuf>,
) -> Result<(), String> {
    let mut made: HashSet<PathBuf> = HashSet::new();
    let mut used: HashSet<PathBuf> = HashSet::new();
    // 嵌套层级各自的候选名登记表（KeepBoth 的 `X - 副本 (i)` 序列按目录隔离）。
    let mut nested_used: HashMap<PathBuf, HashSet<PathBuf>> = HashMap::new();
    for src in sources {
        control(p)?;
        if abort.load(Ordering::Relaxed) { break; }
        let md = std::fs::metadata(src).ok();
        let is_dir = md.as_ref().map(|m| m.is_dir()).unwrap_or(false);
        let size = md.as_ref().map(|m| m.len()).unwrap_or(0);

        if is_dir {
            let Some(root) = resolve_top(src, dest, conflict, is_move, &mut used, p) else { continue };
            // Same-volume directory move is a single metadata operation.
            // Reading even one file here would be a massive regression for a
            // folder containing thousands of items.
            if is_move && loader::core_rename(src, &root).is_ok() {
                p.total_live.fetch_add(64 * 1024, Ordering::Relaxed);
                p.done.fetch_add(64 * 1024, Ordering::Relaxed);
                p.files_done.fetch_add(1, Ordering::Relaxed);
                continue;
            }
            ensure_dir(&root, &mut made)?;
            let mut stack: VecDeque<(PathBuf, PathBuf)> = VecDeque::new();
            stack.push_back((src.clone(), root));
            while let Some((dir, target)) = stack.pop_front() {
                control(p)?;
                if abort.load(Ordering::Relaxed) { break; }
                ensure_dir(&target, &mut made)?;
                let rd = std::fs::read_dir(&dir).map_err(|e| e.to_string())?;
                let mut subdirs: Vec<(PathBuf, PathBuf)> = Vec::new();
                for de in rd.flatten() {
                    control(p)?;
                    if abort.load(Ordering::Relaxed) { break; }
                    // file_type() comes from the FindFirstFile/FindNextFile
                    // cache - zero extra syscalls, unlike path.is_dir() +
                    // path.is_file() which used to stat every entry twice.
                    let ft = match de.file_type() { Ok(f) => f, Err(_) => continue };
                    let path = de.path();
                    let to = target.join(de.file_name());
                    if ft.is_dir() {
                        subdirs.push((path, to));
                        continue;
                    }
                    let mut to = to;
                    // 冲突检测只需针对「目标目录已存在」的层级：ensure_dir
                    // 刚新建的目录（made 含 target）里不可能有同名项，直接
                    // 跳过 exists() 探测。
                    if !made.contains(&target) && to.exists() {
                        match conflict {
                            ConflictPolicy::Replace => {}
                            ConflictPolicy::Skip => {
                                p.skipped.fetch_add(1, Ordering::Relaxed);
                                p.files_done.fetch_add(1, Ordering::Relaxed);
                                continue;
                            }
                            ConflictPolicy::KeepBoth => {
                                let leaf = path.file_name()
                                    .map(|n| n.to_string_lossy().into_owned())
                                    .unwrap_or_default();
                                let used = nested_used.entry(target.clone())
                                    .or_insert_with(HashSet::new);
                                to = alloc_dest(&target, &leaf, used);
                            }
                        }
                    }
                    let size = de.metadata().map(|m| m.len()).unwrap_or(0);
                    p.total_live.fetch_add(size, Ordering::Relaxed);
                    let task = CopyTask { from: path, to, move_after: is_move };
                    auto_probe(p, size, &task.from, &task.to);
                    if !dispatch(senders, task) { return Ok(()); }
                }
                for pair in subdirs { stack.push_back(pair); }
            }
            // Only a fully walked tree is safe to remove later.
            if is_move && !abort.load(Ordering::Relaxed)
                && !p.cancelled.load(Ordering::Relaxed) {
                moved_trees.push(src.clone());
            }
        } else {
            let Some(to) = resolve_top(src, dest, conflict, is_move, &mut used, p) else { continue };
            p.total_live.fetch_add(size, Ordering::Relaxed);
            // Same-volume rename: no bytes are read at all.
            if is_move && loader::core_rename(src, &to).is_ok() {
                p.done.fetch_add(size, Ordering::Relaxed);
                p.files_done.fetch_add(1, Ordering::Relaxed);
                continue;
            }
            let task = CopyTask { from: src.clone(), to, move_after: is_move };
            auto_probe(p, size, &task.from, &task.to);
            if !dispatch(senders, task) { return Ok(()); }
        }
    }
    Ok(())
}

/// Delete to the recycle bin in batches. `trash::delete(path)` internally
/// creates one COM `IFileOperation` per call; for 5 000 small files that is
/// 5 000 COM object creations plus 5 000 `PerformOperations` calls. One
/// `trash::delete_all` per 64 items collapses that into ~78 Shell operations.
/// A failed batch falls back to per-item handling so permission errors still
/// reach the existing single UAC prompt path.
/// 删除任务每处理完一项就同时推进字节位（条目计数）和文件计数。
/// 快路径以前只推文件数，导致 done 在整段删除里恒为 0。
fn credit_delete_item(p: &Progress) {
    p.done.fetch_add(1, Ordering::Relaxed);
    p.files_done.fetch_add(1, Ordering::Relaxed);
}

fn delete_all(p: &Arc<Progress>, sources: &[PathBuf]) -> Result<(), String> {
    const BATCH: usize = 64;
    let mut denied: Vec<PathBuf> = Vec::new();
    // Non-permission failures are collected rather than returned on the spot:
    // one file held open by another program used to abort the whole job and
    // leave the remaining items untouched.
    let mut failed: Vec<(PathBuf, String)> = Vec::new();
    // Fast path first: on a local NTFS drive whose bin is already laid out for
    // this user, an item goes to the bin by writing its `$I` record and
    // renaming it, without the copy engine visiting (and antivirus scanning)
    // every file inside. Anything the fast path can't prove safe stays in
    // `left` and goes through the engine below.
    let mut fast = crate::fast_recycle::Batch::default();
    let mut left: Vec<PathBuf> = Vec::new();
    for s in sources {
        control(p)?;
        // 删除是条目型任务：每处理完一项就推进一次 done，否则快路径下
        // 整个删除过程 done 恒为 0，窗口只会从 0% 直接闪到 100%。
        if !s.exists() { credit_delete_item(p); continue; }
        match fast.recycle(s) {
            Some(_) => credit_delete_item(p),
            None => left.push(s.clone()),
        }
    }
    fast.finish();

    for batch in left.chunks(BATCH) {
        control(p)?;
        // One IFileOperation over a directory tree can block for seconds with
        // no cancel point (the reason recycle::run_chunked handles Shell
        // items one at a time). Batching is only safe for plain files.
        let contains_tree = batch.iter().any(|x| x.is_dir());
        let batched = !contains_tree
            && trash::delete_all(batch.iter().map(|x| x.as_path())).is_ok();
        if batched {
            for _ in 0..batch.len() { credit_delete_item(p); }
        } else {
            for s in batch {
                // A partially successful IFileOperation may already have
                // removed some of the batch; do not report those as failures.
                if !s.exists() { credit_delete_item(p); continue; }
                match crate::recycle::trash_path(s) {
                    Ok(()) => {}
                    // C:\ 根目录 / Program Files 等受限位置先攒起来，循环结束后
                    // 只提权一次。逐项提权会弹 N 个 UAC，看起来就是「卡 N 下」。
                    Err(e) if crate::recycle::is_denied(&e) => denied.push(s.clone()),
                    Err(e) => failed.push((s.clone(), e.to_string())),
                }
                credit_delete_item(p);
            }
        }
    }
    if !failed.is_empty() {
        return Err(explain_delete_failures(&failed));
    }
    if denied.is_empty() { return Ok(()); }
    crate::notify::push(
        format!("{} 项需要管理员权限，正在请求授权…", denied.len()), false);
    crate::newitem::elevate_trash_batch(&denied)?;
    crate::notify::push("已以管理员权限移入回收站".into(), false);
    Ok(())
}

/// Turns failed deletes into one readable message. "Access denied" on a file a
/// program holds open is reported as such, with the program's name and PID, so
/// the user knows what to close instead of seeing a bare error code.
///
/// Lookups are capped: each one walks the folder for a lock, and a failed batch
/// of thousands must not turn into minutes of extra work.
fn explain_delete_failures(failed: &[(PathBuf, String)]) -> String {
    const SHOW: usize = 3;
    let mut parts = Vec::new();
    for (path, err) in failed.iter().take(SHOW) {
        let name = path.file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.display().to_string());
        let holders = crate::filelock::holders(path);
        if holders.is_empty() {
            parts.push(format!("{name}：{err}"));
        } else {
            let who = holders.iter().take(2)
                .map(|h| format!("{} (PID {})", h.name, h.pid))
                .collect::<Vec<_>>().join("、");
            let more = if holders.len() > 2 { " 等" } else { "" };
            parts.push(format!("{name} 被 {who}{more} 占用"));
        }
    }
    let tail = if failed.len() > SHOW {
        format!(" 等 {} 项", failed.len())
    } else {
        String::new()
    };
    format!("{} 项无法删除：{}{tail}", failed.len(), parts.join("；"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn progress(id: u64, total: u64) -> Arc<Progress> {
        Arc::new(Progress {
            id, kind: OpKind::Copy, label: "copy".into(), detail: String::new(),
            started: Instant::now(), done: Arc::new(AtomicU64::new(0)), total,
            total_live: Arc::new(AtomicU64::new(0)),
            counting: AtomicBool::new(false),
            unit: OpUnit::Bytes, total_bytes: total,
            files_done: Arc::new(AtomicUsize::new(0)), files_total: 1,
            skipped: Arc::new(AtomicUsize::new(0)),
            finished: Arc::new(AtomicBool::new(false)),
            policy: Arc::new(Mutex::new(CopyPolicy::Single)),
            effective_policy: Arc::new(Mutex::new(CopyPolicy::Single)),
            auto_candidate: Arc::new(Mutex::new(None)),
            auto_tried: Arc::new(Mutex::new(Vec::new())),
            thread_limit: effective_thread_limit(4),
            finished_at: Arc::new(Mutex::new(None)),
            reported: AtomicBool::new(false),
            cancelled: Arc::new(AtomicBool::new(false)),
            paused: Arc::new(AtomicBool::new(false)),
            error: Arc::new(Mutex::new(None)),
        })
    }

    fn finished_card(at: Instant) -> Arc<Progress> {
        let p = progress(1, 4096);
        p.done.store(4096, Ordering::Relaxed);
        p.finished.store(true, Ordering::Relaxed);
        if let Ok(mut g) = p.finished_at.lock() { *g = Some(at); }
        p
    }

    #[test]
    fn submit_does_not_stat_on_ui_thread() {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let missing = std::env::temp_dir()
            .join(format!("zenfile-task7-missing-{}-{nonce}", std::process::id()));
        assert!(!missing.exists(), "test source must not exist");

        let mut q = OpQueue::new();
        q.submit(OpKind::Copy, vec![missing], None);
        let job = q.pending.front().expect("job queued");
        assert_eq!(job.total, 0, "submit must leave byte total for the worker");
        assert_eq!(job.total_bytes, 0, "submit must not sample source sizes");
        assert_eq!(job.files, 1, "source count is known without filesystem I/O");
    }

    fn missing_download_dest() -> PathBuf {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!(
            "zf-task7-download-missing-{}-{nonce}",
            std::process::id()
        ))
    }

    fn download_spec(dest: PathBuf) -> crate::cloud::download::DownloadSpec {
        crate::cloud::download::DownloadSpec {
            provider: "mock".into(),
            remote_path: "/readme.txt".into(),
            dest,
            size: 4 * 1024 * 1024,
        }
    }

    #[test]
    fn submit_download_records_remote_metadata_without_network_or_filesystem_io() {
        let dest = missing_download_dest();
        assert!(!dest.exists(), "download destination must not exist before submit");
        let mut q = OpQueue::new();
        q.install_cloud_manager(Arc::new(crate::cloud::CloudManager::unavailable()));

        q.submit_download(download_spec(dest.clone()));

        assert!(!dest.exists(), "submit must not create destination directories or files");
        assert!(q.active.is_empty(), "submit must not start network work");
        let job = q.pending.front().expect("download job queued");
        assert_eq!(job.kind, OpKind::Download);
        assert_eq!(job.total, 4 * 1024 * 1024);
        assert_eq!(job.unit, OpUnit::Bytes);
        assert_eq!(job.files, 1);
        assert_eq!(job.detail, format!("mock · /readme.txt → {}", dest.display()));
        let spec = job.cloud_download.as_ref().expect("download spec retained");
        assert_eq!(spec.dest, dest);
        assert_eq!(spec.size, 4 * 1024 * 1024);
        let p = start_job(7, job, 1);
        assert_eq!(p.kind, OpKind::Download);
        assert!(!p.counting.load(Ordering::Relaxed));
        assert_eq!(p.total, 4 * 1024 * 1024);
        assert_eq!(p.files_total, 1);
    }

    #[test]
    #[cfg(debug_assertions)]
    fn submit_download_job_dispatches_through_installed_manager() {
        let root = missing_download_dest();
        let dest = root.join("file.bin");
        let manager = Arc::new(crate::cloud::CloudManager::with_vault(
            crate::cloud::creds::Vault::new(root.join("vault")),
        ));
        manager.sessions.lock().unwrap().insert(
            "mock".into(),
            crate::cloud::provider::Session {
                provider: "mock".into(),
                account: "demo".into(),
                secret: "session=demo".into(),
                expires_at: None,
            },
        );
        let mut q = OpQueue::new();
        q.install_cloud_manager(Arc::clone(&manager));
        q.submit_download(crate::cloud::download::DownloadSpec {
            provider: "mock".into(),
            remote_path: "/readme.txt".into(),
            dest: dest.clone(),
            size: 1024 * 1024,
        });
        let job = q.pending.pop_front().expect("download job queued");
        let p = start_job(9, &job, 1);

        run_job(p.clone(), job, Some(manager), q.download_dests.clone());

        assert!(p.finished.load(Ordering::Relaxed));
        assert!(
            p.error.lock().unwrap().is_none(),
            "download dispatch error: {:?}",
            p.error.lock().unwrap()
        );
        assert_eq!(p.done.load(Ordering::Relaxed), 1024 * 1024);
        assert_eq!(p.files_done.load(Ordering::Relaxed), 1);
        assert_eq!(std::fs::metadata(&dest).unwrap().len(), 1024 * 1024);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn submit_download_allocates_distinct_pending_names_without_probing_disk() {
        let dest = missing_download_dest();
        let mut q = OpQueue::new();
        q.install_cloud_manager(Arc::new(crate::cloud::CloudManager::unavailable()));

        q.submit_download(download_spec(dest.clone()));
        q.submit_download(download_spec(dest.clone()));

        assert_eq!(q.pending.len(), 2);
        let first = q.pending[0].cloud_download.as_ref().unwrap().dest.clone();
        let second = q.pending[1].cloud_download.as_ref().unwrap().dest.clone();
        assert_eq!(first, dest);
        assert_ne!(first, second);
        assert!(!first.exists() && !second.exists());
    }

    #[test]
    fn submit_download_case_aliases_get_distinct_destinations() {
        let dest = missing_download_dest().join("File.bin");
        let mut q = OpQueue::new();
        q.install_cloud_manager(Arc::new(crate::cloud::CloudManager::unavailable()));

        q.submit_download(download_spec(dest.clone()));
        q.submit_download(download_spec(dest.with_file_name("file.bin")));

        let first = q.pending[0].cloud_download.as_ref().unwrap().dest.clone();
        let second = q.pending[1].cloud_download.as_ref().unwrap().dest.clone();
        assert_eq!(first, dest);
        assert_eq!(second, dest.with_file_name("file - 副本 (2).bin"));
        assert!(!first.exists() && !second.exists());
    }

    #[test]
    fn submit_download_failure_releases_destination_for_retry() {
        let dest = missing_download_dest();
        let mut q = OpQueue::new();
        q.install_cloud_manager(Arc::new(crate::cloud::CloudManager::unavailable()));
        q.submit_download(download_spec(dest.clone()));

        q.tick();
        let worker = q.active[0].clone();
        let deadline = Instant::now() + Duration::from_secs(5);
        while !worker.finished.load(Ordering::Relaxed) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(worker.finished.load(Ordering::Relaxed), "worker did not finish");
        assert!(worker.error.lock().unwrap().is_some(), "worker must fail without a provider");

        q.submit_download(download_spec(dest.clone()));

        assert_eq!(q.pending[0].cloud_download.as_ref().unwrap().dest, dest);
    }

    #[test]
    fn submit_download_cancel_releases_destination_only_after_worker_finishes() {
        let dest = missing_download_dest();
        let mut q = OpQueue::new();
        q.install_cloud_manager(Arc::new(crate::cloud::CloudManager::unavailable()));
        q.submit_download(download_spec(dest.clone()));
        let job = q.pending.pop_front().unwrap();
        let worker = start_job(17, &job, 1);
        q.start_download_job(worker.id, &job);
        q.active.push(worker.clone());
        q.cancel(worker.id);

        q.submit_download(download_spec(dest.clone()));
        assert_ne!(
            q.pending[0].cloud_download.as_ref().unwrap().dest,
            dest,
            "a cancelled but still-running worker must retain its destination"
        );

        run_job(worker.clone(), job, None, q.download_dests.clone());

        assert!(worker.finished.load(Ordering::Relaxed));
        q.submit_download(download_spec(dest.clone()));
        assert_eq!(q.pending[1].cloud_download.as_ref().unwrap().dest, dest);
    }

    #[test]
    fn successful_download_keeps_reservation_after_late_cancel() {
        let dest = missing_download_dest();
        let mut q = OpQueue::new();
        q.install_cloud_manager(Arc::new(crate::cloud::CloudManager::unavailable()));
        q.submit_download(download_spec(dest.clone()));
        let job = q.pending.pop_front().unwrap();
        let worker = start_job(17, &job, 1);
        q.start_download_job(worker.id, &job);
        worker.files_done.store(1, Ordering::Relaxed);
        worker.cancelled.store(true, Ordering::Relaxed);

        release_finished_download_reservation(&worker, &job, true, &q.download_dests);

        assert!(
            q.download_dests
                .lock()
                .unwrap()
                .contains_key(&download_dest_key(&dest)),
            "a successful final must stay reserved even if cancel arrives late"
        );
    }

    #[test]
    fn submit_download_rejects_missing_manager_and_invalid_identity_or_destination() {
        let mut q = OpQueue::new();
        q.submit_download(download_spec(missing_download_dest()));
        assert!(q.pending.is_empty());
        assert!(q.messages.back().is_some_and(|(_, error)| *error));

        let valid_dest = missing_download_dest();
        let mut invalid = Vec::new();
        let mut spec = download_spec(valid_dest.clone());
        spec.provider = "../bad".into();
        invalid.push(spec);
        let mut spec = download_spec(valid_dest.clone());
        spec.remote_path = "/../escape".into();
        invalid.push(spec);
        let mut spec = download_spec(valid_dest.clone());
        spec.remote_path = "readme.txt".into();
        invalid.push(spec);
        invalid.push(download_spec(PathBuf::from("relative.bin")));
        invalid.push(download_spec(PathBuf::from(r"\\server\share\file.bin")));
        invalid.push(download_spec(PathBuf::from(r"C:\")));
        invalid.push(download_spec(valid_dest.join("bad:name.bin")));
        invalid.push(download_spec(valid_dest.join("CON.txt")));

        for spec in invalid {
            let mut q = OpQueue::new();
            q.install_cloud_manager(Arc::new(crate::cloud::CloudManager::unavailable()));
            q.submit_download(spec);
            assert!(q.pending.is_empty(), "invalid download must not be queued");
            assert!(q.messages.back().is_some_and(|(_, error)| *error));
        }
    }

    #[test]
    fn submit_marks_the_operation_window_to_open() {
        let mut q = OpQueue::new();
        assert!(!q.take_just_submitted());
        q.submit(OpKind::Delete, vec![PathBuf::from("zenfile-instant-delete")], None);
        assert!(q.take_just_submitted(), "秒删也必须先开操作窗口");
        assert!(!q.take_just_submitted(), "标记只能消费一次");
    }

    #[test]
    fn delete_progress_advances_per_item() {
        let p = progress(3, 3);
        assert_eq!(p.done.load(Ordering::Relaxed), 0);
        credit_delete_item(&p);
        assert_eq!(p.done.load(Ordering::Relaxed), 1,
                   "快路径删除必须逐项推进进度，不能等结束才补成 100%");
        assert_eq!(p.files_done.load(Ordering::Relaxed), 1);
        credit_delete_item(&p);
        assert_eq!(p.fraction(), 2.0 / 3.0);
    }

    #[test]
    fn delete_and_new_folder_submit_item_totals_without_io() {
        let mut q = OpQueue::new();
        let sources = vec![
            PathBuf::from("zenfile-task7-fix2-missing-a"),
            PathBuf::from("zenfile-task7-fix2-missing-b"),
        ];
        q.submit(OpKind::Delete, sources.clone(), None);
        let job = q.pending.front().expect("delete job queued");
        assert_eq!(job.unit, OpUnit::Items, "delete advances by item count");
        assert_eq!(job.total, sources.len() as u64);
        assert_eq!(job.total_bytes, 0, "submit must not inspect source sizes");
        assert_eq!(job.files, sources.len());

        let mut q = OpQueue::new();
        let target = PathBuf::from("zenfile-task7-fix2-new-folder");
        q.submit(OpKind::NewFolder, vec![target.clone()], Some(target));
        let job = q.pending.front().expect("new-folder job queued");
        assert_eq!(job.unit, OpUnit::Items, "new folder is one item");
        assert_eq!(job.total, 1);
        assert_eq!(job.total_bytes, 0, "submit must not inspect source sizes");
        assert_eq!(job.files, 1);
    }

    #[test]
    fn new_folder_completion_counts_only_successful_creation() {
        let mut q = OpQueue::new();
        let target = PathBuf::from("zenfile-new-folder-progress");
        q.submit(OpKind::NewFolder, vec![target.clone()], Some(target));
        let job = q.pending.front().expect("new-folder job queued");
        let p = start_job(1, job, 8);

        assert!(finish_new_folder(&p, Ok(())).is_ok());
        assert_eq!(p.files_done.load(Ordering::Relaxed), 1,
                   "successful creation must count one completed item");
        assert_eq!(p.done.load(Ordering::Relaxed), 1);

        let failed = start_job(2, job, 8);
        assert!(finish_new_folder(&failed, Err("create failed".into())).is_err());
        assert_eq!(failed.files_done.load(Ordering::Relaxed), 0);
        assert_eq!(failed.done.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn start_job_marks_only_copy_and_move_as_counting() {
        for kind in [OpKind::Copy, OpKind::Move] {
            let mut q = OpQueue::new();
            q.submit(kind, vec![PathBuf::from("missing-source")], None);
            let p = start_job(1, q.pending.front().expect("job queued"), 8);
            assert!(p.counting.load(Ordering::Relaxed), "{kind:?} starts by counting bytes");
        }
        for kind in [OpKind::Delete, OpKind::NewFolder] {
            let mut q = OpQueue::new();
            let source = PathBuf::from("missing-source");
            q.submit(kind, vec![source.clone()], Some(source));
            let p = start_job(2, q.pending.front().expect("job queued"), 8);
            assert!(!p.counting.load(Ordering::Relaxed), "{kind:?} has a known item total");
        }
        let mut q = OpQueue::new();
        q.submit_recycle(OpKind::RecycleEmpty, vec![PathBuf::from("::{}")], 1, 0);
        let p = start_job(3, q.pending.front().expect("job queued"), 8);
        assert!(!p.counting.load(Ordering::Relaxed), "recycle jobs count items");
    }

    #[test]
    fn directories_never_submit_a_zero_item_queue() {
        let mut q = OpQueue::new();
        q.submit(OpKind::Copy, vec![std::env::temp_dir()], None);
        let job = q.pending.front().expect("job queued");
        assert_eq!(job.total, 0, "byte total starts unknown for the worker");
        assert_eq!(job.total_bytes, job.total, "no UI-side size sampling");
        assert_eq!(job.files, 1, "file count must be non-zero");
    }

    #[test]
    fn finished_card_is_held_visible_without_blocking_refresh() {
        let mut q = OpQueue::new();
        q.active.push(finished_card(Instant::now()));
        q.tick();
        assert_eq!(q.active.len(), 1, "card stays visible during its grace period");
        assert!(q.is_busy(), "window still has a card to show");
        assert!(!q.running(), "view refresh must fire immediately");
        assert_eq!(q.messages.len(), 1, "completion toast pushed once");
        q.tick();
        assert_eq!(q.messages.len(), 1, "toast is not repeated while held");
        // Expire the grace period and confirm the card is retired.
        if let Ok(mut g) = q.active[0].finished_at.lock() {
            *g = Some(Instant::now() - Duration::from_secs(3));
        }
        q.tick();
        assert!(q.active.is_empty());
        assert!(!q.is_busy());
    }

    /// 回收站条目的伪路径在文件系统里不存在，进度必须按显式条目数推进。
    /// 这里只检查入队，绝不 tick()：tick 会真的清空用户回收站。
    #[test]
    fn recycle_job_carries_an_explicit_item_count() {
        let mut q = OpQueue::new();
        let paths: Vec<PathBuf> = (0..3)
            .map(|i| PathBuf::from(format!("::{{ZENFILE-RECYCLE}}/{i:02x}")))
            .collect();
        q.submit_recycle(OpKind::RecycleEmpty, paths.clone(), 230, 15_300_000);
        let job = q.pending.front().expect("recycle job queued");
        assert_eq!(job.kind, OpKind::RecycleEmpty);
        assert_eq!(job.total, 230);
        assert_eq!(job.unit, OpUnit::Items);
        assert_eq!(job.total_bytes, 15_300_000);
        assert_eq!(job.files, 230);
        assert_eq!(job.sources.len(), paths.len());
        assert!(job.label.contains("230"));
        assert!(job.detail.contains("无法撤销"));
        // 没有 worker 启动，也就没有触碰真实回收站。
        assert!(q.active.is_empty());
    }

    #[test]
    fn byte_jobs_keep_byte_units() {
        for kind in [OpKind::Copy, OpKind::Move] {
            let mut q = OpQueue::new();
            q.submit(kind, vec![std::env::temp_dir()], None);
            let job = q.pending.front().expect("byte job queued");
            assert_eq!(job.unit, OpUnit::Bytes);
            assert_eq!(job.total, 0, "worker must discover the byte total");
            assert_eq!(job.total_bytes, 0, "submit must not sample source sizes");
        }
    }

    /// 字节任务在 submit 时分母为 0；worker 边走边累加真实字节，
    /// 分母必须切换到实测值，避免统计期间把进度误算成 100%。
    #[test]
    fn walking_total_supplies_the_byte_denominator() {
        let p = progress(1, 64 * 1024);
        assert_eq!(p.effective_total(), 64 * 1024);
        p.total_live.fetch_add(2 * 1024 * 1024 * 1024, Ordering::Relaxed);
        p.done.fetch_add(1024 * 1024 * 1024, Ordering::Relaxed);
        assert_eq!(p.effective_total(), 2 * 1024 * 1024 * 1024);
        assert!((p.fraction() - 0.5).abs() < 1e-4, "progress must be ~50%, not 100%");
    }

    #[test]
    fn counting_byte_total_still_moves_but_never_reports_completion() {
        let p = progress(1, 0);
        p.total_live.store(4096, Ordering::Relaxed);
        p.done.store(1024, Ordering::Relaxed);
        p.counting.store(true, Ordering::Relaxed);
        assert!((p.fraction() - 0.25).abs() < 1e-4,
                "worker already copying while counting must show real progress");

        p.done.store(4096, Ordering::Relaxed);
        assert!(p.fraction() <= 0.99, "counting must not claim a transient 100%");

        p.counting.store(false, Ordering::Relaxed);
        assert_eq!(p.fraction(), 1.0, "completed count restores the real ratio");
    }

    /// dispatch 必须把任务交给任意空闲 worker 且永不丢任务；队列全满时才
    /// 阻塞形成背压（有界内存）。
    #[test]
    fn dispatch_spreads_tasks_without_losing_any() {
        let (tx1, rx1) = sync_channel::<CopyTask>(8);
        let (tx2, rx2) = sync_channel::<CopyTask>(8);
        let senders = vec![tx1, tx2];
        for i in 0..8 {
            assert!(dispatch(&senders, CopyTask {
                from: PathBuf::from(format!("src{i}")),
                to: PathBuf::from(format!("dst{i}")),
                move_after: false,
            }));
        }
        drop(senders);
        let got1: Vec<PathBuf> = rx1.into_iter().map(|t| t.from).collect();
        let got2: Vec<PathBuf> = rx2.into_iter().map(|t| t.from).collect();
        assert!(!got1.is_empty() && !got2.is_empty(),
                "round-robin must spread tasks across every worker, not just the first");
        assert_eq!(got1.len() + got2.len(), 8, "every task reaches exactly one worker");
        let mut names: Vec<String> = got1.iter().chain(got2.iter())
            .map(|p| p.to_string_lossy().into_owned()).collect();
        names.sort();
        assert_eq!(names[0], "src0");
        assert_eq!(names[7], "src7");
    }

    /// 暂停 / 取消标志由 &OpQueue 上的 &self 方法直接写入原子量，
    /// worker 的 control() 必须在同一帧之后就看到，不依赖动作回传。
    #[test]
    fn cancel_and_pause_are_visible_to_the_worker_control_point() {
        use crate::ops::control;
        let mut q = OpQueue::new();
        let p = progress(42, 10);
        q.active.push(p.clone());

        q.set_paused(42, true);
        assert!(p.paused.load(Ordering::Relaxed));
        let bg = p.clone();
        let releaser = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(30));
            bg.paused.store(false, Ordering::Relaxed);
        });
        assert!(control(&p).is_ok(), "control must wait while paused, then resume");
        releaser.join().unwrap();

        q.cancel(42);
        assert!(p.cancelled.load(Ordering::Relaxed));
        assert!(!p.paused.load(Ordering::Relaxed), "cancel clears pause");
        assert_eq!(control(&p).unwrap_err(), CANCEL_TOKEN);
    }

    /// The whole speed-up hinges on CopyFileExW actually working and
    /// crediting progress per chunk. This exercises the real Win32 path.
    #[cfg(windows)]
    #[test]
    fn win32_fast_copy_transfers_bytes_and_reports_progress() {
        let dir = std::env::temp_dir().join(format!("zf-fastcopy-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let from = dir.join("src.bin");
        let to = dir.join("dst.bin");
        let payload = vec![0x5Au8; 3 * 1024 * 1024 + 7];
        std::fs::write(&from, &payload).unwrap();

        let p = progress(1, payload.len() as u64);
        let no_abort = AtomicBool::new(false);
        let r = fast_copy::copy(&p, &from, &to, &no_abort);
        assert!(r.is_ok(), "CopyFileExW failed: {r:?}");
        assert_eq!(std::fs::read(&to).unwrap(), payload, "destination bytes differ");
        assert_eq!(p.done.load(Ordering::Relaxed), payload.len() as u64,
                   "progress must be credited exactly once per transferred byte");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(windows)]
    #[test]
    fn win32_fast_copy_stops_on_cancel() {
        let dir = std::env::temp_dir().join(format!("zf-fastcancel-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let from = dir.join("src.bin");
        let to = dir.join("dst.bin");
        std::fs::write(&from, vec![0x33u8; 32 * 1024 * 1024]).unwrap();

        let p = progress(1, 32 * 1024 * 1024);
        p.cancelled.store(true, Ordering::Relaxed);
        let no_abort = AtomicBool::new(false);
        let r = fast_copy::copy(&p, &from, &to, &no_abort);
        assert_eq!(r.unwrap_err(), CANCEL_TOKEN);
        assert!(!to.exists(), "cancelled copy must not leave a partial file");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(windows)]
    #[test]
    fn single_file_copy_clears_counting_once_size_is_known() {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "zf-single-counting-{}-{nonce}", std::process::id()));
        std::fs::create_dir_all(root.join("dst")).unwrap();
        let src = root.join("src.bin");
        std::fs::write(&src, vec![0x5Au8; 8192]).unwrap();

        let p = progress(1, 0);
        p.counting.store(true, Ordering::Relaxed);
        let r = copy_or_move(&p, &[src], Some(&root.join("dst")), false,
                             ConflictPolicy::KeepBoth, 8192);
        assert!(r.is_ok(), "single-file copy failed: {r:?}");
        assert!(!p.counting.load(Ordering::Relaxed), "known size must leave counting state");
        assert_eq!(p.effective_total(), 8192);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Segment-parallel must reconstruct every byte exactly, including the
    /// final partial segment when the size is not divisible by worker count.
    #[cfg(windows)]
    #[test]
    fn parallel_copy_splits_ranges_without_gaps_or_overlaps() {
        let dir = std::env::temp_dir().join(format!("zf-parcopy-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let from = dir.join("src.bin");
        let to = dir.join("dst.bin");
        let len = 16 * 1024 * 1024 + 123usize; // deliberately not a multiple of 4
        let payload: Vec<u8> = (0..len).map(|i| (i % 251) as u8).collect();
        std::fs::write(&from, &payload).unwrap();

        let p = progress(1, len as u64);
        let no_abort = AtomicBool::new(false);
        let r = fast_copy::copy_parallel(&p, &from, &to, &no_abort, len as u64, 4);
        assert!(r.is_ok(), "segmented copy failed: {r:?}");
        assert_eq!(std::fs::read(&to).unwrap(), payload, "range boundary corrupted");
        assert_eq!(p.done.load(Ordering::Relaxed), len as u64);
        assert_eq!(std::fs::metadata(&to).unwrap().len(), len as u64,
                   "pre-sized destination must have exact EOF");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Cancelling mid-copy must roll back every byte credited by any segment.
    #[cfg(windows)]
    #[test]
    fn parallel_copy_cancel_rolls_back_progress() {
        let dir = std::env::temp_dir().join(format!("zf-parcancel-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let from = dir.join("src.bin");
        let to = dir.join("dst.bin");
        let len = 64 * 1024 * 1024usize;
        std::fs::write(&from, vec![0x77u8; len]).unwrap();

        let p = progress(1, len as u64);
        p.cancelled.store(true, Ordering::Relaxed);
        let no_abort = AtomicBool::new(false);
        let r = fast_copy::copy_parallel(&p, &from, &to, &no_abort, len as u64, 4);
        assert_eq!(r.unwrap_err(), CANCEL_TOKEN);
        assert_eq!(p.done.load(Ordering::Relaxed), 0, "no segment may leak credited bytes");
        assert!(!to.exists(), "cancelled segmented copy must not leave a partial file");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// End-to-end check of the bounded parallel pipeline: nested directories,
    /// 64 files of different sizes, and exact byte/file accounting.
    #[cfg(windows)]
    #[test]
    fn batch_copy_reconstructs_a_tree_without_losing_files() {
        let root = std::env::temp_dir().join(format!("zf-optree-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let src = root.join("src");
        let dst = root.join("dst");
        std::fs::create_dir_all(src.join("a/b")).unwrap();
        std::fs::create_dir_all(&dst).unwrap();

        let mut expected: Vec<(String, Vec<u8>)> = Vec::new();
        for i in 0..64usize {
            let rel = match i % 3 {
                0 => format!("a/b/f{i}.bin"),
                1 => format!("a/f{i}.bin"),
                _ => format!("f{i}.bin"),
            };
            let data = vec![i as u8; 1024 + i * 37];
            std::fs::write(src.join(&rel), &data).unwrap();
            expected.push((rel, data));
        }

        let p = progress(1, 1);
        p.counting.store(true, Ordering::Relaxed);
        let r = copy_or_move(&p, std::slice::from_ref(&src), Some(&dst), false,
                             ConflictPolicy::KeepBoth, 64 * 1024);
        assert!(r.is_ok(), "batch copy failed: {r:?}");
        assert!(!p.counting.load(Ordering::Relaxed), "task production must leave counting state");
        let mut expected_bytes = 0u64;
        for (rel, data) in &expected {
            let out = dst.join("src").join(rel);
            assert_eq!(std::fs::read(&out).unwrap(), *data, "wrong/missing: {rel}");
            expected_bytes += data.len() as u64;
        }
        assert_eq!(p.files_done.load(Ordering::Relaxed), 64);
        assert_eq!(p.done.load(Ordering::Relaxed), expected_bytes);
        assert_eq!(p.effective_total(), expected_bytes);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn copy_policy_cycles_and_thread_limits_stay_safe() {
        let limit = 4;
        assert_eq!(CopyPolicy::Auto.next(limit), CopyPolicy::Single);
        assert_eq!(CopyPolicy::Single.next(limit), CopyPolicy::NoBuffer);
        assert_eq!(CopyPolicy::NoBuffer.next(limit), CopyPolicy::Multi(2));
        assert_eq!(CopyPolicy::Multi(2).next(limit), CopyPolicy::Multi(3));
        assert_eq!(CopyPolicy::Multi(4).next(limit), CopyPolicy::Auto);
        assert!((1..=16).contains(&safe_thread_ceiling()));
        assert!(effective_thread_limit(8) <= effective_thread_limit(1));
        assert!(effective_thread_limit(8) <= 16);

        let mut q = OpQueue::with_policy(CopyPolicy::NoBuffer, 2);
        assert_eq!(q.default_policy(), CopyPolicy::NoBuffer);
        q.set_policy(CopyPolicy::Multi(8));
        assert_eq!(q.default_policy(), CopyPolicy::Multi(8));
        assert!(q.thread_limit() <= effective_thread_limit(2));
        q.submit(OpKind::Copy, vec![std::env::temp_dir()], None);
        assert_eq!(q.pending.front().unwrap().policy, CopyPolicy::Multi(8));
    }

    #[test]
    fn auto_mode_clamps_threads_and_uses_default_without_history() {
        let (p, n) = autopilot::choose_from_best(CopyPolicy::Auto, "removable_large", 4, None);
        assert_eq!(p, CopyPolicy::Single, "no history must use the serial default");
        assert_eq!(n, 1);
        let (p, n) = autopilot::choose_from_best(CopyPolicy::Auto, "same_aligned", 4, None);
        assert_eq!(p, CopyPolicy::NoBuffer, "same-volume aligned files keep the unbuffered default");
        assert_eq!(n, 1);
        let (p, n) = autopilot::choose_from_best(CopyPolicy::Multi(8), "other", 2, None);
        assert_eq!(p, CopyPolicy::Multi(2), "thread count must follow the safe ceiling");
        assert_eq!(n, 2);
        let (p, n) = autopilot::choose_from_best(
            CopyPolicy::Auto, "other", 4, Some((CopyPolicy::Multi(3), 10.0)));
        assert_eq!(p, CopyPolicy::Multi(3), "available history must still take priority");
        assert_eq!(n, 3);
    }

    #[test]
    fn failed_new_folder_is_not_finalized_as_complete() {
        let p = multi_progress(1, 1, 1, CopyPolicy::Auto, 1);
        finalize_progress(&p, false, false);
        assert!(!p.counting.load(Ordering::Relaxed));
        assert_eq!(p.done.load(Ordering::Relaxed), 0, "failure must preserve actual progress");
        assert_eq!(p.files_done.load(Ordering::Relaxed), 0);

        let p = multi_progress(2, 1, 1, CopyPolicy::Auto, 1);
        finalize_progress(&p, true, true);
        assert_eq!(p.done.load(Ordering::Relaxed), 0, "cancellation must preserve actual progress");

        let p = multi_progress(3, 1, 1, CopyPolicy::Auto, 1);
        finalize_progress(&p, true, false);
        assert_eq!(p.done.load(Ordering::Relaxed), 1, "success reaches the known total");
    }

    #[test]
    fn autopilot_bucket_puts_usb_large_files_in_removable_bucket() {
        use crate::devices::DriveClass::{Fixed, Removable, UsbDisk, UsbFlash};
        const LARGE: u64 = 64 * 1024 * 1024;
        assert_eq!(autopilot::bucket(LARGE, false, true, UsbFlash, Fixed), "removable_large");
        assert_eq!(autopilot::bucket(LARGE, false, true, Fixed, UsbFlash), "removable_large");
        assert_eq!(autopilot::bucket(LARGE, false, true, UsbDisk, Fixed), "removable_large");
        assert_eq!(autopilot::bucket(LARGE, false, true, Fixed, Removable), "removable_large");
    }

    #[test]
    fn autopilot_bucket_prioritizes_network_over_removable() {
        use crate::devices::DriveClass::{Fixed, Network, UsbFlash};
        const LARGE: u64 = 128 * 1024 * 1024;
        assert_eq!(autopilot::bucket(LARGE, false, true, Network, Fixed), "remote_large");
        assert_eq!(autopilot::bucket(LARGE, false, true, Fixed, Network), "remote_large");
        assert_eq!(autopilot::bucket(LARGE, false, true, Network, UsbFlash), "remote_large");
        assert_eq!(autopilot::bucket(LARGE, false, true, UsbFlash, Network), "remote_large");
    }

    #[test]
    fn autopilot_bucket_keeps_fixed_volume_and_alignment_rules() {
        use crate::devices::DriveClass::Fixed;
        const LARGE: u64 = 128 * 1024 * 1024;
        assert_eq!(autopilot::bucket(LARGE, true, true, Fixed, Fixed), "same_aligned");
        assert_eq!(autopilot::bucket(LARGE, true, false, Fixed, Fixed), "other");
        assert_eq!(autopilot::bucket(LARGE, false, true, Fixed, Fixed), "other");
    }

    #[test]
    fn autopilot_bucket_puts_every_small_file_in_small_bucket() {
        use crate::devices::DriveClass::{Fixed, Network, Removable, UsbDisk, UsbFlash};
        let classes = [Fixed, Network, Removable, UsbDisk, UsbFlash];
        for source in classes {
            for dest in classes {
                assert_eq!(autopilot::bucket(64 * 1024 * 1024 - 1, false, false, source, dest),
                           "small", "{source:?} -> {dest:?}");
            }
        }
    }

    #[test]
    fn autopilot_new_media_buckets_default_to_single_stream() {
        let (policy, threads) = autopilot::choose_from_best(CopyPolicy::Auto, "removable_large", 8, None);
        assert_eq!(policy, CopyPolicy::Single, "a new removable bucket must be conservative");
        assert_eq!(threads, 1);
        let (policy, threads) = autopilot::choose_from_best(CopyPolicy::Auto, "remote_large", 8, None);
        assert_eq!(policy, CopyPolicy::Single, "a new network bucket must be conservative");
        assert_eq!(threads, 1);
    }

    #[test]
    fn auto_candidate_is_scoped_to_its_media_bucket() {
        let candidate = AutoCandidate { bucket: "small", policy: CopyPolicy::Multi(4) };
        assert_eq!(auto_policy_for_bucket(CopyPolicy::Auto, Some(candidate), "small"),
                   CopyPolicy::Multi(4), "same-bucket probing must remain active");
        assert_eq!(auto_policy_for_bucket(CopyPolicy::Auto, Some(candidate), "removable_large"),
                   CopyPolicy::Auto, "another bucket must use its own default or history");
        assert_eq!(auto_policy_for_bucket(CopyPolicy::Auto, Some(candidate), "remote_large"),
                   CopyPolicy::Auto, "network files must not inherit small-file candidates");
        assert_eq!(auto_policy_for_bucket(CopyPolicy::Single, Some(candidate), "small"),
                   CopyPolicy::Single, "explicit user policy must win");
    }

    #[test]
    fn new_media_buckets_do_not_blind_probe_before_history() {
        assert!(!may_probe_bucket("removable_large", false));
        assert!(!may_probe_bucket("remote_large", false));
        assert!(may_probe_bucket("removable_large", true));
        assert!(may_probe_bucket("remote_large", true));
        assert!(may_probe_bucket("small", false));
        assert!(may_probe_bucket("same_aligned", false));
    }

    #[cfg(windows)]
    #[test]
    fn classify_drive_normalizes_file_paths_to_cached_drive_roots() {
        assert_eq!(drive_root(Path::new(r"E:\folder\file.bin")), Some(PathBuf::from(r"E:\")));
        assert_eq!(drive_root(Path::new(r"e:/folder/file.bin")), Some(PathBuf::from(r"E:\")));
        assert_eq!(drive_root(Path::new(r"\\?\E:\folder\file.bin")), Some(PathBuf::from(r"E:\")));
        assert_eq!(drive_root(Path::new(r"\\server\share\file.bin")), None);
        assert_eq!(drive_root(Path::new(r"folder\file.bin")), None);
        assert_eq!(drive_root(Path::new(r"E:file.bin")), None);
        assert_eq!(classify_drive(Path::new(r"\\server\share\file.bin")),
                   crate::devices::DriveClass::Network);
        assert_eq!(classify_drive(Path::new(r"\\?\UNC\server\share\file.bin")),
                   crate::devices::DriveClass::Network);
    }

    #[cfg(windows)]
    #[test]
    fn same_volume_compares_real_roots_including_unc_shares() {
        assert!(same_volume(Path::new(r"C:\one\file.bin"), Path::new(r"c:\two\file.bin")));
        assert!(!same_volume(Path::new(r"C:\one\file.bin"), Path::new(r"D:\two\file.bin")));
        assert!(!same_volume(Path::new(r"one\file.bin"), Path::new(r"two\file.bin")));
        assert!(same_volume(Path::new(r"\\Server\Share\one.bin"),
                            Path::new(r"\\server\share\two.bin")));
        assert!(!same_volume(Path::new(r"\\server\share-one\one.bin"),
                             Path::new(r"\\server\share-two\two.bin")));
        assert!(!same_volume(Path::new(r"Z:\one.bin"), Path::new(r"\\server\share\two.bin")));
    }

    #[test]
    fn worker_source_size_sample_averages_file_and_directory() {
        struct TempDir(PathBuf);
        impl Drop for TempDir {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }

        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "zenfile-task7-worker-sample-{}-{nonce}", std::process::id()));
        assert!(!root.exists(), "temporary test directory must be unique");
        std::fs::create_dir(&root).unwrap();
        let _cleanup = TempDir(root.clone());

        let file = root.join("file.bin");
        let directory = root.join("directory");
        std::fs::write(&file, vec![0x5Au8; 12 * 1024]).unwrap();
        std::fs::create_dir(&directory).unwrap();

        assert_eq!(sample_average_source_size(&[file, directory]), 38 * 1024);
        assert_eq!(sample_average_source_size(&[root.join("missing")]), 4096);
        assert_eq!(sample_average_source_size(&[]), 0);
    }

    #[test]
    fn heuristic_batch_workers_does_not_treat_unknown_total_as_small_files() {
        assert_eq!(heuristic_batch_workers(40, 16 * 1024 * 1024, 8), 1,
                   "未知提交总量不能触发小文件高并发");
    }

    /// 验证 batch_workers 把策略正确映射到 worker 数，且永不越过安全上限。
    #[test]
    fn batch_workers_follow_policy_and_respect_ceiling() {
        let mk = |limit: usize, policy| multi_progress(1, 2, 0, policy, limit);
        let p = mk(8, CopyPolicy::Single);
        assert_eq!(batch_workers(&p, 1024), 1, "单线程必须是 1 个 worker");
        let p = mk(8, CopyPolicy::NoBuffer);
        assert_eq!(batch_workers(&p, 1024), 1, "无缓冲是单线程策略");
        let p = mk(8, CopyPolicy::Multi(4));
        assert_eq!(batch_workers(&p, 1024), 4);
        let p = mk(8, CopyPolicy::Multi(16));
        assert_eq!(batch_workers(&p, 1024), 8, "超过上限必须钳制到 thread_limit");
        let p = mk(2, CopyPolicy::Multi(8));
        assert_eq!(batch_workers(&p, 1024), 2, "并发分摊后进一步收紧");
        // Auto 无历史启发式是纯函数，不读取用户基准历史。
        assert_eq!(heuristic_batch_workers(200, 1024 * 1024, 8), 8,
                   "大量小文件默认并发");
        assert_eq!(heuristic_batch_workers(200, 1024 * 1024, 4), 4,
                   "并发数必须钳制到 thread_limit");
        assert_eq!(heuristic_batch_workers(200, 1024 * 1024, 0), 1,
                   "线程下限必须为 1");
        assert_eq!(heuristic_batch_workers(15, 1024 * 1024, 8), 1,
                   "少量文件保持单线程");
        assert_eq!(heuristic_batch_workers(40, 8 * 1024 * 1024, 8), 1,
                   "平均大小达到 8 MiB 时保持单线程");
        assert_eq!(heuristic_batch_workers(8, 128 * 1024 * 1024, 8), 1,
                   "大文件批量保持单线程");
    }

    /// 构造带正确 files_total 的多文件任务进度（分段并行需 files_total>1 禁用）。
    fn multi_progress(id: u64, files: usize, total: u64, policy: CopyPolicy, limit: usize) -> Arc<Progress> {
        Arc::new(Progress {
            id, kind: OpKind::Copy, label: "copy".into(), detail: String::new(),
            started: Instant::now(), done: Arc::new(AtomicU64::new(0)), total,
            total_live: Arc::new(AtomicU64::new(0)),
            counting: AtomicBool::new(false),
            unit: OpUnit::Bytes, total_bytes: total,
            files_done: Arc::new(AtomicUsize::new(0)), files_total: files,
            skipped: Arc::new(AtomicUsize::new(0)),
            finished: Arc::new(AtomicBool::new(false)),
            policy: Arc::new(Mutex::new(policy)),
            effective_policy: Arc::new(Mutex::new(policy)),
            auto_candidate: Arc::new(Mutex::new(None)),
            auto_tried: Arc::new(Mutex::new(Vec::new())),
            thread_limit: limit,
            finished_at: Arc::new(Mutex::new(None)),
            reported: AtomicBool::new(false),
            cancelled: Arc::new(AtomicBool::new(false)),
            paused: Arc::new(AtomicBool::new(false)),
            error: Arc::new(Mutex::new(None)),
        })
    }

    #[cfg(windows)]
    fn make_bench_files(dir: &Path, count: usize, size: u64) -> Vec<PathBuf> {
        use std::io::Write;
        std::fs::create_dir_all(dir).unwrap();
        let buf = vec![0x5Au8; 64 * 1024];
        let mut paths = Vec::with_capacity(count);
        for i in 0..count {
            let p = dir.join(format!("f{i:05}.bin"));
            let mut f = std::fs::File::create(&p).unwrap();
            let mut left = size;
            while left > 0 {
                let n = (left as usize).min(buf.len());
                f.write_all(&buf[..n]).unwrap();
                left -= n as u64;
            }
            paths.push(p);
        }
        paths
    }

    /// 多文件真机基准：小文件 / 中文件 / 大文件三种负载，逐个策略测墙钟
    /// 总耗时。所有副本永久删除（不进回收站）。手动运行：
    /// cargo test --release -p zf-shell --lib bench_multi_file_worker_scaling \
    ///   -- --ignored --nocapture --test-threads=1
    #[cfg(windows)]
    #[test]
    #[ignore = "generates test data and times multi-file copies; run explicitly"]
    fn bench_multi_file_worker_scaling() {
        use std::time::Instant;
        let root = std::path::Path::new(r"E:\zf_bench_multi");
        let _ = std::fs::remove_dir_all(root);
        std::fs::create_dir_all(root).unwrap();
        let scenarios: &[(&str, usize, u64)] = &[
            ("small_1M_x200", 200, 1024 * 1024),
            ("medium_16M_x40", 40, 16 * 1024 * 1024),
            ("large_128M_x8", 8, 128 * 1024 * 1024),
        ];
        let policies: &[(&str, CopyPolicy)] = &[
            ("Single", CopyPolicy::Single),
            ("NoBuffer", CopyPolicy::NoBuffer),
            ("Multi2", CopyPolicy::Multi(2)),
            ("Multi4", CopyPolicy::Multi(4)),
            ("Multi8", CopyPolicy::Multi(8)),
        ];
        for &(sname, count, fsize) in scenarios {
            let src_dir = root.join(sname).join("src");
            let src = make_bench_files(&src_dir, count, fsize);
            let total = count as u64 * fsize;
            println!("\n=== {sname}: {count} x {} KiB = {} MiB ===",
                     fsize / 1024, total / 1048576);
            for &(plabel, policy) in policies {
                let dst = root.join(sname).join(plabel);
                let _ = std::fs::remove_dir_all(&dst);
                std::fs::create_dir_all(&dst).unwrap();
                let p = multi_progress(1, count, total, policy, safe_thread_ceiling());
                let t = Instant::now();
                let r = copy_or_move(&p, &src, Some(&dst), false,
                                     ConflictPolicy::Replace, fsize);
                let e = t.elapsed();
                let copied = std::fs::read_dir(&dst).map(|it| it.count()).unwrap_or(0);
                std::fs::remove_dir_all(&dst).ok();
                println!("  {plabel:<9} {:>7.3}s  {:>7.1} MiB/s  workers={}  files={copied}/{}  ok={}",
                         e.as_secs_f64(), total as f64 / e.as_secs_f64() / 1048576.0,
                         batch_workers(&p, fsize), count, r.is_ok());
                assert!(r.is_ok(), "{sname}/{plabel} failed: {r:?}");
                assert_eq!(copied, count, "{sname}/{plabel} lost files");
            }
            std::fs::remove_dir_all(src_dir.parent().unwrap()).ok();
        }
        let _ = std::fs::remove_dir_all(root);
        println!("\ncleanup complete: {}", !root.exists());
    }

    /// Real-machine benchmark on the Windows LTSC ISO. Run explicitly with:
    /// cargo test --release -p zf-shell --lib bench_real_iso_copy_strategies \
    ///   -- --ignored --nocapture --test-threads=1
    /// Every copy is permanently deleted (never trashed), so the recycle bin
    /// is not touched.
    #[cfg(windows)]
    #[test]
    #[ignore = "needs the 6.9 GiB benchmark ISO; run explicitly"]
    fn bench_real_iso_copy_strategies() {
        use std::time::Instant;
        let src = std::path::Path::new(
            r"E:\download\zh-cn_windows_11_enterprise_ltsc_2026_x64_dvd.iso");
        let dst = std::path::Path::new(
            r"E:\zh-cn_windows_11_enterprise_ltsc_2026_x64_dvd.iso");
        assert!(src.is_file(), "benchmark ISO missing");
        let size = std::fs::metadata(src).unwrap().len();
        let no_abort = AtomicBool::new(false);

        let run = |name: &str, f: &dyn Fn() -> Result<(), String>| {
            let _ = std::fs::remove_file(dst);
            let t = Instant::now();
            let r = f();
            let e = t.elapsed();
            let ok = r.is_ok();
            let removed = std::fs::remove_file(dst).is_ok();
            println!("{name:<24} {:>8.2}s  {:>7.1} MiB/s  ok={ok} removed={removed}",
                     e.as_secs_f64(), size as f64 / e.as_secs_f64() / 1048576.0);
            assert!(ok, "{name} failed: {r:?}");
            assert!(removed, "benchmark copy was not cleaned up");
        };

        println!("benchmark file: {} bytes ({:.2} GiB)", size, size as f64 / 1073741824.0);
        run("std::fs::copy", &|| std::fs::copy(src, dst).map(|_| ()).map_err(|e| e.to_string()));
        run("manual_stream_512K", &|| { let p = progress(1, size); copy_stream_fallback(&p, src, dst) });
        run("CopyFileExW", &|| { let p = progress(1, size); fast_copy::copy_file_ex(&p, src, dst, &no_abort, 0) });
        run("ZenFile dispatch", &|| { let p = progress(1, size); fast_copy::copy(&p, src, dst, &no_abort) });
        run("parallel_4", &|| { let p = progress(1, size); fast_copy::copy_parallel(&p, src, dst, &no_abort, size, 4) });
        run("parallel_8", &|| { let p = progress(1, size); fast_copy::copy_parallel(&p, src, dst, &no_abort, size, 8) });
    }

    /// 真机功能实测：用 6.90 GiB ISO 逐个策略跑一遍，验证策略分发、
    /// 生效策略回写、基准库落盘与副本清理。每次复制后永久删除目标。
    #[cfg(windows)]
    #[test]
    #[ignore = "needs the 6.9 GiB benchmark ISO; run explicitly"]
    fn bench_policy_system_on_real_iso() {
        use std::time::Instant;
        let src = std::path::Path::new(
            r"E:\download\zh-cn_windows_11_enterprise_ltsc_2026_x64_dvd.iso");
        let dst = std::path::Path::new(
            r"E:\zh-cn_windows_11_enterprise_ltsc_2026_x64_dvd.iso");
        assert!(src.is_file(), "benchmark ISO missing");
        let size = std::fs::metadata(src).unwrap().len();

        for (name, policy) in [
            ("Single", CopyPolicy::Single),
            ("NoBuffer", CopyPolicy::NoBuffer),
            ("Multi4", CopyPolicy::Multi(4)),
            ("Auto", CopyPolicy::Auto),
        ] {
            let _ = std::fs::remove_file(dst);
            let p = progress(1, size);
            *p.policy.lock().unwrap() = policy;
            let no_abort = AtomicBool::new(false);
            let t = Instant::now();
            let r = fast_copy::copy(&p, src, dst, &no_abort);
            let elapsed = t.elapsed();
            let effective = *p.effective_policy.lock().unwrap();
            let removed = std::fs::remove_file(dst).is_ok();
            println!("{name:<9} {:>7.2}s  effective={effective:?}  ok={}  removed={removed}",
                     elapsed.as_secs_f64(), r.is_ok());
            assert!(r.is_ok(), "{name} failed: {r:?}");
            assert!(removed, "{name} left a copy behind");
        }
        autopilot::flush();
        let bench = dirs::config_dir().unwrap()
            .join("ZenFile").join("op_bench.json");
        let txt = std::fs::read_to_string(&bench).expect("bench file must exist");
        assert!(txt.contains("same_aligned"), "auto bench must record wall-clock timings");
        println!("bench file: {} bytes, records saved", txt.len());
    }

    /// Second probe: is the ~1 GiB/s ceiling the filesystem/software path or
    /// simply the fact that source and destination share one NVMe controller?
    /// E: and C: are disk#1; D: is a separate disk#0. COPY_FILE_NO_BUFFERING
    /// (0x1000) is also tested because the ISO is 4096-byte aligned.
    #[cfg(windows)]
    #[test]
    #[ignore = "needs the 6.9 GiB benchmark ISO; run explicitly"]
    fn bench_same_disk_vs_cross_disk_and_nobuffer() {
        use std::time::Instant;
        use windows_sys::Win32::Storage::FileSystem::CopyFileExW;

        let src = std::path::Path::new(
            r"E:\download\zh-cn_windows_11_enterprise_ltsc_2026_x64_dvd.iso");
        assert!(src.is_file(), "benchmark ISO missing");
        let size = std::fs::metadata(src).unwrap().len();
        let same = std::path::Path::new(r"E:\zh-cn_windows_11_enterprise_ltsc_2026_x64_dvd.iso");
        let cross = std::path::Path::new(r"D:\zf_bench_copy.iso");
        const NO_BUFFERING: u32 = 0x1000;

        fn raw_copy(from: &Path, to: &Path, flags: u32) -> Result<(), String> {
            use std::os::windows::ffi::OsStrExt;
            let wf: Vec<u16> = from.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
            let wt: Vec<u16> = to.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
            let ok = unsafe {
                CopyFileExW(wf.as_ptr(), wt.as_ptr(), None, std::ptr::null(),
                            std::ptr::null_mut(), flags)
            };
            if ok == 0 { Err(format!("CopyFileExW flags={flags:#x} failed")) } else { Ok(()) }
        }

        let run = |name: &str, to: &Path, flags: u32| {
            let _ = std::fs::remove_file(to);
            let t = Instant::now();
            let r = raw_copy(src, to, flags);
            let e = t.elapsed();
            let removed = std::fs::remove_file(to).is_ok();
            println!("{name:<26} {:>8.2}s  {:>7.1} MiB/s  ok={} removed={removed}",
                     e.as_secs_f64(), size as f64 / e.as_secs_f64() / 1048576.0,
                     r.is_ok());
            if let Err(e) = r { println!("   error: {e}"); }
        };

        println!("benchmark file: {} bytes ({:.2} GiB)", size, size as f64 / 1073741824.0);
        run("E->E serial", same, 0);
        run("E->D serial (other disk)", cross, 0);
        run("E->E NO_BUFFERING", same, NO_BUFFERING);
        run("E->D NO_BUFFERING", cross, NO_BUFFERING);
    }
}
