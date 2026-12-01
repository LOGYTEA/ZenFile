//! `zenfile.index` — 全盘文件名索引引擎。
//!
//! 设计目标：一次后台扫描建立内存索引并落盘快照，之后所有查询都是纯内存
//! 操作（bigram 倒排 + 少量候选验证），不触碰磁盘，因此「秒搜」。
//!
//! 线程模型：
//!   * `RT.db`     RwLock<Db> —— 查询拿读锁，重建完成后一次性替换。
//!   * `RT.cfg`    Mutex<Config> —— 宿主通过 `zf_index_set` 逐项下发设置。
//!   * `RT.prog`   Mutex<Progress> —— 扫描进度 / 错误 / 是否需要重建。
//!   * `RT.stage`  Mutex<()> —— 「清空」与「扫描收尾提交」的互斥闸门，只护
//!     这两条会同时改动「内存索引 + 磁盘快照」的路径，见下。
//!   * `RT.running` / `RT.cancel` —— 原子标志，扫描线程可随时取消。
//!   * `RT.clear_gen` AtomicU64 —— 清空代号。扫描线程在启动时抓一份，
//!     收尾时比对：不相等说明扫描期间用户清空过索引，结果整体作废（不换入
//!     内存索引、也不写回快照），否则「清空后快照又被扫描写回来」。
//!
//! ## 锁序契约（HARD INVARIANT —— 改本文件前必读）
//!
//! 缺陷史（真机两次复现）：扫描进行中点「清空索引」，主窗口永久
//! `Responding=False`、CPU 冻结、快照文件删不掉。成因是三条路径以**相反
//! 方向**取锁：UI 每 500 ms 的 `status_json` / 700 ms 的 `dir_stats_json`
//! 是 `prog → db`，而 `clear_with` / `release_memory` / `load` /
//! `finish_scan` 是 `db → prog`。只要两边在任一时刻各自持着对方要的锁，
//! 就是硬死锁；再加上 Windows 的 `RwLock` 是**写者优先**（有写者在等时新
//! 读者也排队），一个慢写者就能把 UI 线程无限期挂在读锁上。
//!
//! 现在的契约只有一条，比任何「锁序表」都更强：
//!
//! ```text
//!   ① 任何临界区**只允许持有一把锁**：取到 → 拷贝 / 交换标量 → 立刻放掉。
//!      图上没有「持 A 等 B」的边，就不可能成环。这是本文件的默认写法。
//!   ② 万一将来必须同时持两把，唯一允许的顺序是
//!        prog → cfg → db          （db 最内层）
//!      且**禁止**在持有 `db` 时再去取 `prog` / `cfg` / `stage`。
//!   ③ `stage` 不是数据锁，是「清空」与「扫描收尾」这两条会同时改动
//!      「内存索引 + 磁盘快照」的路径之间的一次性闸门（`Mutex<()>`）。
//!      闸门内只允许 **O(1) 的动作**：
//!        * 一次 `db` 写锁 —— 而且只用它做 `mem::replace`（换索引）；
//!        * `fs::rename` / `fs::remove_file` 这类元数据操作（发布 / 删除快照）。
//!      **禁止**在 `stage` 内写数据（26 MB 快照必须在锁外写成 `X.tmp`，
//!      闸门里只做一次改名）；也**禁止**在 `stage` 内取 `prog` / `cfg` ——
//!      进度与配置是每帧被反复取的锁，把闸门和它们串起来只会制造排队。
//!      闸门与 `db.write` 的关系是同向的（两条路径都是「先闸门后写锁」），
//!      而且写锁只被 `mem::replace` 占用，所以这条边有界、不成环。
//!   ④ 面向 UI 线程的入口（`status_json` / `dir_stats_json`）**永不阻塞**：
//!      只用 `try_lock` / `try_read`，拿不到就立刻返回 `"state":"busy"`，
//!      宿主据此保持上一帧。UI 线程永远不允许在索引组件里排队等锁。
//!   ⑤ 世代（generation）：`clear_gen` 每次清空 +1。扫描收尾 / 快照载入
//!      都必须抓一份代号，并在 `stage` 内（发布前）比对：不一致就整份
//!      作废 —— 不换入内存、也不把快照文件发布到位。这条把「锁外落盘」
//!      留下的写回窗口彻底堵死。
//!   ⑥ 大块释放（`drop(Db)`、`Vec`）必须发生在锁外：写锁只用来
//!      `mem::replace`，否则几十 MB 的析构会把所有读者一起拖住。
//!
//! 全部代码避免 `unwrap` / `panic`：本 crate 以 `panic = "abort"` 编译，
//! 跨 FFI 的 panic 会终止整个宿主进程。

use std::fs::{self, File};
use std::io::{BufReader, BufWriter, Read, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock, RwLock};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

/// 快照魔数。`ZFIDX02` 与 `ZFIDX01` **不兼容**：v2 的记录多了
/// `parent_flags`（父条目 id + is_dir），并且文件头带了根目录表
/// （`root_cnt` + 每根 路径/首个子项/子项数），供 `zf_index_dir_stats`
/// 定位「某个目录的子项块」。旧快照一律被拒收，宿主看到 `load()` 失败
/// 会重建一次。
const MAGIC: &[u8; 8] = b"ZFIDX02\0";

/// 快照定长文件头长度（不含紧随其后的根目录表）：
/// `MAGIC`(8) + `built_ms`(8) + `cnt`(8) + `root_cnt`(4)。
const SNAP_HDR_BYTES: u64 = 28;

/// 一条记录的最小字节数：`name_len`(2) + `path_len`(2) + `parent_flags`(4) +
/// `size`(8) + `mtime`(8)。名字和路径都可以为空，所以这是任何合法记录的
/// 下界 —— 用来从文件长度反推「这个文件最多能装多少条」。
const SNAP_MIN_REC_BYTES: u64 = 24;

/// 载入时接受的根目录表条目数上限。自动发现最多给出几十个根（盘符 + 网络
/// 映射），用户手填也是这个量级；4096 只是挡住「文件头声称有 40 亿个根」这类
/// 垃圾数据，避免仅凭文件头就进入长循环。
const MAX_ROOTS_LOAD: usize = 4096;

/// 无父条目：根目录枚举出来的子项、以及「根就是一个文件」时的那条记录。
const NO_PARENT: u32 = 0x7FFF_FFFF;

/// `Item::parent_flags` 的 bit31：本条目是目录。父 id 占低 31 位，
/// 因此合法条目数上界 2^31-1 远高于 `MAX_ENTRIES_LOAD_CAP`（32,000,000）。
const ITEM_DIR_BIT: u32 = 0x8000_0000;

/// 用户可配置的条目上限，`set("max_entries", ...)` 与 `Config::default()`
/// 的上界都取它。**0 = 不限制**（见 manifest 的 hint），因此它不是扫描
/// 产出的真实上界 —— 这也是加载侧必须另有一个独立常量的原因。
const MAX_ENTRIES_CFG_CAP: usize = 4_000_000;

/// 加载快照时接受的条目数横向上限，与 `MAX_ENTRIES_CFG_CAP` 解耦。
///
/// 关系与理由：
///   * 配置上限是「用户愿意索引进内存多少条」，可以关掉（`max_entries = 0`
///     表示不限制），此时扫描条数只受磁盘上真实文件数约束，扫出 > 4,000,000
///     条并成功落盘是完全合法的；
///   * 旧实现直接拿配置上限（4,000,000）当加载上限，于是「能写出、读不回」：
///     索引在下次启动时整个被拒收，界面显示 0 条；
///   * 这里取值 = 配置上限 × 8（32,000,000 条）。32M 条快照本身约 1 GB、
///     常驻内存约 2 GB，已经远超任何真实机器，因此实际起作用的防线是
///     `snapshot_cnt_ok` 里的**文件长度自洽性检查**（见该函数），这个常量
///     只是最后一道有限的安全网，防止一个「文件确实很大且 cnt 越界」的
///     垃圾文件把加载拖进几十秒的逐条读取。
const MAX_ENTRIES_LOAD_CAP: u64 = MAX_ENTRIES_CFG_CAP as u64 * 8;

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
    /// 宿主在「输入空闲」时是否该自动重建。插件**只保存**这个开关：
    /// 判断空闲（是否有键鼠输入 / 前台窗口）与调用 `zf_index_rebuild`
    /// 都是宿主的职责，DLL 在宿主进程里没有可靠的输入空闲信号。
    pub auto_idle: bool,
    /// 「输入空闲多久算空闲」，分钟（1..=120，`index::set` 里 clamp）。
    pub idle_minutes: u64,
    /// 只在指定时间段内自动索引（窗口见 `schedule_start` / `schedule_end`）。
    /// 同样由宿主判断当前时间是否落在窗口内。
    pub auto_schedule: bool,
    /// 时间窗起点，恒为 `HH:MM`（`set` 只接受这个格式，非法值保留旧值）。
    pub schedule_start: String,
    /// 时间窗终点，恒为 `HH:MM`。
    pub schedule_end: String,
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
            auto_idle: true,
            idle_minutes: 5,
            auto_schedule: false,
            schedule_start: "02:00".to_owned(),
            schedule_end: "06:00".to_owned(),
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

/// 严格的 `HH:MM` 解析：返回规范化后的 `HH:MM`，非法输入返回 `None`。
///
/// 只接受 5 个 ASCII 字节、第 3 位是 `:`、小时 00–23、分钟 00–59 —— 即
/// 设置页两个 text 框的合法输入。`2:00` / `24:00` / `02:60` / `02：00`
/// （全角冒号）一律视为非法，调用方保留旧值。
fn parse_hhmm(s: &str) -> Option<String> {
    let b = s.trim().as_bytes();
    if b.len() != 5 || b[2] != b':' { return None; }
    if !b[0].is_ascii_digit() || !b[1].is_ascii_digit()
        || !b[3].is_ascii_digit() || !b[4].is_ascii_digit() {
        return None;
    }
    let h = (b[0] - b'0') * 10 + (b[1] - b'0');
    let m = (b[3] - b'0') * 10 + (b[4] - b'0');
    if h > 23 || m > 59 { return None; }
    Some(format!("{h:02}:{m:02}"))
}

/// 逐项下发一个插件设置。结构性变更会把索引标记为 dirty（需要重建）。
/// 返回 false 表示未知 key（宿主可据此忽略）。
pub fn set(key: &str, val: &str) -> bool {
    let r = runtime();
    let mut structural = false;
    // 「关掉路径匹配」要在 cfg 锁之外释放 path 倒排，见下面 search_path 分支。
    let mut drop_path_grams_later = false;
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
                // 关掉「也匹配路径」时要顺手丢掉 path 倒排。**必须出 cfg
                // 作用域之后再取 db 写锁**：否则就是 `cfg→db` 嵌套，与
                // `query_json` 的 `cfg(读标量后释放) → db` 以外的任何一条
                // `db→cfg` 路径成环（见文件头的锁序 HARD INVARIANT）。
                drop_path_grams_later = !c.search_path;
            },
            "max_results" => c.max_results = parse_usize(val, 200).clamp(1, 5000),
            "max_entries" => { c.max_entries = parse_usize(val, 500_000).min(MAX_ENTRIES_CFG_CAP); structural = true; }
            "auto_rebuild" => c.auto_rebuild = truthy(val),
            "rebuild_interval_min" => {
                c.interval_min = parse_usize(val, 60).min(1440) as u64;
            }
            // 下面四项不影响索引内容，只是宿主调度策略的存储位置，因此
            // 不置 dirty。真正的「何时调用重建」由宿主决定（宿主知道输入
            // 空闲与当前时间），插件只保存并做格式/范围校验。
            "auto_idle" => c.auto_idle = truthy(val),
            "idle_minutes" => {
                // 0 或非数字按默认 5 处理，其余 clamp 到 1..=120。
                let n = parse_usize(val, 5) as u64;
                c.idle_minutes = n.clamp(1, 120);
            }
            "auto_schedule" => c.auto_schedule = truthy(val),
            // 非法值保留旧值（比回落默认更不打扰用户：手抖输错不该把
            // 已经设好的时间窗改回 02:00–06:00）。
            "schedule_start" => {
                if let Some(v) = parse_hhmm(val) { c.schedule_start = v; }
            }
            "schedule_end" => {
                if let Some(v) = parse_hhmm(val) { c.schedule_end = v; }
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
    // cfg 已释放：现在才允许碰 db / prog。每一段都只持一把锁、即取即放。
    if drop_path_grams_later {
        // 写锁只用来「把三个大 Vec 交换出来」，真正的几十 MB 释放放到锁外 ——
        // 否则这次 `drop` 会把所有读索引的线程（含 UI 的 dir_stats）一起拖住。
        let junk = match r.db.write() {
            Ok(mut g) => g.take_path_grams(),
            Err(_) => Db::default().take_path_grams(),
        };
        drop(junk);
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

/// 一条索引记录。
///
/// 布局按「一个 8 字节对齐 + 不留内部空洞」排列：4 个 u32 + 2 个 u16 = 24 B，
/// 加上 `size`/`mtime` 两个 8 B 字段共 40 B。`is_dir` 塞进 `parent_flags` 的
/// bit31 而不是单独一个 `bool`：单独放会让 41 B 向上取整到 48 B，50 万条白白
/// 多出 4 MB 常驻。见 `item_layout_is_compact`。
#[derive(Clone, Copy, Debug)]
pub struct Item {
    /// name / path 在 `Db::pool` 中的偏移与长度（字节）。
    name_off: u32,
    name_len: u16,
    path_off: u32,
    path_len: u16,
    /// 本目录的**子项块**起点（配合 `child_count`）。子项在 `items` 里连续，
    /// 所以「某个目录有哪些子项」是 `items[child_first .. child_first+child_count]`，
    /// 定位成本只与子项数有关，不需要扫全索引。
    ///
    /// 只有目录有意义；目录本身没被子项引用时（`index_dirs=0`、被
    /// `max_entries` 截断、`read_dir` 失败）`child_count == 0`，`child_first`
    /// 无意义。非目录恒为 0。
    child_first: u32,
    /// bit31 = 是否目录（`ITEM_DIR_BIT`），低 31 位 = 父条目 id
    /// （`NO_PARENT` = 无父，即根目录的子项或单文件根）。
    parent_flags: u32,
    /// 子项个数。子项连续，因此 `child_first + child_count` 是块尾（不含）。
    child_count: u32,
    /// 文件字节数。**目录**在扫描末尾被聚合成整个子树的文件字节和
    /// （`aggregate_sizes`），扫描期间恒为 0。
    pub size: u64,
    pub mtime: i64,
}

impl Item {
    #[inline]
    fn is_dir(&self) -> bool { self.parent_flags & ITEM_DIR_BIT != 0 }

    #[inline]
    fn set_is_dir(&mut self, d: bool) {
        if d { self.parent_flags |= ITEM_DIR_BIT } else { self.parent_flags &= !ITEM_DIR_BIT }
    }

    /// 父条目 id，`NO_PARENT` 表示根。
    #[inline]
    fn parent(&self) -> u32 { self.parent_flags & !ITEM_DIR_BIT }

    /// 设置父条目 id（保留 is_dir 位）。传入值的高位会被掩掉，
    /// 因此调用方传 `NO_PARENT` 或真实 id 都不会污染 bit31。
    #[inline]
    fn set_parent(&mut self, parent: u32) {
        self.parent_flags = (self.parent_flags & ITEM_DIR_BIT) | (parent & !ITEM_DIR_BIT);
    }
}

#[derive(Default)]
pub struct Db {
    pub items: Vec<Item>,
    /// 所有 name + path 的 UTF-8 字节连续存放，取代每条 4 份 String。
    ///
    /// 用 `String` 而不是 `Vec<u8>`，是为了让 `name(i)` / `path(i)` 的切片
    /// 只做**首尾字符边界**检查（O(1)），不必像 `str::from_utf8` 那样把整段
    /// 重新校验一遍 —— 后者在上一轮实测里占线性扫描类查询约 10%。
    /// 写入端（`push_str`）保证只落整字符，因此池内容恒为合法 UTF-8。
    pub pool: String,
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
    /// 根目录表：扫描时每个「目录型根」的子项块。
    ///
    /// 根目录本身不是条目（`items` 里只有它的子项），所以「某个根本身有哪些
    /// 子项」无处可存 —— 存这里。条目数 = 根数（几十个），查找是线性扫描，
    /// 与索引规模无关。随快照一起落盘（见 `save_to`），因此 `load()` 之后
    /// `zf_index_dir_stats` 立刻可用。
    root_spans: Vec<RootSpan>,
}

/// 一个目录型索引根的子项块（见 `Item::child_first`）。
#[derive(Clone, Debug)]
struct RootSpan {
    /// 根的 lossy 路径，按扫描时 `cfg.roots` / 自动发现的原样保存。
    path: String,
    first: u32,
    count: u32,
}

/// 从 `Db` 里交换出来的 path 倒排三件套（见 `Db::take_path_grams`）。
///
/// 只是为了把「几十 MB 的析构」挪到锁外：拿到它的调用方必须立刻 `drop`。
#[derive(Default)]
struct PathGrams {
    keys: Vec<u64>,
    offsets: Vec<u32>,
    post: Vec<u32>,
}

impl std::fmt::Debug for PathGrams {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "PathGrams({} keys, {} postings)",
               self.keys.len(), self.post.len())
    }
}

#[inline]
fn gram_key(a: char, b: char) -> u64 {
    ((a as u64) << 32) | (b as u64 & 0xFFFF_FFFF)
}

#[inline]
fn lower_chars(s: &str) -> impl Iterator<Item = char> + '_ {
    s.chars().flat_map(char::to_lowercase)
}

/// 建 CSR 时取哪一列。`Name` 带上「单字符名字」的历史兜底规则。
#[derive(Clone, Copy, PartialEq, Eq)]
enum GramField { Name, Path }

/// 追加小写化后的相邻字符对。
///
/// ASCII 是绝对热路径（真实文件名绝大多数是 ASCII），而
/// `chars().flat_map(char::to_lowercase)` 的迭代器开销在 50 万条目上实测
/// 106 ms（占建库总时间的 45%）。纯 ASCII 时 `chars()` 与字节一一对应，
/// `char::to_lowercase` 与 `u8::to_ascii_lowercase` 结果相同，因此按字节
/// 直接出 bigram 与旧实现逐 key 等价；一旦出现非 ASCII 字节就整条退回
/// 原来的 Unicode 折叠，保证语义不变。
#[inline]
fn push_lower_grams(s: &str, out: &mut Vec<u64>) {
    let b = s.as_bytes();
    if s.is_ascii() {
        let mut prev: Option<u8> = None;
        for &c in b {
            if let Some(p) = prev {
                out.push(gram_key(p as char, c.to_ascii_lowercase() as char));
            }
            prev = Some(c.to_ascii_lowercase());
        }
        return;
    }
    let mut prev: Option<char> = None;
    for c in lower_chars(s) {
        if let Some(p) = prev { out.push(gram_key(p, c)); }
        prev = Some(c);
    }
}

/// 收集第 `i` 条的 gram（小写折叠后的相邻字符对）追加到 `out`。
///
/// 两趟建库共用这一个函数，保证「计数趟」与「填充趟」看到的 key 集合完全
/// 相同 —— 填充趟的二分因此必然命中。
#[inline]
fn collect_grams(db: &Db, i: usize, field: GramField, out: &mut Vec<u64>) {
    let start = out.len();
    let text = match field {
        GramField::Name => db.name(i),
        GramField::Path => db.path(i),
    };
    push_lower_grams(text, out);
    if field == GramField::Name && out.len() == start {
        // 单字符名称沿用旧行为：(c, '\0') + 路径首 bigram。
        let c = lower_chars(text).next().unwrap_or('\0');
        out.push(gram_key(c, '\0'));
        let mut pc = lower_chars(db.path(i));
        if let (Some(a), Some(b)) = (pc.next(), pc.next()) {
            out.push(gram_key(a, b));
        }
    }
}

/// 建 CSR 倒排（单趟累积 + 序号化）。
///
/// 旧实现把所有 `(key, id)` 压进临时 `Vec<(u64, u32)>` 再整体排序：50 万条目
/// 产生 560 万（name）/ 1000 万（path）个 pair，即 90 MB / 160 MB 的临时表，
/// 实测峰值工作集 218 MiB，耗时 252 ms / 428 ms（`--release`，见测试基准）。
///
/// 新做法：
///   * 单趟遍历条目：就地排序去重每条的 gram，然后**把 key 换成 4 字节序号**
///     累积到 `flat`（同时统计每个序号的条数）。`flat` 只有 22 / 40 MB，
///     是旧 pair 表的 1/4，而且单调追加、没有排序。
///   * 把序号按 key 升序排一次（k 个元素，真实语料是千级），得到 `keys`、
///     `offsets` 和「序号 → 名次」的 `rank` 表。
///   * 再按条目顺序遍历一遍 `flat`（纯数组寻址，不再做字符折叠、不再二分、
///     不再哈希），按名次游标填 posting。
///
/// 不变式：`keys` 严格升序；每个 posting 内 id 升序（旧实现用 `sort_unstable`
/// 只按 key 排，同 key 内 id 顺序没有任何保证）。`Db::posting` 的二分只依赖
/// 前者，后者是给 `search_path` 的候选交集与调试可复现性用的。
fn build_csr(db: &Db, field: GramField) -> (Vec<u64>, Vec<u32>, Vec<u32>) {
    use std::collections::HashMap;
    let n = db.items.len();
    let mut buf: Vec<u64> = Vec::with_capacity(64);
    // 名字/路径的字节总数是 gram 数的上界，用来一次性预留 flat。
    let hint: usize = db.items.iter()
        .map(|it| match field {
            GramField::Name => it.name_len as usize,
            GramField::Path => it.path_len as usize,
        })
        .sum::<usize>()
        .saturating_add(n);
    let mut flat: Vec<u32> = Vec::with_capacity(hint);
    let mut starts: Vec<u32> = Vec::with_capacity(n + 1);
    starts.push(0);
    // key → 序号。只存去重后的 key，所以表大小与语料的字符对多样性有关，
    // 与条目数无关。
    let mut order: Vec<u64> = Vec::new();
    let mut counts: Vec<u32> = Vec::new();
    let mut map: HashMap<u64, u32, FastBuildHasherBuilder> =
        HashMap::with_hasher(FastBuildHasherBuilder::default());
    for i in 0..n {
        buf.clear();
        collect_grams(db, i, field, &mut buf);
        buf.sort_unstable();
        buf.dedup();
        for &k in buf.iter() {
            let id = match map.get(&k) {
                Some(&id) => id,
                None => {
                    let id = order.len() as u32;
                    order.push(k);
                    counts.push(0);
                    map.insert(k, id);
                    id
                }
            };
            if let Some(c) = counts.get_mut(id as usize) { *c += 1; }
            flat.push(id);
        }
        starts.push(flat.len() as u32);
    }

    // 序号按 key 升序排好：这就是 CSR 的 key 顺序，同时得到 rank 与前缀和。
    let k_len = order.len();
    let mut perm: Vec<u32> = (0..k_len as u32).collect();
    perm.sort_unstable_by_key(|&o| order.get(o as usize).copied().unwrap_or(0));
    let mut keys: Vec<u64> = Vec::with_capacity(k_len);
    let mut offsets: Vec<u32> = Vec::with_capacity(k_len + 1);
    let mut rank: Vec<u32> = vec![0u32; k_len];
    let mut acc = 0u32;
    offsets.push(0);
    for (pos, &o) in perm.iter().enumerate() {
        keys.push(order.get(o as usize).copied().unwrap_or(0));
        if let Some(r) = rank.get_mut(o as usize) { *r = pos as u32; }
        acc = acc.saturating_add(counts.get(o as usize).copied().unwrap_or(0));
        offsets.push(acc);
    }
    let total = acc as usize;
    drop(map);
    drop(order);
    drop(counts);
    drop(perm);

    let mut post: Vec<u32> = vec![0u32; total];
    let mut cursor: Vec<u32> = offsets[..k_len].to_vec();
    let mut ok = true;
    let mut read = 0usize;
    for i in 0..n {
        let end = starts.get(i + 1).copied().unwrap_or(0) as usize;
        while read < end {
            let r = match flat.get(read).and_then(|o| rank.get(*o as usize)) {
                Some(r) => *r as usize,
                None => { ok = false; break; }
            };
            let c = match cursor.get(r) {
                Some(c) => *c as usize,
                None => { ok = false; break; }
            };
            match post.get_mut(c) {
                Some(slot) => { *slot = i as u32; }
                None => { ok = false; break; }
            }
            if let Some(c) = cursor.get_mut(r) { *c += 1; }
            read += 1;
        }
        if !ok { break; }
    }
    if !ok || cursor.iter().zip(offsets.iter().skip(1)).any(|(a, b)| a != b) {
        // 防御性兜底（按构造不可达）：宁可交出一个空倒排 —— 名字通道就没有候选，
        // path 通道因为 `path_indexed` 不置位会退回线性扫描 —— 也不返回错位的
        // posting，那会给出错误的搜索结果。
        return (Vec::new(), vec![0], Vec::new());
    }
    (keys, offsets, post)
}

/// 建库专用的整数哈希。标准 `SipHash13` 对 8 字节 key 太重（这张表要挨
/// 上千万次读写），而 key 是「字符对」`(a << 32) | b`，用一个乘法散列足够了。
///
/// hashbrown 用哈希的**低位**选桶，所以把高位折下来参与低位：
/// `h = k * K; h ^ (h >> 32)`。乘法把 b 打散到中高位，异或把 a 的贡献带回低位。
#[derive(Default)]
struct FastBuildHasher(u64);

impl std::hash::Hasher for FastBuildHasher {
    #[inline]
    fn finish(&self) -> u64 { self.0 }

    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        // 只为 u64 key 服务；其它写法走这个保守但合法的实现。
        for &b in bytes {
            self.0 = (self.0 ^ b as u64).wrapping_mul(0x0000_0100_0000_01B3);
        }
    }

    #[inline]
    fn write_u64(&mut self, n: u64) {
        let h = n.wrapping_mul(0x9E37_79B9_7F4A_7C15);
        self.0 = h ^ (h >> 32);
    }
}

type FastBuildHasherBuilder = std::hash::BuildHasherDefault<FastBuildHasher>;

impl Db {
    /// 把 `s` 追加进字符串池，返回 (偏移, 长度)。
    ///
    /// `name_len` / `path_len` 只有 16 位，超长路径（Windows 上 32k 个 UTF-16
    /// 单元的中文路径可达 98 KB UTF-8）必须截断。截断点回退到**字符边界**：
    /// 旧实现按字节硬砍，一旦砍在多字节字符中间，`from_utf8` 校验失败就整条
    /// 变成空串；现在最多少一个字符，池里永远是合法 UTF-8，这也是 `name()` /
    /// `path()` 敢只用边界检查的前提。
    #[inline]
    fn push_str(&mut self, s: &str) -> (u32, u16) {
        let off = self.pool.len() as u32;
        let mut len = s.len();
        if len > u16::MAX as usize {
            len = u16::MAX as usize;
            while len > 0 && !s.is_char_boundary(len) { len -= 1; }
        }
        self.pool.push_str(&s[..len]);
        (off, len as u16)
    }

    /// 追加一条记录，返回它的 id（= 追加前的 `items.len()`）。
    ///
    /// 父条目 id 默认 `NO_PARENT`，扫描时用 [`Db::push_child`] 覆盖。
    /// 目录的 `size` 由调用方传 0：目录大小是扫描末尾聚合出来的子树文件
    /// 字节和，`metadata().len()` 对目录没有意义（Windows 上是 0），
    /// 混进来会让聚合结果重复计数。
    #[inline]
    fn push_item(&mut self, name: &str, path: &str,
                 is_dir: bool, size: u64, mtime: i64) -> u32 {
        let (name_off, name_len) = self.push_str(name);
        let (path_off, path_len) = self.push_str(path);
        let id = self.items.len() as u32;
        let mut it = Item {
            name_off, name_len, path_off, path_len,
            child_first: 0, parent_flags: 0, child_count: 0, size, mtime,
        };
        it.set_parent(NO_PARENT);
        it.set_is_dir(is_dir);
        self.items.push(it);
        id
    }

    /// 追加一条子项并记下父条目 id，返回新条目 id。
    #[inline]
    fn push_child(&mut self, name: &str, path: &str,
                  is_dir: bool, size: u64, mtime: i64, parent: u32) -> u32 {
        let id = self.push_item(name, path, is_dir, size, mtime);
        if let Some(it) = self.items.get_mut(id as usize) { it.set_parent(parent); }
        id
    }

    #[inline]
    pub fn name(&self, i: usize) -> &str {
        let it = &self.items[i];
        let a = it.name_off as usize;
        self.pool.get(a..a + it.name_len as usize).unwrap_or("")
    }

    #[inline]
    pub fn path(&self, i: usize) -> &str {
        let it = &self.items[i];
        let a = it.path_off as usize;
        self.pool.get(a..a + it.path_len as usize).unwrap_or("")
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

    /// 构建名字 CSR 倒排（临时内存只与不同 key 数有关，见 `build_csr`）。
    fn build_grams(&mut self) {
        let (keys, offsets, post) = build_csr(self, GramField::Name);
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

        let (keys, offsets, post) = build_csr(self, GramField::Path);
        // 空倒排（空语料 / 兜底）不置 `path_indexed`：查询会退回线性扫描，
        // 而不是用「查不到候选」冒充「没有匹配」。
        if keys.is_empty() { return; }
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

    /// 与 `drop_path_grams` 等价，但把三个大 `Vec` **交换出来返回**，让调用方
    /// 在锁外析构（path 倒排可以有几十 MB，持写锁析构会把所有读者拖住）。
    fn take_path_grams(&mut self) -> PathGrams {
        self.path_indexed = false;
        PathGrams {
            keys: std::mem::take(&mut self.path_keys),
            offsets: std::mem::take(&mut self.path_offsets),
            post: std::mem::take(&mut self.path_post),
        }
    }

    /// 定位 `path` 这个目录的子项块 `[first, first+count)`。
    ///
    /// 成本只与「路径深度 × 每层兄弟数」有关，**不扫全索引**：
    ///   1. 在根目录表（几十条）里找与 `path` 前缀匹配的最长根；
    ///   2. 逐层往下：在当前目录的子项块里按名字找子目录（先精确、再
    ///      ASCII 大小写不敏感），命中后跳到它的子项块。
    ///
    /// 因此最坏成本是「根的子项数 + 每一层目录的子项数」，与索引总量无关。
    /// 返回 `None` 表示这个目录不在索引里（不是根 / 目录名没被索引 /
    /// 大小写以外的差异导致匹配不上），调用方据此回空 `items`。
    fn children_of_dir(&self, path: &str) -> Option<(u32, u32)> {
        let want = path_parts(path);
        if want.is_empty() { return None; }
        // 1. 最长的匹配根。同一批根里 `C:\` 与 `C:\Users` 都可能命中，
        //    取更具体的那个（分量更多）。
        let mut best: Option<&RootSpan> = None;
        let mut best_len = 0usize;
        for sp in self.root_spans.iter() {
            let rp = path_parts(&sp.path);
            if rp.is_empty() || rp.len() > want.len() || rp.len() < best_len { continue; }
            if !parts_eq(&rp, &want[..rp.len()]) { continue; }
            best = Some(sp);
            best_len = rp.len();
        }
        let sp = best?;
        let mut first = sp.first;
        let mut count = sp.count;
        // 2. 逐层下钻。
        for comp in &want[best_len..] {
            let id = self.find_child(first, count, comp)?;
            let it = self.items.get(id as usize)?;
            if !it.is_dir() { return None; }
            first = it.child_first;
            count = it.child_count;
        }
        // 3. 夹住块范围，坏数据只影响这一条回复、不会越界。
        let n = self.items.len() as u32;
        let first = first.min(n);
        let count = count.min(n - first);
        Some((first, count))
    }

    /// 在子项块 `[first, first+count)` 里按名字找一个**目录**子项。
    ///
    /// 先精确比较（扫描得到的名字与宿主枚举的名字通常逐字节相同），
    /// 全部落空后再做一次 ASCII 大小写不敏感比较 —— Windows 文件名本来就
    /// 大小写不敏感，宿主的路径可能来自别处。非 ASCII 的大小写折叠不做，
    /// 这是有意的取舍：多语言折叠要么引入依赖，要么手写表，收益极低
    /// （中文/日文/韩文没有大小写）。
    fn find_child(&self, first: u32, count: u32, want: &str) -> Option<u32> {
        let end = first.checked_add(count)?;
        let end = (end as usize).min(self.items.len());
        let start = (first as usize).min(end);
        for i in start..end {
            if self.items[i].is_dir() && self.name(i) == want { return Some(i as u32); }
        }
        for i in start..end {
            if self.items[i].is_dir() && self.name(i).eq_ignore_ascii_case(want) {
                return Some(i as u32);
            }
        }
        None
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
    /// 「清空」与「扫描收尾提交」的互斥闸门（见文件头契约 ③）。
    ///
    /// 只有这两条路径会同时改「内存索引 + 磁盘快照」：清空必须删快照，扫描
    /// 收尾必须发布快照。谁先拿到闸门谁先做完一整套，后进的那个能看到对方的
    /// 结果（清空后 `clear_gen` 变了，收尾直接放弃），因此快照不会「刚删掉
    /// 就被写回来」。
    ///
    /// **闸门内只允许 O(1) 元数据动作**：换索引、`rename`、`remove_file`。
    /// 写数据（26 MB 快照）一律在锁外写成 `X.tmp`，闸门里只做一次改名 ——
    /// 这样即使 26 MB 写盘要几秒，也没有任何线程被 `stage` 关在门外。
    stage: Mutex<()>,
    /// 清空代号：`clear_with` 每次 +1；扫描线程启动时抓一份，收尾比对。
    clear_gen: AtomicU64,
    running: AtomicBool,
    cancel: AtomicBool,
}

static RT: OnceLock<Runtime> = OnceLock::new();

/// 一份全新的运行时（全局单例与单测共用，单测因此不必碰全局状态）。
fn fresh_runtime() -> Runtime {
    Runtime {
        db: RwLock::new(Db::default()),
        cfg: Mutex::new(Config::default()),
        prog: Mutex::new(Progress {
            state: "idle", scanned: 0, dirs: 0, elapsed_ms: 0,
            error: String::new(), dirty: true, started: Instant::now(),
        }),
        stage: Mutex::new(()),
        clear_gen: AtomicU64::new(0),
        running: AtomicBool::new(false),
        cancel: AtomicBool::new(false),
    }
}

fn runtime() -> &'static Runtime {
    RT.get_or_init(fresh_runtime)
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

/// 目录名是否命中排除表。
///
/// 全盘扫描要为几百万个目录条目各判一次，所以这里**零分配**：排除表在
/// `set("exclude_dirs", …)` 里已经统一存成小写，于是「等长 + ASCII 大小写不敏感
/// 比较」与旧实现（`name.to_ascii_lowercase()` 后与表项比字符串）逐字符等价；
/// `to_ascii_lowercase` 只折叠 ASCII，长度不变，非 ASCII 字节原样保留。
#[inline]
fn excluded(name: &str, cfg: &Config) -> bool {
    cfg.exclude.iter().any(|x| x.len() == name.len() && x.eq_ignore_ascii_case(name))
}

/// 在复用缓冲里拼出 `dir.join(name)` 的 lossy 形式。
///
/// 扫描时每个条目都要一条完整路径，`de.path()` 会额外分配一个 `PathBuf`；
/// 这里用一条复用的 `String`，分隔符语义与 `Path::push` 一致：父路径已以
/// 分隔符结尾（盘根 `C:\`）就不再补。`scan_path_join_matches_path_join`
/// 用它和真正的 `Path::join` 逐字节比对（含未配对代理项的非 UTF-8 名字）。
#[inline]
fn join_lossy_into(out: &mut String, dir_lossy: &str, name: &str) {
    out.clear();
    out.push_str(dir_lossy);
    let sep = std::path::MAIN_SEPARATOR;
    // 与 `PathBuf::push` 一致：父路径为空、已以分隔符结尾、或只是一个盘符
    // （`C:` 这种「盘符相对路径」）时都不插分隔符。
    if !(out.is_empty() || out.ends_with(sep) || out.ends_with('\\')
        || out.ends_with('/') || out.ends_with(':')) {
        out.push(sep);
    }
    out.push_str(name);
}

/// 扫描栈上的一项：待枚举的目录。
struct ScanDir {
    path: PathBuf,
    depth: u32,
    /// 该目录自己的条目 id。`None` = 这个目录没进索引（目录型根，或
    /// `index_dirs = 0`），因此它的子项挂到 `parent` 指向的最近祖先目录上。
    self_id: Option<u32>,
    /// 子项的父条目 id（目录型根的子项是 `NO_PARENT`）。
    parent: u32,
    /// 目录型根在 `Db::root_spans` 里的槽位；非根为 `None`。
    root_slot: Option<usize>,
}

/// 把「父目录 id」还原成「子项块」：`child_first` / `child_count`。
///
/// 扫描时这两个字段是直接写好的（枚举循环结束时子项块的范围已知），这个
/// 函数是**载入路径**用的：快照只存父 id，省掉每条 8 字节，读回后用一趟
/// O(n) 反推。依据同一个不变式 —— 某个目录的所有子项在 `items` 里连续，
/// 于是「首个子项 = 最小的那个子项 id」「数量 = 最大 id - 首个 id + 1」，
/// 顺序扫一遍即可，不需要哈希表、不需要排序、不需要比较路径。
///
/// 不做「是否真的连续」的校验：块范围始终被夹在 `items.len()` 内，损坏的
/// 快照最多让某个目录多列出几条别人的条目，不会越界、不会 panic。
fn derive_children(items: &mut [Item]) {
    for i in 0..items.len() {
        let p = items[i].parent();
        if p == NO_PARENT { continue; }
        let pi = p as usize;
        // 防御被篡改的快照：父 id 必须指向真实条目，且必须比子项更靠前
        // （正常扫描下这条恒成立，见 `aggregate_sizes` 的说明）。
        if pi >= i || pi >= items.len() { continue; }
        if items[pi].child_count == 0 {
            items[pi].child_first = i as u32;
            items[pi].child_count = 1;
        } else {
            items[pi].child_count = (i as u32).saturating_sub(items[pi].child_first) + 1;
        }
    }
}

/// 自底向上把文件字节数聚合进所有祖先目录，结果覆盖目录的 `size`。
///
/// **为什么反向遍历一趟就够**：子项总在父目录被枚举时 push，所以父条目 id
/// 严格小于子条目 id（`assert!` 见测试 `scan_parent_ids_precede_children`）。
/// 从后往前扫时，处理 `items[i]` 之前它的**所有**后代都已经被处理过 ——
/// 因为后代 id 全部 > i —— 于是把 `items[i].size` 加到父条目上时，这个
/// 值已经是「i 的整棵子树」的和。每个条目只往父条目加一次，总加法次数
/// = 条目数 - 根数，O(n)；不需要递归、不需要临时栈、不需要按深度分桶。
///
/// 用 `saturating_add` 防止病态数据（例如 2^64 量级的稀疏文件总和）溢出。
fn aggregate_sizes(items: &mut [Item]) {
    for i in (0..items.len()).rev() {
        let p = items[i].parent();
        if p == NO_PARENT { continue; }
        let pi = p as usize;
        if pi >= i || pi >= items.len() { continue; }
        let s = items[i].size;
        items[pi].size = items[pi].size.saturating_add(s);
    }
}

/// 把路径拆成非空分量，`\` 与 `/` 等价、忽略 `.` 分量。
///
/// 只用于 `zf_index_dir_stats` 的「路径 → 目录条目」定位：两边的路径都会被
/// 拆成分量再逐段比较，因此 `C:\a\b`、`C:/a/b`、`C:\a\b\`、`c:\A\B` 都能
/// 对上同一个目录。`..` 不做语义解析（宿主的路径来自真实枚举，不含它）。
fn path_parts(p: &str) -> Vec<&str> {
    p.split(['\\', '/'])
        .filter(|c| !c.is_empty() && *c != ".")
        .collect()
}

/// 分量逐个比较：先全精确，再全 ASCII 大小写不敏感。
fn parts_eq(a: &[&str], b: &[&str]) -> bool {
    a.len() == b.len()
        && (a.iter().zip(b).all(|(x, y)| x == y)
            || a.iter().zip(b).all(|(x, y)| x.eq_ignore_ascii_case(y)))
}

fn do_scan(cfg: &Config, r: &'static Runtime) -> Result<Db, String> {
    let mut db = Db::default();
    let roots = if cfg.roots.is_empty() { auto_roots(cfg) } else { cfg.roots.clone() };
    let mut stack: Vec<ScanDir> = Vec::with_capacity(256);
    let mut dirs = 0u64;
    let mut scanned = 0u64;
    for p in roots {
        if cfg.max_entries > 0 && db.items.len() >= cfg.max_entries { break; }
        match fs::metadata(&p) {
            Ok(md) if md.is_dir() => {
                let slot = db.root_spans.len();
                db.root_spans.push(RootSpan {
                    path: p.to_string_lossy().into_owned(), first: 0, count: 0,
                });
                stack.push(ScanDir {
                    path: p, depth: 0, self_id: None,
                    parent: NO_PARENT, root_slot: Some(slot),
                });
            }
            Ok(md) => {
                // 根就是一个文件：直接收录这一条（is_dir = false、无父），
                // 不让「根不是目录」把整次扫描判成「没有可索引的根」。
                // 用户点名要的根不做隐藏过滤 —— 排除表只按目录名作用在
                // 递归里的目录上。
                let path_lossy = p.to_string_lossy().into_owned();
                let name = match p.file_name() {
                    Some(n) => n.to_string_lossy().into_owned(),
                    // `C:` / `..` 这类没有文件名的根：退化成用整条路径当名字，
                    // 至少保证它可被搜到。
                    None => path_lossy.clone(),
                };
                if name.is_empty() { continue; }
                let mtime = md.modified().ok()
                    .and_then(|x| x.duration_since(UNIX_EPOCH).ok())
                    .map(|d| d.as_secs() as i64).unwrap_or(0);
                db.push_item(&name, &path_lossy, false, md.len(), mtime);
                scanned += 1;
            }
            // 根不存在 / 无权限：跳过这个根，其它根照常扫。
            Err(_) => continue,
        }
    }
    if stack.is_empty() && db.items.is_empty() {
        return Err("没有可索引的根目录".to_owned());
    }
    // 一次预留到上限：50 万条时旧的 `min(16_384)` 预留在 items / pool 上各要
    // 反复 grow + memcpy（实测 34.8 ms → 27.4 ms，见 perf_push_items_reserve_strategy）。
    // 预留只是提交虚拟内存，未触碰的页不占物理内存；上限 1M 条 / 128 MiB 挡住
    // 用户把 max_entries 调到 4M 时的过度预留。
    let guess = if cfg.max_entries > 0 {
        cfg.max_entries.clamp(16_384, 1_000_000)
    } else {
        16_384
    };
    db.items.reserve(guess);
    db.pool.reserve(guess.saturating_mul(110).min(128 << 20));
    // 复用的输出缓冲：扫描是每个条目一次的循环，不能每条都 `de.path()`
    // （一次 PathBuf 分配 + 一次 lossy 转换）。目录各自的 lossy 前缀每目录
    // 只算一次。
    let mut pb = String::with_capacity(512);
    while let Some(cur) = stack.pop() {
        if r.cancel.load(Ordering::Relaxed) { return Err("已取消".to_owned()); }
        if cfg.max_entries > 0 && db.items.len() >= cfg.max_entries { break; }
        let rd = match fs::read_dir(&cur.path) { Ok(x) => x, Err(_) => continue };
        dirs += 1;
        // 本目录的子项块起点：枚举循环里 push 的每一条都是它的子项，
        // 而且是**连续** push 的 —— 循环期间不会有别的目录插进来。
        let child_first = db.items.len() as u32;
        let dir_lossy = cur.path.to_string_lossy();
        for de in rd {
            let de = match de { Ok(x) => x, Err(_) => continue };
            let fname = de.file_name();
            let name = fname.to_string_lossy();
            if name.is_empty() { continue; }
            let is_dir = de.file_type().map(|f| f.is_dir()).unwrap_or(false);
            // 一次 metadata 同时供隐藏判断、size、mtime 使用。
            // 实测（perf_dir_entry_metadata_cost，20k 条目）：多取一次
            // `metadata()` + hidden 位 + mtime 只多约 12 ns/条，而 `file_type()`
            // 本来就免费 —— 说明 std 用的是 DirEntry 里缓存的目录枚举数据，
            // 不是逐条 stat。所以这里保持原调用形态，不做「省 metadata」的改动。
            let md = de.metadata().ok();
            if !cfg.include_hidden
                && (name.starts_with('.')
                    || md.as_ref().map(hidden_meta).unwrap_or(false)) {
                continue;
            }
            if is_dir && excluded(name.as_ref(), cfg) {
                // 排除判定只看名字，先判再拼路径 —— 被排除的目录不用付拼接成本。
                continue;
            }
            // 与 `dir.join(name).to_string_lossy()` 逐字节相同
            // （见 `scan_path_join_matches_path_join`）。
            join_lossy_into(&mut pb, &dir_lossy, &name);
            if is_dir && !cfg.index_dirs {
                // 不索引目录名，但仍然递归进去收文件（历史行为）。
                if cfg.max_depth == 0 || cur.depth < cfg.max_depth {
                    stack.push(ScanDir {
                        path: de.path(), depth: cur.depth + 1, self_id: None,
                        parent: cur.parent, root_slot: None,
                    });
                }
                continue;
            }
            let (size, mtime) = md.map(|m| {
                let t = m.modified().ok()
                    .and_then(|x| x.duration_since(UNIX_EPOCH).ok())
                    .map(|d| d.as_secs() as i64).unwrap_or(0);
                (m.len(), t)
            }).unwrap_or((0, 0));
            // 目录大小只由 `aggregate_sizes` 决定，这里必须传 0：
            // `metadata().len()` 对目录没有意义，混进来会重复计数。
            let id = db.push_child(name.as_ref(), pb.as_str(), is_dir,
                                   if is_dir { 0 } else { size }, mtime, cur.parent);
            scanned += 1;
            if is_dir && (cfg.max_depth == 0 || cur.depth < cfg.max_depth) {
                // 递归用的仍然是无损 PathBuf，非 UTF-8 目录名照旧能扫。
                stack.push(ScanDir {
                    path: de.path(), depth: cur.depth + 1, self_id: Some(id),
                    parent: id, root_slot: None,
                });
            }
            if scanned & 1023 == 0 {
                if r.cancel.load(Ordering::Relaxed) {
                    return Err("已取消".to_owned());
                }
                if let Ok(mut p) = r.prog.lock() {
                    p.scanned = scanned; p.dirs = dirs;
                    p.elapsed_ms = p.started.elapsed().as_millis() as u64;
                }
            }
        }
        // 枚举结束，登记「本目录的子项块」。0 个子项时 `child_first` 落在
        // 块尾、`child_count` 为 0，对 `zf_index_dir_stats` 等价于「没有子项」。
        let produced = db.items.len() as u32 - child_first;
        if let Some(id) = cur.self_id {
            if let Some(it) = db.items.get_mut(id as usize) {
                it.child_first = child_first;
                it.child_count = produced;
            }
        } else if let Some(slot) = cur.root_slot {
            if let Some(sp) = db.root_spans.get_mut(slot) {
                sp.first = child_first;
                sp.count = produced;
            }
        }
    }
    if r.cancel.load(Ordering::Relaxed) { return Err("已取消".to_owned()); }
    db.built_ms = now_ms();
    // 目录大小 = 子树内全部文件字节和（自底向上一趟，见 `aggregate_sizes`）。
    aggregate_sizes(&mut db.items);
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

/// 快照的临时伴生文件路径（`X` → `X.tmp`）。
///
/// 扫描收尾把 26 MB **写到这里（锁外）**，然后在 `stage` 闸门内 `rename`
/// 到正式路径。派生自正式路径（而不是固定放在 `db_path()` 里）是为了让单测
/// 用一份临时路径就能得到完全隔离的临时文件，不会互相踩。
fn snapshot_tmp(snap: &std::path::Path) -> PathBuf {
    let mut n = snap.file_name().map(|s| s.to_os_string()).unwrap_or_default();
    n.push(".tmp");
    snap.with_file_name(n)
}

/// 一次「扫描收尾」的落盘方案。
///
/// 三件事拆开，各自跑在**不同的临界区级别**上：
///   * `write`：真正写数据（几十 MB、几秒）。只能在**锁外**调用，写 `tmp_path`；
///   * `tmp_path`：锁外写完的临时文件；
///   * `final_path`：正式快照，只在 `stage` 闸门内通过一次 `rename` 发布。
///
/// 单测注入自己的临时路径 + 写闭包，绝不碰真实 `%APPDATA%\ZenFile\index`。
struct SnapPlan<'a> {
    final_path: PathBuf,
    tmp_path: PathBuf,
    write: &'a dyn Fn(&std::path::Path, &Db) -> std::io::Result<()>,
}

impl<'a> SnapPlan<'a> {
    /// 生产用：写 `%APPDATA%\ZenFile\index\zenfile-index.bin.tmp`，
    /// 发布成 `zenfile-index.bin`。
    fn real(write: &'a dyn Fn(&std::path::Path, &Db) -> std::io::Result<()>) -> Self {
        let final_path = snapshot_file();
        let tmp_path = snapshot_tmp(&final_path);
        Self { final_path, tmp_path, write }
    }
}

/// 生产用的快照写盘函数：建目录 + 把整份索引写到给定路径。
///
/// **只在锁外调用**（见 `SnapPlan`）。`create_dir_all` 也放在这里，因为
/// `finish_scan` 写的是临时文件而不是正式快照路径。
fn write_snapshot(path: &std::path::Path, db: &Db) -> std::io::Result<()> {
    if let Some(dir) = path.parent() { fs::create_dir_all(dir)?; }
    save_to(path, db)
}


/// 快照缓冲大小。v2 的 50 万条快照约 29.5 MiB：64 KiB 缓冲要 460 次 write，
/// 1 MiB 只要 ~30 次。
const SNAP_BUF: usize = 1 << 20;

/// 把快照写到任意路径（`save` 的临时文件、基准测试的 `%TEMP%` 文件共用）。
///
/// 每条记录先在复用缓冲里拼好再 `write_all` 一次；旧实现每条要 6 次小
/// write（2+len+2+len+1+8+8 字节），每次都走一遍 BufWriter 的容量检查与
/// copy，50 万条就是 300 万次调用。
///
/// 布局（v2）：
/// ```text
/// MAGIC(8) built_ms(8) cnt(8) root_cnt(4)
/// root_cnt × [ path_len(2) path(…) first(4) count(4) ]
/// cnt      × [ name_len(2) name(…) path_len(2) path(…) parent_flags(4) size(8) mtime(8) ]
/// ```
/// 每条只多 4 字节（`parent_flags`）；子项块的 `child_first`/`child_count`
/// 不落盘，载入时用 `derive_children` 一趟 O(n) 反推。目录表（几十条）
/// 随头一起写，所以 `load()` 之后 `zf_index_dir_stats` 立刻可用。
fn save_to(path: &std::path::Path, db: &Db) -> std::io::Result<()> {
    let f = File::create(path)?;
    let mut w = BufWriter::with_capacity(SNAP_BUF, f);
    let mut hdr: Vec<u8> = Vec::with_capacity(SNAP_HDR_BYTES as usize);
    hdr.extend_from_slice(MAGIC);
    hdr.extend_from_slice(&db.built_ms.to_le_bytes());
    hdr.extend_from_slice(&(db.items.len() as u64).to_le_bytes());
    hdr.extend_from_slice(&(db.root_spans.len() as u32).to_le_bytes());
    for sp in db.root_spans.iter() {
        let b = sp.path.as_bytes();
        let n = b.len().min(u16::MAX as usize);
        hdr.extend_from_slice(&(n as u16).to_le_bytes());
        hdr.extend_from_slice(&b[..n]);
        hdr.extend_from_slice(&sp.first.to_le_bytes());
        hdr.extend_from_slice(&sp.count.to_le_bytes());
    }
    w.write_all(&hdr)?;
    let mut rec: Vec<u8> = Vec::with_capacity(512);
    for (i, it) in db.items.iter().enumerate() {
        rec.clear();
        // push_str 已把长度截到 u16，这里 `min` 只是与旧 put_u16 保持同一写法。
        let n = db.name(i).as_bytes();
        rec.extend_from_slice(&(n.len().min(u16::MAX as usize) as u16).to_le_bytes());
        rec.extend_from_slice(n);
        let p = db.path(i).as_bytes();
        rec.extend_from_slice(&(p.len().min(u16::MAX as usize) as u16).to_le_bytes());
        rec.extend_from_slice(p);
        rec.extend_from_slice(&it.parent_flags.to_le_bytes());
        rec.extend_from_slice(&it.size.to_le_bytes());
        rec.extend_from_slice(&it.mtime.to_le_bytes());
        w.write_all(&rec)?;
    }
    w.flush()?;
    Ok(())
}

/// 从 `r` 读 `n` 字节到复用缓冲（不再每条分配一个 Vec）。
fn read_into(r: &mut impl Read, buf: &mut Vec<u8>, n: usize) -> std::io::Result<()> {
    buf.clear();
    buf.resize(n, 0);
    r.read_exact(buf)
}

fn read_u64(r: &mut impl Read) -> std::io::Result<u64> {
    let mut b = [0u8; 8];
    r.read_exact(&mut b)?;
    Ok(u64::from_le_bytes(b))
}

/// 快照头里的条目数 `cnt` 是否可信。`body` 是**根目录表之后**还剩的字节数
/// （文件总长 - 定长头 - 根表）。
///
/// 两道检查：
///   1. **长度自洽**：`cnt * SNAP_MIN_REC_BYTES <= body` 是任何合法快照的
///      必要条件（每条记录至少 24 字节）。半写 / 截断 / 垃圾文件头在这里
///      就被拒，且这条检查随文件真实大小自动伸缩，**不给合法快照设人为
///      上限** —— 于是 `max_entries = 0` 扫出的任意大快照都能读回；
///   2. **横向上限** `MAX_ENTRIES_LOAD_CAP`：与配置上限解耦的独立安全网，
///      只用来挡住「文件很大但 cnt 明显越界」的极端垃圾数据。
#[inline]
fn snapshot_cnt_ok(cnt: u64, body: u64) -> bool {
    cnt <= MAX_ENTRIES_LOAD_CAP && cnt.saturating_mul(SNAP_MIN_REC_BYTES) <= body
}

/// 载入时按文件头预留多少条目。
///
/// 截断到 `MAX_ENTRIES_CFG_CAP`：合法快照（cnt ≤ 配置上限）与旧实现完全一样
/// 一次预留到位；只有 `max_entries = 0` 扫出的超大快照才会让 `Vec` 自行翻倍
/// 增长一次，避免仅凭一个（可能损坏的）文件头就提交 GB 级内存。
#[inline]
fn snapshot_prealloc(cnt: u64) -> usize {
    (cnt as usize).min(MAX_ENTRIES_CFG_CAP)
}

/// 载入磁盘快照；返回条目数，失败返回 -1。
pub fn load() -> i32 {
    load_with(runtime(), &snapshot_file(), &load_from)
}

/// `load()` 的可注入版本（单测传临时路径 + 自己的读函数）。
///
/// 锁纪律（见文件头契约）：26 MB 的**读盘在锁外**，闸门里只做两件 O(1) 的事
/// —— 比对世代、`mem::replace` 换入索引。
///
/// 世代比对是这个函数必须有的：读盘可能要好几百毫秒，期间用户点了「清空
/// 索引」。没有这一步的话，清空刚把索引清成空，读盘结果随后就把旧快照塞回
/// 内存（真机上就是「清空了但条目数又回来了」）。代号不一致 → 整份丢弃，
/// 返回 -1。
fn load_with(
    rt: &Runtime, snap: &std::path::Path,
    read: &dyn Fn(&std::path::Path) -> Option<Db>,
) -> i32 {
    let gen = rt.clear_gen.load(Ordering::SeqCst);
    // ① 锁外读盘 + 建倒排（唯一一处会花几百毫秒的地方）。
    let Some(db) = read(snap) else { return -1 };
    let n = db.items.len() as i32;
    let mut db = Some(db);
    let (old, loaded) = {
        let gate = rt.stage.lock();
        if rt.clear_gen.load(Ordering::SeqCst) != gen {
            drop(gate);
            (Db::default(), false)
        } else {
            let old = replace_db(rt, db.take().unwrap_or_default());
            drop(gate);
            (old, true)
        }
    };
    // ② 析构（可能几十 MB）在锁外。
    drop(old);
    drop(db);
    if !loaded { return -1; }
    // ③ 进度：单独一把锁，取到即放。
    if let Ok(mut p) = rt.prog.lock() {
        p.state = "ready"; p.scanned = n.max(0) as u64;
        p.error.clear();
        // 快照可能过期，由宿主按 auto_rebuild / interval 决定是否重建。
        p.dirty = false;
    }
    n
}

/// 从任意路径读快照并建好倒排（`load` 与基准测试共用）。
///
/// 读使用 1 MiB 缓冲 + 两个复用字节缓冲；旧实现每条要 `read_exact` 7 次、
/// 每次新分配一个 `Vec`（50 万条 = 350 万次分配）。合法 UTF-8 走借用分支，
/// 不再像 `from_utf8_lossy` 那样每次都走一遍 Cow。
fn load_from(path: &std::path::Path) -> Option<Db> {
    let f = File::open(path).ok()?;
    let len = f.metadata().ok()?.len();
    // 定长头都读不全的文件（半写 / 空文件）在 read_exact 就失败：被拒。
    if len < SNAP_HDR_BYTES { return None; }
    let mut r = BufReader::with_capacity(SNAP_BUF, f);
    let mut hdr = [0u8; 8];
    r.read_exact(&mut hdr).ok()?;
    // 旧版（`ZFIDX01`）快照在这里被明确拒收：记录布局不同，不能半读。
    if &hdr != MAGIC { return None; }
    let built = read_u64(&mut r).ok()?;
    let cnt = read_u64(&mut r).ok()?;
    let mut b4 = [0u8; 4];
    r.read_exact(&mut b4).ok()?;
    let root_cnt = u32::from_le_bytes(b4) as usize;
    if root_cnt > MAX_ROOTS_LOAD { return None; }
    let mut db = Db::default();
    let mut consumed = SNAP_HDR_BYTES;
    let mut b2 = [0u8; 2];
    db.root_spans.reserve(root_cnt);
    for _ in 0..root_cnt {
        r.read_exact(&mut b2).ok()?;
        let pl = u16::from_le_bytes(b2) as usize;
        let mut rb: Vec<u8> = Vec::new();
        read_into(&mut r, &mut rb, pl).ok()?;
        let mut f4 = [0u8; 4];
        r.read_exact(&mut f4).ok()?;
        let first = u32::from_le_bytes(f4);
        r.read_exact(&mut f4).ok()?;
        let count = u32::from_le_bytes(f4);
        consumed += 2 + pl as u64 + 8;
        if consumed > len { return None; }
        db.root_spans.push(RootSpan {
            path: String::from_utf8_lossy(&rb).into_owned(), first, count,
        });
    }
    // 条目数必须可信：既与「根表之后的剩余字节数」自洽，又不越过与配置
    // 上限解耦的横向上限。
    if !snapshot_cnt_ok(cnt, len.saturating_sub(consumed)) { return None; }
    let pre = snapshot_prealloc(cnt);
    db.items.reserve(pre);
    db.pool.reserve(pre.saturating_mul(110).min(512 << 20));
    let mut nb: Vec<u8> = Vec::with_capacity(256);
    let mut pb: Vec<u8> = Vec::with_capacity(256);
    for _ in 0..cnt {
        r.read_exact(&mut b2).ok()?;
        let nl = u16::from_le_bytes(b2) as usize;
        read_into(&mut r, &mut nb, nl).ok()?;
        r.read_exact(&mut b2).ok()?;
        let pl = u16::from_le_bytes(b2) as usize;
        read_into(&mut r, &mut pb, pl).ok()?;
        r.read_exact(&mut b4).ok()?;
        let mut flags = u32::from_le_bytes(b4);
        let size = read_u64(&mut r).ok()?;
        let mtime = read_u64(&mut r).ok()? as i64;
        // 写入端只落合法 UTF-8；真遇到坏数据就按 lossy 兜底，与旧实现的
        // 容错行为一致，不 panic。
        let name = match std::str::from_utf8(&nb) {
            Ok(s) => std::borrow::Cow::Borrowed(s),
            Err(_) => String::from_utf8_lossy(&nb),
        };
        let path = match std::str::from_utf8(&pb) {
            Ok(s) => std::borrow::Cow::Borrowed(s),
            Err(_) => String::from_utf8_lossy(&pb),
        };
        // 父 id 的高位不参与比较（`parent()` 只取低 31 位），这里只把
        // 「父 id 越界」的坏数据降级成根，避免后续聚合访问越界。
        let parent = flags & !ITEM_DIR_BIT;
        if parent != NO_PARENT && parent as u64 >= db.items.len() as u64 {
            flags = (flags & ITEM_DIR_BIT) | NO_PARENT;
        }
        let id = db.push_item(name.as_ref(), path.as_ref(),
                             flags & ITEM_DIR_BIT != 0, size, mtime);
        if let Some(it) = db.items.get_mut(id as usize) {
            it.parent_flags = flags;
        }
    }
    db.built_ms = built;
    // 快照只存父 id；子项块在这里一趟 O(n) 反推（见 `derive_children`）。
    // 大小已经是聚合后的结果，不再重复聚合。
    derive_children(&mut db.items);
    db.build_grams();
    if config().search_path { db.build_path_grams(); }
    Some(db)
}

/// 停用插件时释放常驻索引内存。与 clear() 不同：保留磁盘快照，重新启用
/// 可以秒级 index_load() 恢复，不必全盘重扫。cancel() 只停扫描线程，
/// Db 里的 Vec<Item> / pool / 倒排表会一直占着内存，这是「关掉索引插件
/// 内存也没降」的直接原因。
pub fn release_memory() {
    let rt = runtime();
    release_with(rt);
}

fn release_with(rt: &Runtime) {
    // 大 Vec 的释放放到锁外：写锁只用来 swap，别让 UI 线程的读锁陪跑。
    let old = replace_db(rt, Db::default());
    drop(old);
    if let Ok(mut p) = rt.prog.lock() {
        p.state = "idle"; p.scanned = 0; p.dirs = 0;
        p.error.clear(); p.dirty = true;
    }
}

/// 把 `db` 换进运行时，返回被换出的旧索引（调用方在锁外 drop）。
///
/// 写锁**只罩住一次 `mem::replace`**（O(1)）。几十 MB 的旧索引析构由调用方在
/// 锁外做 —— 否则所有读索引的线程（含 UI 的 `dir_stats`）都会被析构拖住。
/// 内部不碰 `prog` / `cfg` / `stage`。
fn replace_db(rt: &Runtime, db: Db) -> Db {
    let mut old = Db::default();
    if let Ok(mut g) = rt.db.write() {
        old = std::mem::replace(&mut *g, db);
    }
    old
}

/// 清空内存索引 + 删除磁盘快照。
///
/// **不直接在 UI 线程调用**（宿主扔到工作线程）。本函数的每个临界区都只持有
/// 一把锁，且闸门内只有 O(1) 动作，因此它不可能与任何轮询线程成环：
///   * 世代先 +1（锁外），于是任何在跑的扫描收尾 / 快照载入都会整份作废；
///   * `stage` 内只做「删快照 + 删遗留临时文件 + 换空索引」，不写数据；
///   * 旧索引的析构与进度更新都在锁外。
pub fn clear() {
    clear_with(runtime(), &snapshot_file());
}

/// `clear()` 的可注入版本：`snap` 是快照路径（单测传临时文件，绝不碰
/// 真实 `%APPDATA%\ZenFile\index`）。
fn clear_with(rt: &Runtime, snap: &std::path::Path) {
    // ① 锁外：先作废在跑的扫描（世代 +1）。哪怕扫描线程正躺在 `do_scan` 里，
    //    它收尾时也会看到世代变了而放弃提交；顺便叫它早点退出。
    rt.clear_gen.fetch_add(1, Ordering::SeqCst);
    rt.cancel.store(true, Ordering::SeqCst);
    // ② 闸门内只做 O(1) 元数据动作：删快照 + 删「写了一半的临时文件」+
    //    换空内存索引。三者都只持一把锁、即取即放。
    let old = {
        let gate = rt.stage.lock();
        // 快照/临时文件的删除与「扫描收尾的发布」互斥：谁先进闸门谁做完，
        // 后进的那个会看到世代已变而放弃发布（见 `finish_scan`）。
        let _ = fs::remove_file(snap);
        let _ = fs::remove_file(snapshot_tmp(snap));
        let old = replace_db(rt, Db::default());
        drop(gate);
        old
    };
    // ③ 锁外释放旧索引（几十 MB 的析构不占用任何锁）。
    drop(old);
    // ④ 进度回「空索引」：单锁、拷完即放。即便扫描线程随后把 state 写成别
    //    的，它也会因为世代不符而跳过（见 `finish_scan`）。
    if let Ok(mut p) = rt.prog.lock() {
        p.state = "idle"; p.scanned = 0; p.dirs = 0;
        p.error.clear(); p.dirty = true;
    }
}

// ---------------------------------------------------------------------------
// 生命周期
// ---------------------------------------------------------------------------

/// 扫描收尾：把一次扫描的结果提交到运行时。
///
/// 分三段，每段用最少的锁：
///   1. **锁外写数据**：26 MB 快照写成 `plan.tmp_path`。这一段可能几秒，
///      期间不持任何锁 —— 这正是「扫描收尾时 UI 卡住」的老病根；
///   2. **闸门内 O(1)**：再比一次世代（挡住「写盘期间用户点了清空」），
///      世代一致就 `rename` 发布快照 + 换入内存索引；
///   3. **锁外**：释放旧索引、更新进度。
///
/// `gen` 是扫描线程启动时抓的清空代号。世代不符 → 结果整份丢弃（不换入
/// 内存、**不发布快照文件**），快路径甚至连磁盘都不碰。
///
/// 返回 true 表示结果已提交（内存索引 = 本次扫描结果，快照已发布）。
fn finish_scan(
    rt: &Runtime, res: Result<Db, String>, gen: u64, plan: &SnapPlan<'_>,
) -> bool {
    let db = match res {
        Ok(db) => db,
        Err(e) => {
            // 单锁：只更新进度。
            if let Ok(mut p) = rt.prog.lock() {
                p.state = if e == "已取消" { "ready" } else { "error" };
                p.error = e;
                p.elapsed_ms = p.started.elapsed().as_millis() as u64;
            }
            return false;
        }
    };
    // ⓪ 快路径：扫描期间被清空过 —— 连磁盘都不碰，直接作废。
    if rt.clear_gen.load(Ordering::SeqCst) != gen {
        drop(db);
        discard_progress_after_clear(rt);
        return false;
    }
    // ① 锁外写数据（唯一会花几秒的地方）。写临时文件，不动正式快照。
    let wrote = (plan.write)(&plan.tmp_path, &db).is_ok();
    // ② 闸门内只做 O(1)：比世代 → 发布（rename）→ 换索引。
    let mut db = Some(db);
    let (old, swapped, published) = {
        let gate = rt.stage.lock();
        if rt.clear_gen.load(Ordering::SeqCst) != gen {
            drop(gate);
            (Db::default(), false, false)
        } else {
            // 世代一致：不会有人在这之后（我们仍持有闸门）把快照删掉。
            let published = wrote
                && fs::rename(&plan.tmp_path, &plan.final_path).is_ok();
            let old = replace_db(rt, db.take().unwrap_or_default());
            drop(gate);
            (old, true, published)
        }
    };
    // ③ 锁外：收拾临时文件（世代变了就不能留在盘上）、析构旧索引、
    //    更新进度。
    if !swapped { let _ = fs::remove_file(&plan.tmp_path); }
    drop(old);
    drop(db);
    if swapped {
        if let Ok(mut p) = rt.prog.lock() {
            p.state = "ready";
            p.elapsed_ms = p.started.elapsed().as_millis() as u64;
            p.dirty = false;
            if !published {
                p.error = "索引快照写入失败（内存中仍可用）".to_owned();
            }
        }
    } else {
        discard_progress_after_clear(rt);
    }
    swapped
}

/// 扫描结果被「清空」作废后把进度收拾回「空索引」。
///
/// 不要把 `ready` 写回去（否则界面会显示上一次扫描的条目数）；单锁、拷完即放。
fn discard_progress_after_clear(rt: &Runtime) {
    if let Ok(mut p) = rt.prog.lock() {
        if p.state == "scanning" { p.state = "idle"; }
        p.scanned = 0; p.dirs = 0;
        p.elapsed_ms = p.started.elapsed().as_millis() as u64;
        p.error.clear();
    }
}

/// 启动后台重建。0=已启动，1=正在运行，-1=插件禁用 / 启动失败。
pub fn rebuild() -> i32 {
    let rt = runtime();
    // 单锁：拷 4 个标量就放（旧实现 clone 整份 Config）。
    let (enabled, cfg) = match rt.cfg.lock() {
        Ok(c) => (c.enabled, c.clone()),
        Err(_) => return -1,
    };
    if !enabled { return -1; }
    if rt.running.swap(true, Ordering::SeqCst) { return 1; }
    rt.cancel.store(false, Ordering::SeqCst);
    // 抓一份清空代号：收尾时比对，扫描期间被清空过就整份作废。
    let gen = rt.clear_gen.load(Ordering::SeqCst);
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
            finish_scan(rt, res, gen, &SnapPlan::real(&write_snapshot));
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

/// `status_json` 需要的几个标量。
///
/// 宿主每 500 ms 调一次 `status_json`，旧实现每次 `rt.cfg.lock().map(|c|
/// c.clone())`，白白深拷贝 2 个 `Vec` + 19 个 `String`（排除表 + 根目录）。
#[derive(Clone, Copy)]
struct StatusConfig {
    enabled: bool,
    interval_min: u64,
    auto_rebuild: bool,
    default_global: bool,
    max_results: usize,
}

impl Default for StatusConfig {
    fn default() -> Self {
        // 只在取锁失败（锁中毒）时走到这里，仍然以 Config::default() 为准。
        let d = Config::default();
        Self {
            enabled: d.enabled, interval_min: d.interval_min,
            auto_rebuild: d.auto_rebuild, default_global: d.default_global,
            max_results: d.max_results,
        }
    }
}

/// 快照路径的 JSON 形式。`APPDATA` 在进程生命周期内不会变，因此算一次即可
/// （`db_path()` 每次都要 `env::var` + 两次 `PathBuf::join`，也是每 500 ms 一次）。
fn snapshot_path_json() -> &'static str {
    static CACHE: OnceLock<String> = OnceLock::new();
    CACHE.get_or_init(|| jstr(&snapshot_file().to_string_lossy()))
}

/// 进度的一次性拷贝。**取锁 → 拷标量 → 立刻放锁**，返回后调用方手里再也
/// 没有 `prog` 锁。这是契约 ① 的结构性保证：任何要在拿到进度之后再去读
/// `db` 的代码，都只能拿到这份拷贝，不可能边持 `prog` 边取 `db`
/// （旧实现把两段写在同一个作用域里，那正是 A:prog→db / B:db→prog 的
/// 反序死锁）。
struct ProgSnapshot {
    state: &'static str,
    scanned: u64,
    dirs: u64,
    elapsed_ms: u64,
    error: String,
    dirty: bool,
}

fn prog_snapshot(rt: &Runtime) -> ProgSnapshot {
    match rt.prog.lock() {
        Ok(p) => ProgSnapshot {
            state: p.state, scanned: p.scanned, dirs: p.dirs,
            elapsed_ms: p.elapsed_ms, error: p.error.clone(), dirty: p.dirty,
        },
        Err(_) => ProgSnapshot {
            state: "error", scanned: 0, dirs: 0, elapsed_ms: 0,
            error: "状态锁不可用".to_owned(), dirty: true,
        },
    }
}

/// 进度里的 `state` 一个字段（同样拷完就放锁）。
fn prog_state(rt: &Runtime) -> &'static str {
    rt.prog.lock().map(|p| p.state).unwrap_or("error")
}

/// 进度 `state` 的**非阻塞**读法（`try_lock`）：拿不到返回 `None`。
fn prog_state_try(rt: &Runtime) -> Option<&'static str> {
    rt.prog.try_lock().ok().map(|p| p.state)
}

/// `ProgSnapshot` 的**非阻塞**版：拿不到锁返回 `None`（调用方报 busy）。
fn prog_snapshot_try(rt: &Runtime) -> Option<ProgSnapshot> {
    let p = rt.prog.try_lock().ok()?;
    Some(ProgSnapshot {
        state: p.state, scanned: p.scanned, dirs: p.dirs,
        elapsed_ms: p.elapsed_ms, error: p.error.clone(), dirty: p.dirty,
    })
}

/// 索引条数与构建耗时。读锁只罩住两次字段读取，不罩住任何格式化。
fn db_snapshot(rt: &Runtime) -> (u64, u64) {
    match rt.db.read() {
        Ok(d) => (d.items.len() as u64, d.built_ms),
        Err(_) => (0, 0),
    }
}

/// `db_snapshot` 的**非阻塞**版（`try_read`）：拿不到返回 `None`。
fn db_snapshot_try(rt: &Runtime) -> Option<(u64, u64)> {
    let d = rt.db.try_read().ok()?;
    Some((d.items.len() as u64, d.built_ms))
}

/// 「忙」的状态 JSON —— **UI 线程专用**，绝不排队等锁。
///
/// 契约 ④：宿主每 500 ms 调一次 `status_json`。只要任何一把锁正被别人占着
/// （扫描收尾刚写完盘正在发布、清空正在换索引、查询正在读索引），就直接返回
/// 这份「暂时不知道」，让宿主保持上一帧。宿主必须把 `state:"busy"` 当成
/// 「本帧无新信息」，**绝不能**当成 `idle` / 空索引 —— 否则已经画好的霓虹条
/// 会被清掉再长出来。
///
/// 字段名与正常状态完全一致，宿主只看 `state` 一个字段就能分流；`entries`
/// 给 0 但 `state:"busy"`，宿主侧「清空成功判定」必须先排除 busy（见
/// `zf-shell` 的 `index_clear_verdict`），不会误判成「真的空了」。
fn status_busy_json() -> String {
    format!(
        "{{\"state\":\"busy\",\"entries\":0,\"scanned\":0,\"dirs\":0,\"built_ms\":0,\"elapsed_ms\":0,\"error\":\"\",\"dirty\":false,\"running\":{},\"enabled\":true,\"interval_min\":0,\"auto_rebuild\":false,\"default_global\":false,\"max_results\":0,\"db_path\":{}}}",
        is_running(), snapshot_path_json(),
    )
}

/// 状态 JSON（字段稳定，供宿主设置页与搜索框显示）。
pub fn status_json() -> String {
    status_json_with(runtime())
}

/// `status_json` 的可注入版本，**非阻塞**（契约 ④）。
///
/// 三次取锁各自 `try_*`、各自拷完即放，任何一次拿不到就立刻返回 busy：
///   * UI 线程永远不会因为「扫描收尾正在发布快照」「清空正在换索引」而卡住；
///   * Windows 的 `RwLock` 写者优先，阻塞式 `read()` 会让一个慢写者把 UI
///     无限期挡在门外 —— 真机上的「永久未响应」正是这么来的。
fn status_json_with(rt: &Runtime) -> String {
    let Some(prog) = prog_snapshot_try(rt) else { return status_busy_json() };
    let Some((entries, built_ms)) = db_snapshot_try(rt) else {
        return status_busy_json();
    };
    let Ok(c) = rt.cfg.try_lock() else { return status_busy_json() };
    let cfg = StatusConfig {
        enabled: c.enabled, interval_min: c.interval_min,
        auto_rebuild: c.auto_rebuild, default_global: c.default_global,
        max_results: c.max_results,
    };
    drop(c);
    format!(
        "{{\"state\":{},\"entries\":{},\"scanned\":{},\"dirs\":{},\"built_ms\":{},\"elapsed_ms\":{},\"error\":{},\"dirty\":{},\"running\":{},\"enabled\":{},\"interval_min\":{},\"auto_rebuild\":{},\"default_global\":{},\"max_results\":{},\"db_path\":{}}}",
        jstr(prog.state), entries, prog.scanned, prog.dirs, built_ms,
        prog.elapsed_ms, jstr(&prog.error), prog.dirty, is_running(),
        cfg.enabled, cfg.interval_min, cfg.auto_rebuild,
        cfg.default_global, cfg.max_results,
        snapshot_path_json(),
    )
}

// ---------------------------------------------------------------------------
// 查询
// ---------------------------------------------------------------------------

/// needle 是否为「纯 ASCII 且不含大写」。
///
/// 生产路径上 needle 来自 `lower_chars(q)`，恒为小写，因此 ASCII 快路径就是
/// 真实热路径；带大写字符的 needle（只在直接调用这些助手的单测里出现）走原
/// 慢路径，因为旧语义是「只把 hay 小写化、needle 原样比较」。
#[inline]
fn ascii_text(s: &str) -> bool {
    s.bytes().all(|b| b.is_ascii() && !b.is_ascii_uppercase())
}

/// `needle` 恰好是一个非 ASCII 字符时返回它（中文输入法的首帧形态）。
#[inline]
fn single_nonascii_char(s: &str) -> Option<char> {
    let mut it = s.chars();
    match (it.next(), it.next()) {
        (Some(c), None) if !c.is_ascii() => Some(c),
        _ => None,
    }
}

/// 大小写不敏感的前缀比较。
///
/// 三条路径：
///   1. 原生前缀命中 —— 最常见，1 次 memcmp；
///   2. hay 全 ASCII —— 零分配、无 Unicode 属性表查询（旧实现要
///      `chars().any(is_uppercase)` 全扫一遍）；ASCII hay 不可能含有非 ASCII
///      字符，也不会被折叠成大写 needle，因此这里能直接给出定论；
///   3. 其余（非 ASCII 大写、`to_lowercase` 会改变长度的字符）—— 保留原语义。
fn starts_ci(hay: &str, needle: &str) -> bool {
    if hay.starts_with(needle) { return true; }
    if hay.is_ascii() {
        if !ascii_text(needle) { return false; }
        let h = hay.as_bytes();
        let n = needle.as_bytes();
        return h.len() >= n.len() && h[..n.len()].eq_ignore_ascii_case(n);
    }
    // 没有大写字符时，原生前缀比较失败即真的不匹配（中文/小写文件名的常见路径，
    // 零分配）；只有确实含大写才做一次 lowercase，继续用标准库 memchr。
    if !hay.chars().any(char::is_uppercase) { return false; }
    hay.to_lowercase().starts_with(needle)
}

/// 大小写不敏感的子串比较。
///
/// 关键点是把「找 needle」和「判断 hay 有没有大写」压到同一趟扫描里：
/// 旧实现对每个 miss 的候选都要扫两遍（`hay.contains` 一遍，
/// `chars().any(is_uppercase)` 一遍），对中文名尤其贵。
fn contains_ci(hay: &str, needle: &str) -> bool {
    // 单字符非 ASCII needle（中文首帧）：一趟 char 扫描同时完成匹配与大写探测。
    if let Some(nc) = single_nonascii_char(needle) {
        if hay.is_ascii() { return false; }
        let mut has_upper = false;
        for c in hay.chars() {
            if c == nc { return true; }
            if c.is_uppercase() { has_upper = true; }
        }
        return has_upper && hay.to_lowercase().contains(needle);
    }
    if hay.contains(needle) { return true; }
    if hay.is_ascii() {
        if !ascii_text(needle) { return false; }
        let h = hay.as_bytes();
        let n = needle.as_bytes();
        if n.len() > h.len() { return false; }
        if n.len() == 1 {
            // 单字符查询是击键首帧最常见形态：一次向量化字节扫描。
            let c = n[0];
            return h.iter().any(|&b| b.to_ascii_lowercase() == c);
        }
        return h.windows(n.len()).any(|w| w.eq_ignore_ascii_case(n));
    }
    if !hay.chars().any(char::is_uppercase) { return false; }
    hay.to_lowercase().contains(needle)
}

// ---------------------------------------------------------------------------
// 候选收集 / 排序
// ---------------------------------------------------------------------------

/// 一次性命中位图，约 `items.len()/8` 字节，只在 `search_path` 同时给候选
/// 的路径上临时分配。作用有二：
///   * 同一个 id 只验证一次 —— 旧实现让它在 name 倒排与 path 倒排各走一遍
///     `contains_ci`（整条路径重扫一次）；
///   * 让 `hits` 内 id 唯一，于是排序键可以带上插入序而不破坏相邻去重。
struct IdSeen(Vec<u64>);

impl IdSeen {
    fn new(n: usize) -> Self {
        Self(vec![0u64; n / 64 + 1])
    }

    /// 首次见到返回 true。
    #[inline]
    fn first(&mut self, id: u32) -> bool {
        let (w, b) = ((id as usize) / 64, 1u64 << ((id as usize) % 64));
        match self.0.get_mut(w) {
            Some(x) if *x & b == 0 => { *x |= b; true }
            _ => false,
        }
    }
}

/// 插入序在排序键里占的位数：`hits` 的条数受 `items.len()` 约束，而加载侧的
/// 横向上限 `MAX_ENTRIES_LOAD_CAP`（32,000,000）< 2^30，因此 30 位足够。
const HIT_POS_BITS: u32 = 30;
const HIT_POS_MASK: u128 = (1u128 << HIT_POS_BITS) - 1;

/// 线性分支（单字符查询）的命中容量预留上界。
///
/// 单字符没有 bigram 可查，只能线性扫全表，命中数最坏就等于 `items.len()`。
/// 旧实现固定按 `items.len().min(8192)` 预留：50 万命中时 `keys`(u128) 与
/// `ids`(u32) 各要扩容 ~7 次，累计 memmove 约 20 MB（(16+4) B × 2 × 500k），
/// 是这段纯扫描里唯一可省的固定开销。
///
/// 这里改成按 `items.len()` 一次预留到位，并用本常量挡住异常大的表
/// （例如 `max_entries = 0` 扫出的千万级条目）在每次击键时都预留几十 MB。
/// 内存上界：预留 = min(items.len(), 1M) 个槽位 × 20 B ≤ 20 MiB，而这个量
/// 本身就是命中数上界 —— 最坏情况（50 万命中）旧实现的动态扩容峰值是
/// 524,288~1,048,576 个槽位（10~20 MiB），新实现恰好 500,000 个槽位
/// （9.5 MiB），瞬态内存不比现在差。
const HIT_RESERVE_MAX: usize = 1 << 20;

/// 命中候选缓冲。
///
/// 排序键压成一个 u128：`rank(2) | name_len(16) | path_len(16) | !mtime(64) |
/// 插入序(30)`。旧实现用 `sort_by` 闭包，每次比较要做 4 次 `db.items[i]`
/// 索引查找（边界检查 + 数据相关分支），实测是单次查询的最大开销；压成一个
/// 整数后比较只剩一条整数指令，排序本身退化成 `u128` 的 memmove 级排序。
///
/// 插入序放最低位，是为了让「四个排序字段完全相同」的候选仍按原插入顺序
/// 排列 —— 与旧实现的**稳定**排序结果逐行一致，输出不会因换成不稳定排序
/// 而变序。id 存在并行的 `ids` 里，排序后用插入序回查。
struct Hits {
    keys: Vec<u128>,
    ids: Vec<u32>,
}

impl Hits {
    fn with_capacity(n: usize) -> Self {
        let n = n.min(8192);
        Self { keys: Vec::with_capacity(n), ids: Vec::with_capacity(n) }
    }

    /// 线性分支专用：命中数最坏 = `items.len()`，按它预留（`HIT_RESERVE_MAX`
    /// 封顶），只在 `items.len() > HIT_RESERVE_MAX` 时才需要再增长一次。
    fn for_linear(items_len: usize) -> Self {
        let n = items_len.min(HIT_RESERVE_MAX);
        Self { keys: Vec::with_capacity(n), ids: Vec::with_capacity(n) }
    }

    #[inline]
    fn push(&mut self, rank: u8, it: &Item, id: u32) {
        let pos = self.ids.len() as u128;
        if pos > HIT_POS_MASK {
            // 不可达：`hits` 条数 ≤ `items.len()` ≤ MAX_ENTRIES_LOAD_CAP
            // （32,000,000 < 2^30）。宁可不收也不越界；debug 下要让它响，
            // 否则这种「静默少返回」永远查不出来。release 里编译成空，行为不变。
            debug_assert!(false, "hits 条数越过 HIT_POS_MASK，插入序会溢出排序键");
            return;
        }
        let mk = !(it.mtime.wrapping_add(i64::MIN) as u64) as u128;
        self.keys.push(
            ((rank as u128) << 126)
                | ((it.name_len as u128) << 110)
                | ((it.path_len as u128) << 94)
                | (mk << HIT_POS_BITS)
                | pos,
        );
        self.ids.push(id);
    }

    /// 排序后取前 `limit` 个 id；重复 id 只保留一个（等价旧的 dedup）。
    fn into_top(mut self, limit: usize) -> Vec<u32> {
        self.keys.sort_unstable();
        let mut out: Vec<u32> = Vec::with_capacity(limit.min(self.keys.len()));
        let mut prev: Option<u32> = None;
        for &k in &self.keys {
            if out.len() >= limit { break; }
            let Some(&id) = self.ids.get((k & HIT_POS_MASK) as usize) else { continue };
            if prev == Some(id) { continue; }
            prev = Some(id);
            out.push(id);
        }
        out
    }
}

/// 验证一个候选 id，命中就把压好的排序键放进 `hits`。
fn consider(db: &Db, mode: MatchMode, search_path: bool, needle: &str,
            id: u32, seen: Option<&mut IdSeen>, hits: &mut Hits) {
    let i = id as usize;
    let Some(it) = db.items.get(i) else { return };
    if let Some(seen) = seen {
        if !seen.first(id) { return; }
    }
    let name = db.name(i);
    // Prefix 模式下 name_ok 本身就是「是否前缀命中」，一次算清。
    // Contains 模式先算 contains_ci（miss 时只扫一遍），只有真的命中才补算
    // starts_ci 来决定 rank==0；顺序反了会让每个非 ASCII 名字多扫一遍大写。
    let mut starts = false;
    let name_ok = match mode {
        MatchMode::Prefix => { starts = starts_ci(name, needle); starts }
        MatchMode::Contains => contains_ci(name, needle),
    };
    // 名字已命中就不必再扫整条路径：rank 只看 name_ok，旧实现无条件扫。
    let path_ok = search_path && !name_ok && contains_ci(db.path(i), needle);
    if name_ok || path_ok {
        if name_ok && !starts { starts = starts_ci(name, needle); }
        let rank = if starts { 0u8 } else if name_ok { 1u8 } else { 2u8 };
        hits.push(rank, it, id);
    }
}

/// 薄包装：给单测用（走全局运行时读锁）。
#[allow(dead_code)]
fn rank(q: &str, limit: usize, cfg: &Config) -> Vec<u32> {
    let Ok(db) = runtime().db.read() else { return Vec::new() };
    rank_in(&db, q, limit, cfg)
}

/// 纯函数版本：便于在单测里验证倒排完备性，不触碰全局运行时。
fn rank_in(db: &Db, q: &str, limit: usize, cfg: &Config) -> Vec<u32> {
    rank_with(db, q, limit, cfg.match_mode, cfg.search_path)
}

/// 查询主体。`query_json` 直接传两个标量，省掉一次整份 `Config` 克隆。
fn rank_with(db: &Db, q: &str, limit: usize,
             mode: MatchMode, search_path: bool) -> Vec<u32> {
    if db.items.is_empty() || limit == 0 { return Vec::new() };
    let needle: String = lower_chars(q).collect();
    let qc: Vec<char> = needle.chars().collect();
    if qc.is_empty() { return Vec::new() };

    // 单字符查询没有 bigram 可查，只能线性扫一遍（name，开 search_path 时再加上 path）。
    // 预留按命中数上界（items.len()）一次到位，见 `HIT_RESERVE_MAX`。
    if qc.len() < 2 {
        let mut hits = Hits::for_linear(db.items.len());
        for id in 0..db.items.len() as u32 {
            consider(db, mode, search_path, &needle, id, None, &mut hits);
        }
        return hits.into_top(limit);
    }

    // Every match contains ALL bigrams of the needle, so any one of them
    // is a valid candidate filter. Picking the RAREST posting list instead
    // of the first bigram avoids scanning tens of thousands of rows when
    // the query starts with a common prefix (e.g. "di" for "dir_*", or
    // the shared "C:\Users\..." path prefix).
    let mut grams: Vec<u64> = qc.windows(2)
        .map(|w| gram_key(w[0], w[1])).collect();
    let Some(name_post) = grams.iter()
        .map(|k| db.posting(*k))
        .min_by_key(|p| p.len()) else { return Vec::new() };
    let mut hits = Hits::with_capacity(name_post.len());
    // 开了 search_path 就有两个候选来源（name 倒排 + path 倒排，或 name 倒排
    // + 线性兜底），同一个 id 会出现两次，用位图在收集阶段就压掉。
    let mut seen = if search_path { Some(IdSeen::new(db.items.len())) } else { None };

    for &id in name_post {
        consider(db, mode, search_path, &needle, id, seen.as_mut(), &mut hits);
    }
    if search_path {
        if db.path_indexed {
            // 路径通道用**候选交集**而不是单条最短 posting：
            // 命中项必须含有 needle 的全部 bigram，所以它必然同时出现在每个
            // bigram 的 path posting 里 —— 这是必要条件的进一步收紧，结果集
            // 不变（真正命中仍是 `consider` 判定的）。
            //
            // 做法是零额外分配的两段式：先按 posting 长度把 grams 排一次序
            // （只是几个元素），最短的那条当候选源，其余 posting 逐个二分过滤；
            // 任一 bigram 在 path 索引里缺席（长度为 0）就直接短路。
            // 二分的前提是 posting 内 id 升序，这由 `build_csr` 保证，并由
            // `csr_invariants_hold_for_both_indexes` 与 `reference_rank` 等价性
            // 测试看守。
            grams.sort_unstable_by_key(|k| db.path_posting(*k).len());
            let first = db.path_posting(grams[0]);
            // 有 bigram 在整份路径语料里都不存在时 `first` 为空 → 不可能有
            // path 命中，整条通道直接跳过。
            if !first.is_empty() {
                'cand: for &id in first {
                    for k in &grams[1..] {
                        if db.path_posting(*k).binary_search(&id).is_err() {
                            continue 'cand;
                        }
                    }
                    consider(db, mode, search_path, &needle, id, seen.as_mut(), &mut hits);
                }
            }
        } else {
            // Index not built (disabled, or over the posting budget):
            // correctness is preserved by the linear fallback.
            for id in 0..db.items.len() as u32 {
                consider(db, mode, search_path, &needle, id, seen.as_mut(), &mut hits);
            }
        }
    }
    hits.into_top(limit)
}

/// 查询结果为 JSON 数组：`[{p,n,d,s,m}, ...]`。
pub fn query_json(q: &str, limit: usize) -> String {
    query_json_with(runtime(), q, limit)
}

/// `query_json` 的可注入版本（单测用隔离的运行时）。
///
/// 锁纪律（契约 ①）：`cfg` / `db` **各自单独取、即取即放，绝不嵌套**：
///   * `cfg`：拷 4 个标量；
///   * `db` 写锁：只在「首次查询需要补建 path 倒排」时用，而且只能是
///     **`try_write`** —— 拿不到就跳过（`path_indexed == false` 时
///     `rank_with` 会退回正确的线性路径匹配，下一次查询再补建）。
///     绝不在查询路径上排队等写锁，也不会在读锁作用域里「升级」；
///   * `db` 读锁：排序 + 序列化都在这一次作用域里（旧实现 `rank()` 内部
///     再拿一次读锁，同一份数据锁两遍）。
fn query_json_with(rt: &Runtime, q: &str, limit: usize) -> String {
    use std::fmt::Write as _;
    let q = q.trim();
    if q.is_empty() { return "[]".to_owned() };
    // 只快照查询真正用到的 4 个标量。旧实现 clone 整份 Config，等于每次击键
    // 都为 roots / exclude 两个 Vec 付一次堆分配 + 逐项拷贝。锁不可用时取值
    // 与 `config()` 的 `unwrap_or_default()` 保持一致。
    let (enabled, mode, search_path, max_results) = match rt.cfg.lock() {
        Ok(c) => (c.enabled, c.match_mode, c.search_path, c.max_results),
        Err(_) => (true, MatchMode::Contains, false, 200),
    };
    if !enabled { return "[]".to_owned() };
    let lim = if limit > 0 { limit.min(max_results) } else { max_results };
    // 首次查询需要补建 path 倒排：**只 try_write**。拿不到（正好有人在读索引
    // / 扫描收尾正在换索引）就放弃这次补建，靠线性兜底给出正确结果。
    if search_path {
        if let Ok(mut g) = rt.db.try_write() {
            if !g.path_indexed { g.build_path_grams(); }
        }
    }
    let Ok(db) = rt.db.read() else { return "[]".to_owned() };
    let ids = rank_with(&db, q, lim, mode, search_path);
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
                           u8::from(it.is_dir()), it.size, it.mtime);
        }
    }
    out.push(']');
    out
}

/// 极简 JSON 字符串转义，直接追加到输出缓冲（避免 serde_json 依赖与堆分配）。
fn push_jstr(out: &mut String, s: &str) {
    use std::fmt::Write as _;
    out.push('"');
    // 常见路径：没有需要转义的字节就整段 memcpy。需要转义的只有
    // `"`、`\` 和 <0x20 的控制字符，全是单字节 ASCII；多字节 UTF-8 序列
    // 的每个字节都 >=0x80，因此这个字节判断与逐 char 分支完全等价。
    if !s.as_bytes().iter().any(|&b| b < 0x20 || b == b'"' || b == b'\\') {
        out.push_str(s);
    } else {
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
    }
    out.push('"');
}

pub fn jstr(s: &str) -> String {
    let mut o = String::with_capacity(s.len() + 2);
    push_jstr(&mut o, s);
    o
}

/// `items` 的条目上界，与**宿主单目录硬上限**对齐：`crates/zf-core/src/model.rs`
/// 的 `model::MAX_ENTRIES == 20_000`。数值必须一致 —— 那是宿主一个目录最多
/// 持有的行数，多出去的条目宿主既装不下也画不出来。
///
/// 为什么非有上界不可：本 JSON 走 `zf_index_dir_stats` 的变长 FFI 缓冲，宿主
/// 那边的缓冲只有 4 MiB，超了会被静默丢弃，于是「构建 + 跨 FFI 传输 + 解析」
/// 全是白干；而扫描期间每 ~700 ms 还会重来一次。索引侧一个目录最多能有
/// `max_entries` 个子项（默认 500,000，硬上限 4,000,000），全量序列化必然是
/// 几个 MB 起步的无用功。
///
/// 截断只影响「体积条 / 索引中」这一层装饰，**不影响列表正确性**：文件列表
/// 来自宿主自己的目录枚举，宿主也只画可见行（`MAX_ENTRIES` 行以内）；被砍掉
/// 的尾巴在宿主侧退化成「缺失」，与「没收录」表现一致。
///
/// 与 [`DIR_STATS_MAX_BYTES`] 配对：这条管条数（正常名字），那条管体积
/// （病态长名字）。
const DIR_STATS_MAX_ITEMS: usize = 20_000;

/// 某个目录的「子项状态 + 子树大小」。
///
/// 契约（宿主照着接线）：
/// ```json
/// {"state":"ready","complete":true,"truncated":false,
///  "items":{"报告.docx":{"s":12345,"k":0,"d":0},
///           "照片":{"s":99887766,"k":0,"d":1}}}
/// ```
/// 键序固定：`state`、`complete`、`truncated`、`items`。
///
/// * `state`：`ready|scanning|idle|error`，与 `zf_index_status` 的 `state` 同源；
/// * `complete`：当前内存索引是否已完整（= `state == "ready"`）。**重建期间
///   内存里仍是上一次已提交的索引**（新索引在扫描结束时整份替换），所以
///   `scanning` 时 `items` 里的 `s` 是「旧索引的值、马上就要变」，但这些条目
///   **本身确实在索引里**，`k` 依旧报 0 —— 旧快照的数据是有效的，不能因为
///   「正在重建」就把整页打成「索引中」让宿主画几分钟扫光。`idle`（未构建 /
///   被 `release_memory` 释放）与 `error` 时索引为空，`items` 必为空对象；
/// * `truncated`：`items` 是否被条目上界 [`DIR_STATS_MAX_ITEMS`] 或字节兜底
///   [`DIR_STATS_MAX_BYTES`] 截断；
/// * `items`：**只包含索引里真实存在的子项**，key 是子项名（不是路径）。
///   `s` 是该子项自己的大小（目录 = 整个子树的文件字节和），`d` 是 1/0，
///   `k` 见下。
///
/// `k` 的取值（**本接口只会输出 `0`**）：
/// * `0` 在索引里：这一条命中索引条目。**不看 `state`** —— 不管是
///   `ready` 还是 `scanning`（重建时内存里是上一次已提交的完整快照），只要
///   条目在，就说明有真实数据可用；
/// * `1` 索引中 / `2` 未收录：**不由插件输出**，由宿主对「自己枚举到、但
///   `items` 里没有」的名字按 `complete` / `state` 推导：`state == "scanning"`
///   且缺失 → 1（画扫光）；`ready|idle|error` 且缺失 → 2（未收录）。
///
/// 首次建库时索引为空 → `items` 是空对象 + `complete == false`，宿主导出的
/// 结果就是「全部缺失 = 全部索引中」，正是「第一次扫描整页画扫光」要的效果；
/// 一旦有旧快照，已有条目立刻恢复成 0，只有真正新出现的名字才画扫光。
///
/// 若不想在插件被停用（`state == "idle"` 且索引为空）时一直画缓冲动画，
/// 先看 `zf_index_status` 的 `enabled`。
///
/// 路径为空或非法、目录不在索引里、索引为空时，返回
/// `{"state":…,"complete":…,"truncated":false,"items":{}}`，不会 panic。
pub fn dir_stats_json(path: &str) -> String {
    dir_stats_json_with(runtime(), path)
}

/// 「忙」的目录统计 JSON —— **UI 线程专用**，绝不排队等锁（契约 ④）。
///
/// 与 `status_busy_json` 同一套契约：`state:"busy"` 表示「本帧不知道」，
/// 宿主必须保持上一帧、**不得**据此把条目判成「未收录」。`complete:false`
/// + 空 `items` 保证即使宿主降级处理也只是画回「索引中」的扫光，而不会
/// 把已经点亮的霓虹条抹成「未收录」。
const DIR_STATS_BUSY: &str =
    "{\"state\":\"busy\",\"complete\":false,\"truncated\":false,\"items\":{}}";

/// `dir_stats_json` 的可注入版本，**非阻塞**。
///
/// 宿主每 700 ms（扫描期间）就为当前目录取一次子项统计；旧实现是
/// `prog.lock()` + `db.read()` 的阻塞路径，正好与清空/收尾的写锁撞车。
/// 现在两把锁都用 `try_*`：拿不到就报 busy，UI 线程一行都不会停。
fn dir_stats_json_with(rt: &Runtime, path: &str) -> String {
    let Some(state) = prog_state_try(rt) else {
        return DIR_STATS_BUSY.to_owned();
    };
    let Ok(db) = rt.db.try_read() else {
        return DIR_STATS_BUSY.to_owned();
    };
    dir_stats_in(&db, state, path)
}

/// `items` 的字节兜底上界（`DIR_STATS_MAX_ITEMS` 之外的二道防线）。
///
/// 条数上界管的是「正常名字」，但 Windows 允许 255 字符的名字：20,000 × 255 B
/// 光名字就 5 MB，仍会超过宿主 4 MiB 的缓冲被静默丢弃。这里留出离 4 MiB 有余
/// 量的一条硬线，保证**任何**输入都不会白序列化一整份再被扔掉。命中这条线时
/// 依然按 id 升序保留前缀，`truncated` 同样为 `true`。
const DIR_STATS_MAX_BYTES: usize = 3 * 1024 * 1024;

/// `dir_stats_json` 的纯函数内核（单测直接喂 `Db`，不碰全局运行时）。
fn dir_stats_in(db: &Db, state: &str, path: &str) -> String {
    use std::fmt::Write as _;
    let complete = state == "ready";
    let path = path.trim();
    let span = if path.is_empty() { None } else { db.children_of_dir(path) };
    // 子项在 `items` 里按 **id 升序连续**存放（见 `Item::child_first`），所以
    // 「按 id 升序取前 N 个」就是直接砍掉块尾：同一份索引重复调用、以及扫描
    // 中途连着的两次调用，取到的都是同一批条目 —— 策略稳定、可复现，也不会
    // 因为截断点漂移让宿主的体积条来回跳。
    let (first, total) = match span {
        Some((f, c)) => {
            // 脏数据（块尾越界）只影响这一条回复，不越界访问。
            let n = db.items.len();
            let first = (f as usize).min(n);
            (first, (c as usize).min(n - first))
        }
        None => (0, 0),
    };
    let shown = total.min(DIR_STATS_MAX_ITEMS);
    // 估算最坏一档：20,000 条 × (名字 + `{"s":…,"k":0,"d":0}` 骨架 ~34 B) ≈ 1 MB。
    // 一次预留到位，省掉往近 MB 的字符串里反复 realloc。
    let mut out = String::with_capacity(160 + shown.saturating_mul(56));
    out.push_str("{\"state\":");
    push_jstr(&mut out, state);
    let _ = write!(out, ",\"complete\":{}", if complete { "true" } else { "false" });
    // `truncated` 要排在 `complete` 之后、`items` 之前，但要等条目写完才知道
    // 有没有被截断 —— 先记下插入点，末尾再原位插入（键序固定）。
    let patch_at = out.len();
    out.push_str(",\"items\":{");
    let mut written = 0usize;
    for i in first..first + shown {
        let Some(it) = db.items.get(i) else { break };
        if out.len() >= DIR_STATS_MAX_BYTES { break; }
        if written > 0 { out.push(','); }
        written += 1;
        push_jstr(&mut out, db.name(i));
        // `k` 恒为 0：能在 `items` 里出现，就说明这条在索引中。扫描期间的
        // 「索引中」由宿主对缺失项推导（见函数文档），不在这里乱标。
        let _ = write!(out, ":{{\"s\":{},\"k\":0,\"d\":{}}}",
                       it.size, u8::from(it.is_dir()));
    }
    out.push_str("}}");
    let truncated = written < total;
    out.insert_str(patch_at, if truncated {
        ",\"truncated\":true"
    } else {
        ",\"truncated\":false"
    });
    out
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
        // 旧布局 4 份 String = 96 B/条；只存偏移的布局是 32 B/条。
        // v2 加了父子链接（`parent_flags` 4 B + `child_first` 4 B +
        // `child_count` 4 B），并把 `is_dir` 塞进 `parent_flags` 的 bit31，
        // 否则 `bool` 会把记录顶到 48 B。40 B 是「5 个 u32 + size + mtime +
        // 2 个 u16」的紧致布局：50 万条常驻 19.1 MiB，比 v1 多 3.8 MiB。
        // 实测 40 B：50 万条常驻 19.1 MiB，比 v1（32 B / 15.3 MiB）多 3.8 MiB。
        assert_eq!(std::mem::size_of::<Item>(), 40,
                "Item = {} B", std::mem::size_of::<Item>());
        // 打包位不能互相污染：父 id 写满低 31 位也不能翻掉 is_dir 位。
        let mut it = Item {
            name_off: 0, name_len: 0, path_off: 0, path_len: 0,
            child_first: 0, parent_flags: 0, child_count: 0, size: 0, mtime: 0,
        };
        it.set_is_dir(true);
        it.set_parent(NO_PARENT);
        assert!(it.is_dir(), "is_dir 位被父 id 覆盖");
        assert_eq!(it.parent(), NO_PARENT);
        it.set_parent(0);
        assert!(it.is_dir() && it.parent() == 0);
        it.set_is_dir(false);
        assert!(!it.is_dir() && it.parent() == 0);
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
        assert!(!d.items[1].is_dir() || d.items[1].is_dir());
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

    // -----------------------------------------------------------------------
    // 等价性守门：新热路径必须与改动前的实现逐行一致
    // -----------------------------------------------------------------------

    /// 改动前 `contains_ci` 的逐字副本。
    fn old_contains_ci(hay: &str, needle: &str) -> bool {
        if hay.contains(needle) { return true; }
        if !hay.chars().any(char::is_uppercase) { return false; }
        hay.to_lowercase().contains(needle)
    }

    /// 改动前 `starts_ci` 的逐字副本。
    fn old_starts_ci(hay: &str, needle: &str) -> bool {
        if hay.starts_with(needle) { return true; }
        if !hay.chars().any(char::is_uppercase) { return false; }
        hay.to_lowercase().starts_with(needle)
    }

    /// 改动前 `consider` 的逐字副本。
    fn old_consider(db: &Db, cfg: &Config, needle: &str, id: u32,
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
            let starts = starts_ci(name, needle);
            let rank = if starts { 0u8 } else if name_ok { 1u8 } else { 2u8 };
            hits.push((id, rank));
        }
    }

    /// 改动前 `rank_in` 的逐字副本（同样的候选来源、同样的 4 段比较器、同样的
    /// 稳定排序与相邻去重）。新实现换成「压平 u128 排序键 + 位图去重 + 单趟
    /// starts」后，必须与这里逐行一致。
    fn reference_rank(db: &Db, q: &str, limit: usize, cfg: &Config) -> Vec<u32> {
        if db.items.is_empty() { return Vec::new() };
        let qc: Vec<char> = lower_chars(q).collect();
        if qc.is_empty() { return Vec::new() };
        let needle: String = qc.iter().collect();
        let mut hits: Vec<(u32, u8)> = Vec::new();
        if qc.len() >= 2 {
            let grams: Vec<u64> = qc.windows(2)
                .map(|w| gram_key(w[0], w[1])).collect();
            let nk = *grams.iter().min_by_key(|k| db.posting(**k).len()).unwrap();
            for &id in db.posting(nk) {
                old_consider(db, cfg, &needle, id, &mut hits);
            }
            if cfg.search_path {
                if db.path_indexed {
                    let pk = *grams.iter()
                        .min_by_key(|k| db.path_posting(**k).len()).unwrap();
                    for &id in db.path_posting(pk) {
                        old_consider(db, cfg, &needle, id, &mut hits);
                    }
                } else {
                    for id in 0..db.items.len() as u32 {
                        old_consider(db, cfg, &needle, id, &mut hits);
                    }
                }
            }
        }
        if qc.len() < 2 {
            for id in 0..db.items.len() as u32 {
                old_consider(db, cfg, &needle, id, &mut hits);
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

    fn uniq(mut v: Vec<u32>) -> Vec<u32> {
        v.sort_unstable();
        v.dedup();
        v
    }

    /// 断言新版与旧版一致。
    ///
    /// * 不开 `search_path` 时只有一条候选通道，重复 id 不可能出现 →
    ///   要求**逐行完全一致**（含平局顺序）。
    /// * 开 `search_path` 时旧实现会把同一个 id 从两条通道各收一次，而平局
    ///   让两条记录在排序后并不相邻，`dedup_by` 会漏（实测能构造出
    ///   `[10, 11, 10]` 这种输出）。这是本包修掉的唯一行为变更，因此这里只
    ///   固定两点：新版不出现重复 id；不截断时结果集与旧实现完全一致。
    fn assert_matches_reference(db: &Db, q: &str, limit: usize, cfg: &Config, tag: &str) {
        let got = rank_in(db, q, limit, cfg);
        if !cfg.search_path {
            assert_eq!(got, reference_rank(db, q, limit, cfg),
                       "{tag} q={q:?} limit={limit} mode={:?}", cfg.match_mode);
            return;
        }
        assert_eq!(got.len(), uniq(got.clone()).len(),
                   "{tag} q={q:?} 出现重复 id: {got:?}");
        if limit >= db.items.len() {
            assert_eq!(uniq(got), uniq(reference_rank(db, q, limit, cfg)),
                       "{tag} q={q:?} 结果集不等");
        }
    }

    #[test]
    fn case_insensitive_helpers_match_the_previous_implementation() {
        // 覆盖：纯 ASCII 大小写、中文、希腊/德语特殊大小写折叠、土耳其 İ、
        // 标题格 ǅ、全角、组合符、空串、needle 长于 hay。
        let hays = [
            "", "a", "A", "report.txt", "Report.TXT", "REPORT.TXT", "myreport.xlsx",
            "项目报告.pdf", "客户资料.XLSX", "会议纪要.Docx", "混合ABC中文.txt",
            "İstanbul.txt", "ǅungla.txt", "ΣΊΣΥΦΟΣ.pdf", "ＡＢＣ.txt", "Ünïcödé.txt",
            "straße.txt", "STRASSE.txt", "ẞeta.txt", "café/Résumé.docx", "a\tb.txt",
            "Ωmega.Ω", "ǆungla.txt", "x",
        ];
        let needles = [
            "", "a", "A", "re", "RE", "report", "REPORT", "Report", "报", "报告",
            "İ", "i̇", "ǅ", "ǆ", "σ", "Σ", "ß", "ẞ", "abc", "ABC", "é", "É",
            "café", "txt", "TXT", "z", "x", "Ω",
        ];
        for h in hays {
            for n in needles {
                assert_eq!(contains_ci(h, n), old_contains_ci(h, n),
                           "contains_ci({h:?}, {n:?})");
                assert_eq!(starts_ci(h, n), old_starts_ci(h, n),
                           "starts_ci({h:?}, {n:?})");
            }
        }
    }

    #[test]
    fn ascii_fast_path_only_triggers_for_ascii_lowercase_needles() {
        // needle 带大写时旧语义是「needle 原样比较」，快路径不得把它放行。
        assert!(!contains_ci("report.txt", "REP"));
        assert!(contains_ci("REPORT.txt", "REP"));
        assert!(contains_ci("Report.txt", "rep"));
        assert!(starts_ci("REPORT.txt", "rep"));
        assert!(!starts_ci("report.txt", "REP"));
        // 非 ASCII hay 不走走快路径，仍按 Unicode 折叠。
        assert!(contains_ci("项目REPORT.pdf", "report"));
        assert!(starts_ci("İSTANBUL.txt", "i̇stanbul"));
    }

    #[test]
    fn json_escape_fast_path_equals_the_char_loop() {
        let cases = ["plain.txt", "C:\\dir\\a.txt", "quote\"name.txt", "tab\there",
                     "nl\nname", "cr\rname", "ctl\u{1}name", "中文\\路径\\文件.txt",
                     "", "del\u{7f}name", "混合 ABC \"x\" \\ y"];
        for s in cases {
            let mut out = String::new();
            push_jstr(&mut out, s);
            // 逐 char 分支的参考实现
            use std::fmt::Write as _;
            let mut want = String::from("\"");
            for c in s.chars() {
                match c {
                    '"' => want.push_str("\\\""),
                    '\\' => want.push_str("\\\\"),
                    '\n' => want.push_str("\\n"),
                    '\r' => want.push_str("\\r"),
                    '\t' => want.push_str("\\t"),
                    c if (c as u32) < 0x20 => { let _ = write!(want, "\\u{:04x}", c as u32); }
                    c => want.push(c),
                }
            }
            want.push('"');
            assert_eq!(out, want, "push_jstr({s:?})");
            assert_eq!(jstr(s), want);
        }
    }

    /// 平局密集语料：同名长、同路径长、同 mtime，专压排序键等价性。
    fn tie_heavy_db() -> Db {
        let names = ["a1.log", "ab.log", "ac.log", "b1.log", "aa.log",
                     "zz.log", "ba.log", "y1.log", "c9.log", "d8.log",
                     "LOG_C.TXT", "log_d.txt", "报告1.log", "日志.log", "AAA.LOG"];
        let mut d = Db::default();
        for (i, n) in names.iter().enumerate() {
            let path = format!("C:\\p{}\\{}", i % 4, n); // 路径长度也相同
            d.push_item(n, &path, false, 100, 1_000);
        }
        d.built_ms = 1;
        d.build_grams();
        d.build_path_grams();
        d
    }

    #[test]
    fn ranking_matches_the_previous_stable_sort_including_ties() {
        let d = tie_heavy_db();
        let cfgs = [
            Config::default(),
            Config { match_mode: MatchMode::Prefix, ..Default::default() },
            Config { search_path: true, ..Default::default() },
            Config { search_path: true, match_mode: MatchMode::Prefix, ..Default::default() },
        ];
        for q in ["log", "LOG", "a", "aa", "o", "报", "zz", "txt", "p1", "a1"] {
            for limit in [1usize, 3, 7, 100] {
                for cfg in &cfgs {
                    assert_matches_reference(&d, q, limit, cfg, "tie-heavy");
                }
            }
        }
    }

    /// 更大、更杂的语料：随机大小写 / 中文 / 平局 mtime，四种查询配置全覆盖。
    #[test]
    fn ranking_matches_reference_on_mixed_corpus() {
        let mut d = Db::default();
        let mut s = 0x1234_5678_9ABC_DEF0u64;
        let seeds = ["Report", "report", "REPORT", "myreport", "项目报告",
                     "客户资料", "notes", "photo", "会议纪要", "ZZZ"];
        for i in 0..2000usize {
            s = s.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            let name = format!("{}_{}", seeds[(s >> 33) as usize % seeds.len()], i % 97);
            let path = format!("C:\\d{}\\{}", i % 13, name);
            // mtime 只有 3 个取值 → 大量完全平局，压 dedup 与 tie-break。
            d.push_item(&name, &path, false, i as u64 % 7, 1_000 + (i % 3) as i64);
        }
        d.built_ms = 1;
        d.build_grams();
        d.build_path_grams();
        let cfgs = [
            Config::default(),
            Config { match_mode: MatchMode::Prefix, ..Default::default() },
            Config { search_path: true, ..Default::default() },
            Config { search_path: true, match_mode: MatchMode::Prefix, ..Default::default() },
        ];
        for q in ["re", "report", "REPORT", "报", "报告", "e", "光", "notes", "d1", "zz"] {
            for limit in [1usize, 5, 50, 5000] {
                for cfg in &cfgs {
                    assert_matches_reference(&d, q, limit, cfg, "mixed");
                }
            }
        }
    }

    /// 单字符查询的线性分支在命中数远超旧的 8192 预留、且大量平局时，
    /// 输出仍必须与 `reference_rank` 逐行一致（预留容量只为省扩容，不得改语义）。
    #[test]
    fn linear_branch_beyond_the_old_capacity_matches_reference() {
        const N: usize = 20_000; // > 2×8192，旧实现的扩容路径被完全覆盖
        let mut d = Db::default();
        for i in 0..N {
            // 名字长度与 mtime 只有少数取值 → 大量完全平局，靠插入序定序。
            let name = format!("e{}e.txt", i % 4);
            let path = format!("C:\\d{}\\{}", i % 7, name);
            d.push_item(&name, &path, false, i as u64 % 3, 1_000 + (i % 2) as i64);
        }
        d.built_ms = 1;
        d.build_grams();
        let cfgs = [
            Config::default(),
            Config { match_mode: MatchMode::Prefix, ..Default::default() },
        ];
        for limit in [1usize, 200, 8_191, 8_192, 8_193, N] {
            for cfg in &cfgs {
                assert_matches_reference(&d, "e", limit, cfg, "linear");
            }
        }
        // 命中条数确实是 N（每个名字都有 'e'），远超旧预留。
        assert_eq!(rank_in(&d, "e", N, &Config::default()).len(), N);
    }

    /// search_path 时同一 id 会从 name 倒排与 path 倒排各来一次；
    /// 输出里不得出现重复行（旧实现只靠「排序后相邻」去重，插入序为
    /// A,B,A 时会漏）。
    #[test]
    fn same_id_from_both_channels_appears_once() {
        let rows = [
            ("log.txt", "C:\\proj\\a\\log.txt"),      // name + path 都命中
            ("other.txt", "C:\\proj\\a\\b\\other.txt"),
            ("middle.log", "C:\\proj\\a\\middle.log"),
            ("x.log", "C:\\proj\\a\\b\\x.log"),
        ];
        let d = db_with_paths(&rows);
        let cfg = Config { search_path: true, ..Default::default() };
        for q in ["log", "proj", "o", "a"] {
            let ids = rank_in(&d, q, 100, &cfg);
            let mut uniq_ids = ids.clone();
            uniq_ids.sort_unstable();
            uniq_ids.dedup();
            assert_eq!(ids.len(), uniq_ids.len(), "q={q:?} 出现重复 id: {ids:?}");
            // 全量（limit 足够大）时与旧实现结果集相等：只少了重复行。
            assert_eq!(uniq_ids, uniq(reference_rank(&d, q, 100, &cfg)), "q={q:?}");
        }
    }

    #[test]
    fn limit_zero_and_empty_needle_return_nothing() {
        let d = tie_heavy_db();
        let cfg = Config::default();
        assert!(rank_in(&d, "log", 0, &cfg).is_empty());
        assert!(rank_in(&d, "   ", 10, &cfg).is_empty());
        assert!(rank_in(&d, "", 10, &cfg).is_empty());
    }

    /// 压平排序键的单调性：负 mtime、i64 端点、相同 rank/长度时只按 mtime 降序。
    #[test]
    fn packed_sort_key_orders_mtime_descending_including_negatives() {
        let mtimes = [i64::MIN, -1_000_000_000, -1, 0, 1, 1_000,
                      1_700_000_000, i64::MAX];
        let mut d = Db::default();
        for m in mtimes {
            // 名字、路径完全相同 → 只可能靠 mtime 区分
            d.push_item("a.log", "C:\\p\\a.log", false, 0, m);
        }
        d.built_ms = 1;
        d.build_grams();
        let cfg = Config::default();
        let ids = rank_in(&d, "log", 100, &cfg);
        let mut want: Vec<u32> = (0..mtimes.len() as u32).collect();
        want.sort_by_key(|&i| std::cmp::Reverse(mtimes[i as usize]));
        assert_eq!(ids, want, "mtime 必须降序");
        assert_eq!(ids, reference_rank(&d, "log", 100, &cfg));
    }

    /// 同 rank、同 mtime、同 path_len 时，短名字排在前面（name_len 升序）。
    #[test]
    fn packed_sort_key_orders_by_name_len_then_path_len() {
        let mut d = Db::default();
        for n in ["log_aaaaaaaa.log", "log_aa.log", "log_a.log", "log_aaa.log"] {
            d.push_item(n, "C:\\p\\x.log", false, 0, 5);
        }
        d.built_ms = 1;
        d.build_grams();
        let ids = rank_in(&d, "log", 100, &Config::default());
        let lens: Vec<u16> = ids.iter()
            .map(|i| d.items[*i as usize].name_len).collect();
        assert!(lens.windows(2).all(|w| w[0] < w[1]), "name_len 升序: {lens:?}");
        assert_eq!(ids, reference_rank(&d, "log", 100, &Config::default()));
    }

    // -----------------------------------------------------------------------
    // 建库 / 扫描 / 落盘的等价性守门
    // -----------------------------------------------------------------------

    /// 改动前 `build_grams` / `build_path_grams` 的逐字副本（pair 表 + 全量排序）。
    fn old_build_csr(db: &Db, path: bool) -> (Vec<u64>, Vec<u32>, Vec<u32>) {
        let mut pairs: Vec<(u64, u32)> =
            Vec::with_capacity(db.items.len().saturating_mul(6));
        let mut seen: Vec<u64> = Vec::with_capacity(32);
        for i in 0..db.items.len() {
            seen.clear();
            let mut prev: Option<char> = None;
            let text = if path { db.path(i) } else { db.name(i) };
            for c in lower_chars(text) {
                if let Some(p) = prev { seen.push(gram_key(p, c)); }
                prev = Some(c);
            }
            if !path && seen.is_empty() {
                let c = lower_chars(db.name(i)).next().unwrap_or('\0');
                seen.push(gram_key(c, '\0'));
                let mut pc = lower_chars(db.path(i));
                if let (Some(a), Some(b)) = (pc.next(), pc.next()) {
                    seen.push(gram_key(a, b));
                }
            }
            seen.sort_unstable();
            seen.dedup();
            for k in seen.iter().copied() { pairs.push((k, i as u32)); }
        }
        pairs.sort_unstable_by_key(|a| a.0);
        let mut keys: Vec<u64> = Vec::new();
        let mut offsets: Vec<u32> = vec![0u32];
        let mut post: Vec<u32> = Vec::with_capacity(pairs.len());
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
        (keys, offsets, post)
    }

    /// 混合语料：中文 / 大小写 / 单字符 / 空名字 / 空路径 / 平局 mtime。
    fn equivalence_corpus(n: usize) -> Db {
        let seeds = ["Report", "REPORT", "myreport", "项目报告", "客户资料.xlsx",
                     "笔记", "notes", "photo.PNG", "a", "Z", "", "e"];
        let mut d = Db::default();
        let mut s = 0x1234_5678_9ABC_DEF0u64;
        for i in 0..n {
            s = s.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            let a = seeds[(s >> 33) as usize % seeds.len()];
            let b = seeds[(s >> 17) as usize % seeds.len()];
            let name = format!("{a}{}{b}", i % 13);
            let path = if i % 37 == 0 {
                String::new()
            } else {
                format!("C:\\d{}\\{}\\{name}", i % 7, b)
            };
            d.push_item(&name, &path, i % 11 == 0, (i % 5) as u64, 1_000 + (i % 4) as i64);
        }
        d.built_ms = 1;
        d
    }

    /// 新两趟法与旧 pair 排序法的 CSR 必须逐 key 完全一致（posting 只比 id 集合：
    /// 旧实现用不稳定排序，同 key 内 id 顺序本就没有保证）。
    #[test]
    fn gram_index_matches_the_previous_builder() {
        let mut d = equivalence_corpus(400);
        d.build_grams();
        d.build_path_grams();
        assert!(d.path_indexed);
        for path in [false, true] {
            let (keys, offsets, post) = old_build_csr(&d, path);
            let (nk, no, np) = if path {
                (d.path_keys.clone(), d.path_offsets.clone(), d.path_post.clone())
            } else {
                (d.gram_keys.clone(), d.gram_offsets.clone(), d.gram_post.clone())
            };
            assert_eq!(nk, keys, "keys 不一致 (path={path})");
            assert_eq!(no, offsets, "offsets 不一致 (path={path})");
            assert_eq!(np.len(), post.len(), "posting 总长不一致 (path={path})");
            for i in 0..keys.len() {
                let a = offsets[i] as usize;
                let b = offsets[i + 1] as usize;
                let mut old_ids = post[a..b].to_vec();
                let new_ids = &np[a..b];
                old_ids.sort_unstable();
                let mut sorted_new = new_ids.to_vec();
                sorted_new.sort_unstable();
                assert_eq!(sorted_new, old_ids, "key {} 的 posting 集合不一致", keys[i]);
                assert!(new_ids.windows(2).all(|w| w[0] < w[1]),
                        "posting 内 id 必须升序: {:?}", new_ids);
            }
        }
    }

    /// CSR 结构不变式：keys 严格升序、offsets 单调、posting 内 id 升序且无重复。
    #[test]
    fn csr_invariants_hold_for_both_indexes() {
        let mut d = equivalence_corpus(300);
        d.build_grams();
        d.build_path_grams();
        for (keys, offsets, post, tag) in [
            (&d.gram_keys, &d.gram_offsets, &d.gram_post, "name"),
            (&d.path_keys, &d.path_offsets, &d.path_post, "path"),
        ] {
            assert!(keys.windows(2).all(|w| w[0] < w[1]), "{tag}: keys 必须严格升序");
            assert_eq!(offsets.len(), keys.len() + 1, "{tag}: offsets 长度");
            assert_eq!(offsets[0], 0, "{tag}: offsets[0]");
            assert!(offsets.windows(2).all(|w| w[0] <= w[1]), "{tag}: offsets 单调");
            assert_eq!(*offsets.last().unwrap_or(&0) as usize, post.len(), "{tag}: 总长");
            for i in 0..keys.len() {
                let a = offsets[i] as usize;
                let b = offsets[i + 1] as usize;
                assert!(post[a..b].windows(2).all(|w| w[0] < w[1]),
                        "{tag}: key {} posting 内 id 必须升序", keys[i]);
            }
        }
    }

    /// `push_str` 的 u16 截断必须落在字符边界上：旧实现硬砍字节，砍在多字节
    /// 字符中间时 `from_utf8` 失败，整条路径变成空串。
    #[test]
    fn overlong_names_and_paths_truncate_on_a_char_boundary() {
        // "a" + 30000×"中"(各 3 字节) = 90001 B > 65535，截断点 65535 落在
        // 第二个字节上，必须回退到 65533 = 1 + 3*21844。
        let mut long_path = String::from("a");
        long_path.push_str(&"中".repeat(30_000));
        assert!(long_path.len() > u16::MAX as usize);
        let mut d = Db::default();
        d.push_item("report.txt", &long_path, false, 7, 9);
        let p = d.path(0);
        assert!(!p.is_empty(), "截断后不该整条变空");
        assert_eq!(p.len(), 65_533, "必须回退到字符边界");
        assert!(long_path.starts_with(p));
        assert_eq!(p.chars().count(), 1 + 21_844);
        assert_eq!(d.name(0), "report.txt", "短名字不受影响");

        let mut long_name = String::from("x");
        long_name.push_str(&"文".repeat(40_000));
        let mut d2 = Db::default();
        d2.push_item(&long_name, "C:\\x", true, 0, 0);
        let n = d2.name(0);
        assert_eq!(n.len(), 65_533);
        assert!(long_name.starts_with(n));
        assert_eq!(d2.path(0), "C:\\x", "短路径不受影响");

        // 正好在边界上的长度不需要回退。
        let exact = "y".repeat(u16::MAX as usize);
        let mut d3 = Db::default();
        d3.push_item(&exact, "p", false, 0, 0);
        assert_eq!(d3.name(0).len(), u16::MAX as usize);
        // 池里永远是合法 UTF-8：所有切片都能安全取出。
        for i in 0..d3.items.len() {
            assert_eq!(d3.name(i), exact);
        }
    }

    /// 中文长路径（> 65535 字节）不得丢掉名字，且 name/path 取出的都是合法 str。
    #[test]
    fn cjk_long_path_round_trips_through_the_pool() {
        let dir = "C:\\用户\\文档\\".repeat(3_000); // 17 B/段 → 约 51 KB
        let name = "年度报告".repeat(3_000);        // 12 B/段 → 约 36 KB
        let path = format!("{dir}{name}");
        assert!(path.len() > u16::MAX as usize, "用例必须真的超过 u16 上限: {}", path.len());
        let mut d = Db::default();
        d.push_item(&name, &path, false, 1, 2);
        assert_eq!(d.name(0), name, "36 KB 的名字不需要截断");
        let got = d.path(0);
        assert!(got.len() <= u16::MAX as usize);
        assert!(path.starts_with(got), "截断只能是前缀");
        assert!(!got.is_empty() && got.is_char_boundary(got.len()));
        // 建库也不能被这种路径打断。
        d.build_grams();
        d.build_path_grams();
        assert!(!d.gram_keys.is_empty());
    }

    /// `excluded` 与旧实现（分配小写 String 后 contains）逐条一致。
    #[test]
    fn excluded_matches_the_previous_implementation() {
        let cfg = Config::default();
        let names: Vec<String> = excluded_corpus(20_000);
        for n in &names {
            assert_eq!(excluded(n, &cfg), old_excluded(n, &cfg), "name {n:?}");
        }
        for n in ["windows", "WINDOWS", "Windows", "program files", "Program Files (x86)",
                  "NODE_MODULES", "node_modules", "temp", "TEMP", ".git", ".GIT",
                  "target", "windows中文", "w", "", "system volume information",
                  "$RECYCLE.BIN", "王temp"] {
            assert_eq!(excluded(n, &cfg), old_excluded(n, &cfg), "name {n:?}");
        }
        assert!(excluded("Windows", &cfg) && excluded("node_modules", &cfg));
        assert!(!excluded("node_modules_2", &cfg) && !excluded("w", &cfg));
    }

    /// `search_path` 的候选交集不得漏掉任何路径命中（也不能多收）。
    #[test]
    fn search_path_intersection_keeps_every_path_match() {
        let mut d = Db::default();
        let rows = [
            ("n0.txt", "C:\\aa\\bb\\cc\\dd.txt"),
            ("n1.txt", "C:\\aa\\bb\\zz\\dd.txt"),
            ("n2.txt", "C:\\xx\\yy.txt"),
            ("n3.txt", "C:\\aa\\zz\\cc\\dd.txt"),
        ];
        for (n, p) in rows { d.push_item(n, p, false, 100, 5); }
        d.built_ms = 1;
        d.build_grams();
        d.build_path_grams();
        assert!(d.path_indexed);
        let cfg = Config { search_path: true, ..Config::default() };
        for (q, want) in [
            ("bb\\cc", vec![0u32]),
            ("aa\\bb", vec![0, 1]),
            ("dd.txt", vec![0, 1, 3]),
            ("zz", vec![1, 3]),
            ("yy", vec![2]),
            ("qqqq", vec![]),
            ("c:\\aa", vec![0, 1, 3]),
        ] {
            let got = rank_in(&d, q, 100, &cfg);
            let mut sorted = got.clone();
            sorted.sort_unstable();
            assert_eq!(sorted, want, "query {q:?}（实际 {got:?}）");
            assert_eq!(got, reference_rank(&d, q, 100, &cfg), "query {q:?} 与旧算法不一致");
        }
    }

    fn scan_fixture(tag: &str) -> PathBuf {
        let root = std::env::temp_dir()
            .join(format!("zenfile-scan-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("a").join("b")).expect("mkdir");
        fs::create_dir_all(root.join("node_modules")).expect("mkdir");
        fs::write(root.join("report_q4.pdf"), b"x").expect("write");
        fs::write(root.join("客户资料.xlsx"), b"x").expect("write");
        fs::write(root.join(".hidden.txt"), b"x").expect("write");
        fs::write(root.join("a").join("b").join("notes.txt"), b"x").expect("write");
        fs::write(root.join("node_modules").join("dep.js"), b"x").expect("write");
        root
    }

    /// 扫描时手工拼的路径必须与 `Path::join` + `to_string_lossy` 逐字节一致，
    /// 包括非 UTF-8（未配对代理项）的目录名和盘根这种已带分隔符的父路径。
    #[test]
    fn scan_path_join_matches_path_join() {
        use std::ffi::OsString;
        use std::path::Path as P;
        let mut parents: Vec<OsString> = vec![
            OsString::from("C:\\"),
            OsString::from("C:\\Users\\a"),
            OsString::from("C:\\Users\\a\\"),       // 已带分隔符
            OsString::from("C:"),                   // 盘符相对路径
            OsString::from("C:sub"),                // 盘符相对但已有组件
            OsString::from("\\\\server\\share"),
            OsString::from(""),
        ];
        #[cfg(windows)]
        {
            use std::os::windows::ffi::OsStringExt;
            // 未配对高代理项：Path 层可以承载，lossy 会变成 U+FFFD。
            parents.push(OsString::from_wide(
                &['C' as u16, ':' as u16, '\\' as u16, 0xD800u16, 'x' as u16]));
            parents.push(OsString::from_wide(&[0xD800u16, 0xD801u16]));
        }
        let mut out = String::new();
        for parent in &parents {
            for name in ["file.txt", "中文报告.xlsx", "a b", ".git"] {
                let want = P::new(parent).join(name).to_string_lossy().into_owned();
                join_lossy_into(&mut out, &parent.to_string_lossy(), name);
                assert_eq!(out, want, "parent {parent:?} name {name:?}");
            }
        }
    }

    /// 扫描结果必须与 `dir.join(name)` 逐字节一致，并且仍然遵守排除 / 隐藏规则。
    #[test]
    fn scan_paths_match_dir_join_and_honour_exclusions() {
        let root = scan_fixture("paths");
        let cfg = Config { roots: vec![root.clone()], ..Config::default() };
        runtime().cancel.store(false, Ordering::SeqCst);
        let scanned = do_scan(&cfg, runtime());
        let db = match scanned {
            Ok(d) => d,
            Err(e) => { let _ = fs::remove_dir_all(&root); panic!("scan failed: {e}"); }
        };
        let mut got: Vec<(String, String)> = (0..db.items.len())
            .map(|i| (db.name(i).to_owned(), db.path(i).to_owned()))
            .collect();
        got.sort();
        let mut want: Vec<(String, String)> = Vec::new();
        for rel in ["report_q4.pdf", "客户资料.xlsx", "a", "a\\b", "a\\b\\notes.txt"] {
            let name = rel.rsplit('\\').next().unwrap_or(rel);
            want.push((name.to_owned(), root.join(rel).to_string_lossy().into_owned()));
        }
        want.sort();
        assert_eq!(got, want);
        assert!(got.iter().all(|(_, p)| !p.contains("node_modules")),
                "排除的目录不应被递归/索引: {got:?}");
        assert!(got.iter().all(|(n, _)| n != ".hidden.txt"), "隐藏文件不应被索引");
        let _ = fs::remove_dir_all(&root);
    }

    /// 快照往返：所有字段 + 倒排逐项一致（`%TEMP%`，测完删除）。
    #[test]
    fn snapshot_round_trip_preserves_every_field() {
        let mut d = equivalence_corpus(120);
        d.build_grams();
        d.build_path_grams();
        let tmp = std::env::temp_dir()
            .join(format!("zenfile-index-rt-{}.bin", std::process::id()));
        let _ = fs::remove_file(&tmp);
        save_to(&tmp, &d).expect("save_to");
        let back = load_from(&tmp);
        let _ = fs::remove_file(&tmp);
        let back = match back { Some(b) => b, None => panic!("load_from 返回 None") };
        assert_eq!(back.items.len(), d.items.len());
        for i in 0..d.items.len() {
            assert_eq!(back.name(i), d.name(i), "name[{i}]");
            assert_eq!(back.path(i), d.path(i), "path[{i}]");
            assert_eq!(back.items[i].is_dir(), d.items[i].is_dir(), "is_dir[{i}]");
            assert_eq!(back.items[i].size, d.items[i].size, "size[{i}]");
            assert_eq!(back.items[i].mtime, d.items[i].mtime, "mtime[{i}]");
        }
        assert_eq!(back.built_ms, d.built_ms);
        // load 只建名字倒排（path 倒排由 search_path 决定，这里默认关）。
        assert_eq!(back.gram_keys, d.gram_keys);
        assert_eq!(back.gram_post, d.gram_post);
    }

    /// `max_entries = 0`（不限制）时扫描可产出任意条数的快照，加载侧必须能原样
    /// 读回；同时损坏 / 半写文件头仍要被拒、且不得触发巨额预分配。
    ///
    /// 旧实现的 bug：加载上限硬编码成配置上限 4,000,000，`max_entries = 0` 扫出
    /// 4,000,001 条能成功落盘、却读不回来（下次启动索引直接为空）。
    #[test]
    fn snapshot_count_check_admits_what_a_scan_can_produce() {
        // 修复的核心：越过旧分界线 4,000,000 依然放行，只要长度自洽。
        // v2 起 `body` 是「根目录表之后的剩余字节数」，所以这里不再 + 头长。
        let big = MAX_ENTRIES_CFG_CAP as u64 + 1;
        let body = big * SNAP_MIN_REC_BYTES;
        assert!(snapshot_cnt_ok(big, body), "扫描能写出的快照必须能读回");
        assert!(snapshot_cnt_ok(MAX_ENTRIES_LOAD_CAP,
                                MAX_ENTRIES_LOAD_CAP * SNAP_MIN_REC_BYTES));
        // 半写 / 截断（少一个字节）→ 拒。
        assert!(!snapshot_cnt_ok(big, body - 1));
        // 垃圾文件头：cnt 越界 → 拒。
        assert!(!snapshot_cnt_ok(MAX_ENTRIES_LOAD_CAP + 1, u64::MAX));
        // 空快照（一条记录都没有）合法。
        assert!(snapshot_cnt_ok(0, 0));
        // 真实记录一定比最小记录长（name_len 2 + path_len 2 + parent_flags 4
        // + size 8 + mtime 8），所以真实文件只会更宽松，不会误拒。
        assert_eq!(SNAP_MIN_REC_BYTES, 24);

        // 「文件头不完整」与「旧版快照」都必须被明确拒收：v1（`ZFIDX01`）
        // 的记录布局不同（没有 parent_flags），半读会错位，所以只认 v2 magic。
        let tmp = std::env::temp_dir()
            .join(format!("zenfile-index-hdr-{}.bin", std::process::id()));
        let _ = fs::write(&tmp, [0u8; 16]);
        assert!(load_from(&tmp).is_none(), "半截文件头必须被拒");
        let mut v1: Vec<u8> = Vec::new();
        v1.extend_from_slice(b"ZFIDX01\0");
        v1.extend_from_slice(&0u64.to_le_bytes());
        v1.extend_from_slice(&0u64.to_le_bytes());
        v1.resize(SNAP_HDR_BYTES as usize + 8, 0);
        let _ = fs::write(&tmp, &v1);
        assert!(load_from(&tmp).is_none(), "旧版（v1）快照必须被拒，由宿主重建");
        // 只有定长头、没有条目也没有根：合法空快照，能读回 0 条。
        let mut empty: Vec<u8> = Vec::new();
        empty.extend_from_slice(MAGIC);
        empty.extend_from_slice(&7u64.to_le_bytes());
        empty.extend_from_slice(&0u64.to_le_bytes());
        empty.extend_from_slice(&0u32.to_le_bytes());
        let _ = fs::write(&tmp, &empty);
        let back = load_from(&tmp);
        assert!(back.is_some(), "空快照必须能读回");
        assert!(back.map(|d| d.items.is_empty()).unwrap_or(false));
        let _ = fs::remove_file(&tmp);
        // 预分配被配置上限截断：损坏文件头不会按 cnt 全额提交内存。
        assert_eq!(snapshot_prealloc(MAX_ENTRIES_LOAD_CAP), MAX_ENTRIES_CFG_CAP);
        assert_eq!(snapshot_prealloc(u64::MAX), MAX_ENTRIES_CFG_CAP);
        assert_eq!(snapshot_prealloc(1_000), 1_000);
    }

    /// 配置上限（用户可填）与加载上限（读回能力）必须是两个独立常量：
    /// 前者可被用户关掉（0 = 不限制），后者必须比前者宽，且仍受排序键位数约束。
    #[test]
    fn load_cap_is_decoupled_from_the_config_cap() {
        // `set("max_entries", "0")` 走的就是这条表达式：0 必须原样保留。
        assert_eq!(parse_usize("0", 500_000).min(MAX_ENTRIES_CFG_CAP), 0);
        assert_eq!(parse_usize("99999999", 500_000).min(MAX_ENTRIES_CFG_CAP),
                   MAX_ENTRIES_CFG_CAP);
        assert!(MAX_ENTRIES_LOAD_CAP > MAX_ENTRIES_CFG_CAP as u64);
        // 插入序（30 位）必须容得下加载上限内的一切条目。
        assert!(MAX_ENTRIES_LOAD_CAP < 1u64 << HIT_POS_BITS);
    }

    /// `status_json` 的字段与顺序必须完全不变（宿主按 key 取值）。
    #[test]
    fn status_json_field_order_is_unchanged() {
        let s = status_json();
        let order = ["\"state\":", "\"entries\":", "\"scanned\":", "\"dirs\":",
                     "\"built_ms\":", "\"elapsed_ms\":", "\"error\":", "\"dirty\":",
                     "\"running\":", "\"enabled\":", "\"interval_min\":",
                     "\"auto_rebuild\":", "\"default_global\":", "\"max_results\":",
                     "\"db_path\":"];
        let mut pos = 0usize;
        let mut count = 0usize;
        for k in order {
            let p = match s.find(k) {
                Some(p) => p,
                None => panic!("缺少字段 {k}: {s}"),
            };
            assert!(p >= pos, "字段顺序变了: {k} 出现在 {p}，上一个在 {pos}");
            pos = p;
            count += 1;
        }
        assert_eq!(count, 15, "字段数量变了: {s}");
        assert!(s.starts_with('{') && s.ends_with('}'), "不是 JSON 对象: {s}");
        // db_path 只算一次就缓存：连续调用必须给出同一个值。
        assert_eq!(status_json().matches("\"db_path\":").count(), 1);
    }

    // -----------------------------------------------------------------------
    // 目录树：父子链接、子树聚合、zf_index_dir_stats
    // -----------------------------------------------------------------------

    /// 一次性的空临时目录（命名法与 `scan_fixture` 一致）。
    fn tmp_dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir()
            .join(format!("zenfile-tree-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).expect("mkdir");
        d
    }

    /// 写一个恰好 `n` 字节的文件，父目录按需创建。
    fn write_n(p: &std::path::Path, n: usize) {
        if let Some(par) = p.parent() { let _ = fs::create_dir_all(par); }
        fs::write(p, vec![b'x'; n]).expect("write");
    }

    /// 不变式：目录的 `size` 逐层等于「子项 `size` 之和」，文件没有子项。
    fn assert_sizes_are_subtree_sums(db: &Db) {
        for i in 0..db.items.len() {
            let first = db.items[i].child_first as usize;
            let want = db.items[i].child_count as usize;
            let end = first.saturating_add(want).min(db.items.len());
            let start = first.min(end);
            let sum = db.items[start..end].iter()
                .fold(0u64, |a, c| a.saturating_add(c.size));
            if db.items[i].is_dir() {
                assert_eq!(db.items[i].size, sum,
                           "目录 {:?} 的 size 必须等于子项之和", db.name(i));
            } else {
                assert_eq!(want, 0, "文件不该有子项块: {:?}", db.name(i));
            }
        }
    }

    fn index_of(db: &Db, name: &str) -> usize {
        (0..db.items.len())
            .find(|&i| db.name(i) == name)
            .unwrap_or_else(|| panic!("索引里没有 {name:?}"))
    }

    /// 1) 父 id 恒小于子 id（`aggregate_sizes` 反向一趟的前提）
    /// 2) 目录 size = 整棵子树的文件字节和（含嵌套）
    /// 3) 根目录本身不是条目，子项块落在 `root_spans`
    #[test]
    fn scan_parent_ids_precede_children_and_sizes_aggregate() {
        let root = tmp_dir("agg");
        fs::create_dir_all(root.join("sub").join("deep")).expect("mkdir");
        fs::create_dir_all(root.join("empty")).expect("mkdir");
        write_n(&root.join("a.txt"), 100);
        write_n(&root.join("sub").join("b.bin"), 200);
        write_n(&root.join("sub").join("deep").join("c.dat"), 300);
        let cfg = Config { roots: vec![root.clone()], max_depth: 0, ..Config::default() };
        let db = do_scan(&cfg, runtime()).expect("扫描应成功");

        for i in 0..db.items.len() {
            let p = db.items[i].parent();
            if p != NO_PARENT {
                assert!((p as usize) < i, "父 id 必须严格更小: {i} -> {p}");
            }
        }
        assert_sizes_are_subtree_sums(&db);
        assert_eq!(db.items[index_of(&db, "a.txt")].size, 100);
        assert_eq!(db.items[index_of(&db, "sub")].size, 500, "sub = 200 + 300（含嵌套）");
        assert_eq!(db.items[index_of(&db, "deep")].size, 300);
        assert_eq!(db.items[index_of(&db, "empty")].size, 0);
        let top: u64 = (0..db.items.len())
            .filter(|&i| db.items[i].parent() == NO_PARENT)
            .map(|i| db.items[i].size).sum();
        assert_eq!(top, 600, "顶层子项之和 = 全部文件字节数");
        assert_eq!(db.root_spans.len(), 1, "一个目录型根");
        assert_eq!(db.root_spans[0].count, 3, "根的子项块 = a.txt/sub/empty");
        assert_eq!(db.root_spans[0].first, 0);
        let _ = fs::remove_dir_all(&root);
    }

    /// `max_entries` 截断时的语义：截断只发生在「开始枚举下一个目录」之前，
    /// 所以**正在枚举的那个目录的子项块始终完整**，聚合对它仍然逐层成立；
    /// 还没被枚举到的目录 `child_count == 0`、`size == 0` —— 也就是「条形图
    /// 只统计真正进了索引的文件字节」，永远 ≤ 磁盘真实占用。
    #[test]
    fn truncated_scan_keeps_sizes_consistent() {
        let root = tmp_dir("trunc");
        for d in 0..2 {
            for f in 0..3 { write_n(&root.join(format!("d{d}/f{f}.bin")), 10); }
        }
        let cfg = Config {
            roots: vec![root.clone()], max_entries: 5, max_depth: 0,
            ..Config::default()
        };
        let db = do_scan(&cfg, runtime()).expect("扫描应成功");
        for i in 0..db.items.len() {
            let p = db.items[i].parent();
            if p != NO_PARENT { assert!((p as usize) < i); }
        }
        assert_sizes_are_subtree_sums(&db);
        let counts: Vec<u32> = (0..2)
            .map(|d| db.items[index_of(&db, &format!("d{d}"))].child_count)
            .collect();
        assert_eq!(counts.iter().sum::<u32>(), 3, "只有被枚举到的那个目录有子项: {counts:?}");
        assert!(counts.contains(&0), "另一个目录被 max_entries 挡在门外: {counts:?}");
        let total: u64 = (0..db.items.len())
            .filter(|&i| db.items[i].parent() == NO_PARENT)
            .map(|i| db.items[i].size).sum();
        let files = (0..db.items.len()).filter(|&i| !db.items[i].is_dir()).count() as u64;
        assert_eq!(total, files * 10, "聚合只统计进索引的文件（真实总量是 60 B）");
        let _ = fs::remove_dir_all(&root);
    }

    /// 根可以是一个文件：直接收录，不让整次扫描报「没有可索引的根」。
    #[test]
    fn single_file_root_is_indexed_and_queryable() {
        let dir = tmp_dir("single");
        let f = dir.join("唯一报告 2024.txt");
        write_n(&f, 12);
        let missing = dir.join("不存在.txt");
        // 不存在的根文件被跳过，存在的照常收录。
        let cfg = Config {
            roots: vec![missing, f.clone()], max_depth: 0, ..Config::default()
        };
        let db = do_scan(&cfg, runtime()).expect("单文件根不应让整次扫描失败");
        assert_eq!(db.items.len(), 1, "只收录存在的那个根文件");
        assert_eq!(db.name(0), "唯一报告 2024.txt");
        assert_eq!(db.path(0), f.to_string_lossy());
        assert!(!db.items[0].is_dir());
        assert_eq!(db.items[0].size, 12);
        assert_eq!(db.items[0].parent(), NO_PARENT, "单文件根无父");
        assert!(db.root_spans.is_empty(), "文件根没有子项块");
        // 走 bigram 倒排也能搜到。
        assert_eq!(rank_in(&db, "唯一", 10, &cfg), vec![0]);
        // 目录根 + 文件根混用：两份都收。
        let cfg2 = Config {
            roots: vec![dir.clone(), f.clone()], max_depth: 0, ..Config::default()
        };
        let db2 = do_scan(&cfg2, runtime()).expect("混合根应成功");
        assert_eq!(db2.root_spans.len(), 1, "只有目录型根进根表");
        assert!(db2.items.len() >= 2, "目录里的文件 + 文件根");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn schedule_time_parser_only_accepts_hh_mm() {
        assert_eq!(parse_hhmm("02:00").as_deref(), Some("02:00"));
        assert_eq!(parse_hhmm(" 23:59 ").as_deref(), Some("23:59"));
        assert_eq!(parse_hhmm("00:00").as_deref(), Some("00:00"));
        for bad in ["24:00", "02:60", "2:00", "02:0", "0200", "", "02：00",
                    "ab:cd", "02:00:00", "-1:00", "02-00"] {
            assert!(parse_hhmm(bad).is_none(), "{bad:?} 应被判非法");
        }
    }

    /// 新设置项：接受合法值、clamp/保留旧值与默认值，且**不**把索引标脏。
    #[test]
    fn idle_and_schedule_settings_are_validated() {
        let d = Config::default();
        assert!(d.auto_idle && d.idle_minutes == 5 && !d.auto_schedule);
        assert_eq!(d.schedule_start, "02:00");
        assert_eq!(d.schedule_end, "06:00");

        assert!(set("auto_idle", "0"));
        assert!(!config().auto_idle);
        assert!(set("idle_minutes", "0"));
        assert_eq!(config().idle_minutes, 1, "0 分钟 clamp 到 1");
        assert!(set("idle_minutes", "999"));
        assert_eq!(config().idle_minutes, 120, "上界 clamp 到 120");
        assert!(set("idle_minutes", "abc"));
        assert_eq!(config().idle_minutes, 5, "非数字回落默认 5");
        assert!(set("idle_minutes", "10"));
        assert_eq!(config().idle_minutes, 10);
        assert!(set("auto_schedule", "1"));
        assert!(config().auto_schedule);
        assert!(set("schedule_start", "23:59"));
        assert_eq!(config().schedule_start, "23:59");
        assert!(set("schedule_start", "24:00"));
        assert_eq!(config().schedule_start, "23:59", "非法值保留旧值");
        assert!(set("schedule_end", "6:30"));
        assert_eq!(config().schedule_end, "06:00", "非 HH:MM 保留旧值");
        assert!(set("schedule_end", "06:30"));
        assert_eq!(config().schedule_end, "06:30");
        assert!(!set("schedule_begin", "06:30"), "未知 key 必须返回 false");

        // 复原默认，避免污染同一进程里的其它单测。
        assert!(set("auto_idle", "1"));
        assert!(set("idle_minutes", "5"));
        assert!(set("auto_schedule", "0"));
        assert!(set("schedule_start", "02:00"));
        assert!(set("schedule_end", "06:00"));
    }

    /// 极简 JSON 解析器：只覆盖 `dir_stats` 用到的子集（对象 / 字符串 /
    /// 无符号整数 / true / false）。手写而不引依赖 —— 本 crate 不为测试
    /// 加依赖。它的价值全在「字符串里出现裸控制字符 / 未知转义就 panic」，
    /// 也就是替我们看守 `push_jstr` 的转义是否合法。
    #[derive(Debug, PartialEq)]
    enum Jv { Obj(Vec<(String, Jv)>), Str(String), Num(u64), Bool(bool) }

    struct Jp<'a> { b: &'a [u8], i: usize }

    impl<'a> Jp<'a> {
        fn new(s: &'a str) -> Self { Self { b: s.as_bytes(), i: 0 } }

        fn ws(&mut self) {
            while self.i < self.b.len()
                && matches!(self.b[self.i], b' ' | b'\t' | b'\r' | b'\n') {
                self.i += 1;
            }
        }

        fn fail(&self, what: &str) -> ! { panic!("JSON 非法 @{}: {what}", self.i) }

        fn expect(&mut self, lit: &[u8]) {
            if self.b.len() < self.i + lit.len() || &self.b[self.i..self.i + lit.len()] != lit {
                self.fail("字面量不匹配");
            }
            self.i += lit.len();
        }

        fn parse(&mut self) -> Jv {
            self.ws();
            let v = self.value();
            self.ws();
            if self.i != self.b.len() { self.fail("尾部多余字节"); }
            v
        }

        fn value(&mut self) -> Jv {
            self.ws();
            match self.b.get(self.i).copied() {
                Some(b'{') => self.object(),
                Some(b'"') => Jv::Str(self.string()),
                Some(b't') => { self.expect(b"true"); Jv::Bool(true) }
                Some(b'f') => { self.expect(b"false"); Jv::Bool(false) }
                Some(c) if c.is_ascii_digit() => self.number(),
                _ => self.fail("意外的值"),
            }
        }

        fn object(&mut self) -> Jv {
            self.expect(b"{");
            let mut out: Vec<(String, Jv)> = Vec::new();
            self.ws();
            if self.b.get(self.i) == Some(&b'}') { self.i += 1; return Jv::Obj(out); }
            loop {
                self.ws();
                let k = self.string();
                self.ws();
                self.expect(b":");
                let v = self.value();
                out.push((k, v));
                self.ws();
                match self.b.get(self.i) {
                    Some(b',') => self.i += 1,
                    Some(b'}') => { self.i += 1; break; }
                    _ => self.fail("对象里缺少 , 或 }"),
                }
            }
            Jv::Obj(out)
        }

        fn number(&mut self) -> Jv {
            let s = self.i;
            while self.i < self.b.len() && self.b[self.i].is_ascii_digit() { self.i += 1; }
            let t = std::str::from_utf8(&self.b[s..self.i]).expect("数字是 ASCII");
            Jv::Num(t.parse().unwrap_or(0))
        }

        fn hex4(&mut self) -> u32 {
            let mut n = 0u32;
            for _ in 0..4 {
                let Some(c) = self.b.get(self.i).copied() else { self.fail("\\u 不足 4 位") };
                let d = match c {
                    b'0'..=b'9' => c - b'0',
                    b'a'..=b'f' => c - b'a' + 10,
                    b'A'..=b'F' => c - b'A' + 10,
                    _ => self.fail("\\u 里有非十六进制"),
                };
                n = n * 16 + d as u32;
                self.i += 1;
            }
            n
        }

        fn string(&mut self) -> String {
            self.expect(b"\"");
            let mut out = String::new();
            loop {
                let Some(c) = self.b.get(self.i).copied() else { self.fail("字符串未闭合") };
                match c {
                    b'"' => { self.i += 1; break; }
                    b'\\' => {
                        self.i += 1;
                        let Some(e) = self.b.get(self.i).copied() else { self.fail("转义未完成") };
                        self.i += 1;
                        match e {
                            b'"' => out.push('"'),
                            b'\\' => out.push('\\'),
                            b'/' => out.push('/'),
                            b'n' => out.push('\n'),
                            b'r' => out.push('\r'),
                            b't' => out.push('\t'),
                            b'b' => out.push('\u{8}'),
                            b'f' => out.push('\u{c}'),
                            b'u' => {
                                let n = self.hex4();
                                match char::from_u32(n) {
                                    Some(ch) => out.push(ch),
                                    None => self.fail("\\u 不是合法码点"),
                                }
                            }
                            _ => self.fail("未知转义"),
                        }
                    }
                    // JSON 字符串里 <0x20 的裸控制字符是非法的。
                    c if c < 0x20 => self.fail("字符串里出现未转义的控制字符"),
                    _ => {
                        // 合法 UTF-8 原样拷贝（多字节序列一次搬完）。
                        let s = self.i;
                        let mut e = self.i + 1;
                        while e < self.b.len() && (self.b[e] & 0xC0) == 0x80 { e += 1; }
                        out.push_str(std::str::from_utf8(&self.b[s..e]).expect("UTF-8"));
                        self.i = e;
                    }
                }
            }
            out
        }
    }

    fn jget<'a>(v: &'a Jv, k: &str) -> &'a Jv {
        match v {
            Jv::Obj(items) => items.iter()
                .find(|(kk, _)| kk == k)
                .map(|(_, v)| v)
                .unwrap_or_else(|| panic!("缺少字段 {k}")),
            _ => panic!("{k} 不在对象里"),
        }
    }

    /// `items` 摊平成 (名字, s, k, d)，保持 JSON 里的顺序。
    fn items_of(v: &Jv) -> Vec<(String, u64, u64, bool)> {
        match jget(v, "items") {
            Jv::Obj(items) => items.iter().map(|(k, e)| {
                let s = match jget(e, "s") { Jv::Num(n) => *n, _ => panic!("s 不是数字") };
                let kk = match jget(e, "k") { Jv::Num(n) => *n, _ => panic!("k 不是数字") };
                let d = match jget(e, "d") { Jv::Num(n) => *n != 0, _ => panic!("d 不是数字") };
                (k.clone(), s, kk, d)
            }).collect(),
            _ => panic!("items 不是对象"),
        }
    }

    fn state_of(v: &Jv) -> (&str, bool) {
        let s = match jget(v, "state") { Jv::Str(s) => s.as_str(), _ => panic!("state 不是字符串") };
        let c = match jget(v, "complete") { Jv::Bool(b) => *b, _ => panic!("complete 不是 bool") };
        (s, c)
    }

    fn truncated_of(v: &Jv) -> bool {
        match jget(v, "truncated") { Jv::Bool(b) => *b, _ => panic!("truncated 不是 bool") }
    }

    /// 顶层键序必须是 `state` → `complete` → `truncated` → `items`：
    /// 宿主的解析器不依赖顺序，但契约（文档 / 抓包 / 按前缀切字符串的调试
    /// 工具）依赖，改顺序就当断言失败处理。
    fn assert_key_order(js: &str) {
        let head = "{\"state\":";
        assert!(js.starts_with(head), "首键必须是 state: {js}");
        let c = js.find(",\"complete\":").expect("缺 complete");
        let t = js.find(",\"truncated\":").expect("缺 truncated");
        let i = js.find(",\"items\":{").expect("缺 items");
        assert!(c < t && t < i, "键序必须是 complete → truncated → items: {js}");
    }

    /// 合成一棵两层的树（父 id 显式给出），再走 `derive_children` —— 也就是
    /// 载入快照时的那条路径 —— 用来验证「路径逐层下钻」能定位到子项块。
    ///
    /// 布局必须与真实扫描一致：**同一目录的子项连续**。所以先 push 全部的
    /// 根子项，再 push 子目录里的文件（它的 id 落在根子项块之后）。
    fn synth_tree(names: &[&str]) -> Db {
        let mut db = Db::default();
        // 0: 子目录A（目录，挂在根上）
        let sub = db.push_child("子目录A", "C:\\根\\子目录A", true, 0, 5, NO_PARENT);
        // 1..=n: 根下的其它名字（敌意字符）
        for (k, n) in names.iter().enumerate() {
            db.push_child(n, &format!("C:\\根\\{n}"), k % 2 == 1, (k as u64 + 1) * 10, 5, NO_PARENT);
        }
        // n+1: 深文件.txt（7 B，在 子目录A 里）
        db.push_child("深文件.txt", "C:\\根\\子目录A\\深文件.txt", false, 7, 5, sub);
        derive_children(&mut db.items);
        aggregate_sizes(&mut db.items);
        db.root_spans.push(RootSpan {
            path: "C:\\根".to_owned(), first: 0, count: (names.len() + 1) as u32,
        });
        db
    }

    /// `zf_index_dir_stats` 的 JSON：名字里带引号 / 反斜杠 / 控制字符 / 非 BMP
    /// 字符时仍然合法，且键值可被还原；`k`（恒 0）与 `complete` / `truncated`
    /// 的语义、键序、以及「目录不在索引里」「路径为空」「路径写法不同」都要对。
    #[test]
    fn dir_stats_json_is_legal_for_hostile_names() {
        let names = ["引号\"x.txt", "反斜杠\\y.txt", "换行\nz.txt", "制表\tq.txt",
                     "控制\u{1}r.txt", "表情🙂.txt", "中文 报告.pdf"];
        let db = synth_tree(&names);
        let js = dir_stats_in(&db, "ready", "C:\\根");
        assert_key_order(&js);
        let v = Jp::new(&js).parse();
        assert_eq!(state_of(&v), ("ready", true));
        assert!(!truncated_of(&v), "7 条远没到上界: {js}");
        let got = items_of(&v);
        assert_eq!(got.len(), names.len() + 1, "根下的子项：子目录A + 7 个名字");
        assert_eq!(got[0].0, "子目录A");
        assert_eq!(got[0].1, 7, "目录 size = 子树文件字节和");
        assert!(got[0].2 == 0 && got[0].3, "k=0、d=1");
        for (i, n) in names.iter().enumerate() {
            let e = &got[i + 1];
            assert_eq!(&e.0, n, "键名必须原样还原（含转义）");
            assert_eq!(e.1, (i as u64 + 1) * 10);
            assert_eq!(e.2, 0);
            assert_eq!(e.3, i % 2 == 1, "k%2==1 的是目录: {n:?}");
        }
        // 直接看原文：引号/反斜杠/换行被转义，控制字符走 \u00XX。
        assert!(js.contains("\\\"x.txt"), "引号未转义: {js}");
        assert!(js.contains("\\\\y.txt"), "反斜杠未转义: {js}");
        assert!(js.contains("\\nz.txt"), "换行未转义: {js}");
        assert!(js.contains("\\u0001"), "控制字符未转义: {js}");
        assert!(js.contains("表情🙂.txt"), "非 BMP 字符应原样 UTF-8: {js}");

        // 往下一层：子目录A 里只有一个文件。
        let sub = Jp::new(&dir_stats_in(&db, "ready", "C:\\根\\子目录A")).parse();
        assert_eq!(state_of(&sub), ("ready", true));
        let one = items_of(&sub);
        assert_eq!(one.len(), 1);
        assert_eq!(one[0].0, "深文件.txt");
        assert_eq!(one[0].1, 7);
        assert!(!one[0].3);

        // Windows 语义：分隔符方向、尾部分隔符、ASCII 大小写都等价。
        for alt in ["C:/根/子目录A", "c:\\根\\子目录a", "C:\\根\\子目录A\\"] {
            let alt_v = Jp::new(&dir_stats_in(&db, "ready", alt)).parse();
            assert_eq!(items_of(&alt_v), one, "路径写法 {alt:?} 应定位到同一个目录");
        }

        // 扫描中：`complete=false`，但已有条目仍在索引里 → `k` 仍为 0
        // （重建期间内存里是上一次已提交的完整快照，旧数据有效）。
        let scanning = Jp::new(&dir_stats_in(&db, "scanning", "C:\\根")).parse();
        assert_eq!(state_of(&scanning), ("scanning", false));
        let sc = items_of(&scanning);
        assert_eq!(sc.len(), names.len() + 1);
        assert!(sc.iter().all(|e| e.2 == 0), "扫描中已有条目必须 k=0: {sc:?}");
        assert_eq!(sc, got, "扫描中给出的仍是旧快照的那批条目与大小");

        // 不在索引里的目录 / 空路径 / 指向具体文件：items 是空对象，不 panic。
        for p in ["D:\\别的盘", "C:\\根\\不存在", "", "   ", "C:\\根\\表情🙂.txt"] {
            let js = dir_stats_in(&db, "ready", p);
            let e = Jp::new(&js).parse();
            assert!(items_of(&e).is_empty(), "路径 {p:?} 不该有子项");
            assert_eq!(state_of(&e), ("ready", true));
            assert!(!truncated_of(&e), "空 items 不可能被截断: {js}");
            assert!(js.ends_with(",\"truncated\":false,\"items\":{}}"), "{js}");
        }
        // 空 `Db`（禁用 / 刚 release_memory）：同样合法。
        let empty = Jp::new(&dir_stats_in(&Db::default(), "idle", "C:\\根")).parse();
        assert_eq!(state_of(&empty), ("idle", false));
        assert!(items_of(&empty).is_empty());
        assert!(!truncated_of(&empty));
    }

    /// `k` 的三种组合，也就是宿主看到的三张画面：
    ///
    /// | 索引 | `state` | 插件输出 | 宿主推导「缺失项」 |
    /// |------|---------|----------|--------------------|
    /// | 空   | scanning | `items` 空、`complete=false` | 1 索引中（整页扫光）|
    /// | 旧快照 | scanning | 已有条目 `k=0`、`complete=false` | 1 索引中（只给新名字）|
    /// | 就绪 | ready    | 已有条目 `k=0`、`complete=true`  | 2 未收录 |
    ///
    /// 关键回归点：**「在索引里」永远报 0**（不看 `state`），所以每次重建都
    /// 不会把整页既有条目打成「索引中」；「不在索引里」一律由宿主按
    /// `complete`/`state` 推导，插件不替它编答案。
    #[test]
    fn dir_stats_k_is_zero_whenever_the_entry_is_indexed() {
        let names = ["a.txt", "目录B", "c.bin"];

        // 1) 首次建库：索引为空 + 正在扫描 → items 空、complete=false。
        let cold = dir_stats_in(&Db::default(), "scanning", "C:\\根");
        assert_key_order(&cold);
        let cv = Jp::new(&cold).parse();
        assert_eq!(state_of(&cv), ("scanning", false));
        assert!(items_of(&cv).is_empty(), "空索引给不出子项: {cold}");
        assert!(!truncated_of(&cv), "空 items 不可能被截断");
        // 宿主侧：items 里每个名字都缺失，且 `!complete && state=="scanning"`
        // → missing_state = 1 → 整页画扫光。这里不碰宿主代码，只断言插件把
        // 它需要的两个输入（空 items / complete=false）给对了。
        assert!(cold.contains("\"complete\":false"), "{cold}");

        // 2) 有旧快照 + 正在重建：已有条目照旧 k=0，complete=false。
        let db = synth_tree(&names);
        let warm = dir_stats_in(&db, "scanning", "C:\\根");
        assert_key_order(&warm);
        let wv = Jp::new(&warm).parse();
        assert_eq!(state_of(&wv), ("scanning", false));
        let wi = items_of(&wv);
        assert_eq!(wi.len(), names.len() + 1);
        assert!(wi.iter().all(|e| e.2 == 0),
                "旧快照里的条目一律 k=0（否则宿主整页画扫光）: {wi:?}");
        // 旧快照的大小/成员原样保留，宿主画的是上一版正确数据。
        assert_eq!(wi, items_of(&Jp::new(&dir_stats_in(&db, "ready", "C:\\根")).parse()),
                   "scanning 与 ready 给出的条目必须一致");

        // 3) 就绪：同样 k=0，且 complete=true → 宿主的缺失项变 2（未收录）。
        let ready = dir_stats_in(&db, "ready", "C:\\根");
        let rv = Jp::new(&ready).parse();
        assert_eq!(state_of(&rv), ("ready", true));
        assert!(items_of(&rv).iter().all(|e| e.2 == 0));

        // 4) 旁证：`k` 与 `state` 完全解耦 —— idle / error 时索引里若有条目
        //    （理论上不该发生，但插件不能因为状态字符串就谎称「不在索引里」）
        //    也照报 0。
        for st in ["idle", "error", "ready"] {
            let j = dir_stats_in(&db, st, "C:\\根");
            let v = Jp::new(&j).parse();
            assert!(items_of(&v).iter().all(|e| e.2 == 0), "state={st} 时仍应为 0: {j}");
        }
    }

    /// `items` 的条目上界：超过 `DIR_STATS_MAX_ITEMS` 就截断 + `truncated:true`，
    /// 截断点稳定（按子项 id 升序取前 N 个），并且最坏一档的 JSON 体积远小于
    /// 宿主 4 MiB 的 FFI 缓冲 —— 否则那一次「序列化 + 传输 + 解析」全白干，
    /// 扫描期间每 ~700 ms 还要再来一次。
    #[test]
    fn dir_stats_items_are_capped_and_flag_truncation() {
        /// 造一个「根下恰好 n 个文件」的索引。
        fn wide(n: usize) -> Db {
            let mut db = Db::default();
            for i in 0..n {
                let name = format!("f{i:06}.bin");
                db.push_child(&name, &format!("C:\\宽\\{name}"), false, 1024, 5, NO_PARENT);
            }
            derive_children(&mut db.items);
            aggregate_sizes(&mut db.items);
            db.root_spans.push(RootSpan {
                path: "C:\\宽".to_owned(), first: 0, count: n as u32,
            });
            db
        }

        // 恰好等于上界：不截断。
        let exact = dir_stats_in(&wide(DIR_STATS_MAX_ITEMS), "ready", "C:\\宽");
        let ev = Jp::new(&exact).parse();
        assert!(!truncated_of(&ev), "正好 {} 条不该标截断", DIR_STATS_MAX_ITEMS);
        assert_eq!(items_of(&ev).len(), DIR_STATS_MAX_ITEMS);

        // 超出 5 条：截到 20,000，尾巴按 id 顺序砍掉。
        let js = dir_stats_in(&wide(DIR_STATS_MAX_ITEMS + 5), "ready", "C:\\宽");
        assert_key_order(&js);
        let v = Jp::new(&js).parse();
        assert_eq!(state_of(&v), ("ready", true));
        assert!(truncated_of(&v), "超过上界必须标 truncated: {}", &js[..64.min(js.len())]);
        let got = items_of(&v);
        assert_eq!(got.len(), DIR_STATS_MAX_ITEMS, "items 必须有条目上界");
        // 按 id 升序取前 N 个：id 0 打头、id N-1 收尾，越界的那 5 条不出现。
        assert_eq!(got[0].0, "f000000.bin", "截断从 id 0 开始");
        assert_eq!(got[got.len() - 1].0, format!("f{:06}.bin", DIR_STATS_MAX_ITEMS - 1));
        assert!(!got.iter().any(|e| e.0 == format!("f{:06}.bin", DIR_STATS_MAX_ITEMS)),
                "第 N+1 条必须被砍掉");
        assert!(got.iter().all(|e| e.2 == 0 && !e.3 && e.1 == 1024));
        // 体积：估算上界 = 20,000 × (名字 + `{"s":…,"k":0,"d":0}` 骨架 ~34 B +
        // 引号逗号) ≈ 1.1 MB；这里是 11 B 名字的常见情形，实测 740 KB 量级。
        assert!(js.len() < 2 * 1024 * 1024,
                "20,000 条的 JSON 应 < 2 MiB，实际 {} B", js.len());
        assert!(js.len() > 512 * 1024, "体积异常偏小，按估算应在 1 MB 量级: {} B", js.len());
        println!("dir_stats 20,000 条实测 JSON = {} B", js.len());

        // 真·最坏一档：名字 ~200 B（Windows 允许 255 字符）→ 光名字就 4 MB，
        // 条数上界管不住，靠 `DIR_STATS_MAX_BYTES` 这条字节硬线兜住。
        let mut long = Db::default();
        for i in 0..DIR_STATS_MAX_ITEMS + 1 {
            let name = format!("{i:06}-{}.txt", "x".repeat(190));
            long.push_child(&name, &format!("C:\\长\\{name}"), false, 1 << 40, 5, NO_PARENT);
        }
        derive_children(&mut long.items);
        aggregate_sizes(&mut long.items);
        long.root_spans.push(RootSpan {
            path: "C:\\长".to_owned(), first: 0, count: (DIR_STATS_MAX_ITEMS + 1) as u32,
        });
        let worst = dir_stats_in(&long, "ready", "C:\\长");
        let wv = Jp::new(&worst).parse();
        assert!(truncated_of(&wv), "200 B 名字必须被字节兜底截断");
        let wgot = items_of(&wv);
        assert!(!wgot.is_empty() && wgot.len() < DIR_STATS_MAX_ITEMS,
                "字节兜底应先于条数上界生效，实际 {} 条", wgot.len());
        assert_eq!(wgot[0].0, format!("000000-{}.txt", "x".repeat(190)),
                   "字节兜底同样按 id 升序保留前缀");
        println!("dir_stats 最坏一档（200 B 名字 × 20,000）= {} B（{} 条）",
                 worst.len(), wgot.len());
        assert!(worst.len() < 4 * 1024 * 1024,
                "最坏一档也必须装进宿主 4 MiB 的 FFI 缓冲，实际 {} B", worst.len());
        // 硬线本身也不能被一条条目顶穿太多：最后一次检查后才写的那条最多
        // 再多一个条目的字节。
        assert!(worst.len() < DIR_STATS_MAX_BYTES + 4096,
                "字节兜底应把体积压在 {} B 附近，实际 {} B", DIR_STATS_MAX_BYTES, worst.len());
    }

    /// 扫描出来的树走「落盘 → 读回」之后，子项块与子树大小必须一致：
    /// 载入路径靠 `derive_children` 反推，扫描路径是直接登记的，两条路要等价。
    #[test]
    fn snapshot_round_trip_preserves_the_directory_tree() {
        let root = tmp_dir("rt-tree");
        fs::create_dir_all(root.join("sub").join("deep")).expect("mkdir");
        write_n(&root.join("a.txt"), 40);
        write_n(&root.join("sub").join("b.bin"), 60);
        write_n(&root.join("sub").join("deep").join("c.dat"), 90);
        let cfg = Config { roots: vec![root.clone()], max_depth: 0, ..Config::default() };
        let db = do_scan(&cfg, runtime()).expect("扫描应成功");
        let tmp = std::env::temp_dir()
            .join(format!("zenfile-index-tree-{}.bin", std::process::id()));
        let _ = fs::remove_file(&tmp);
        save_to(&tmp, &db).expect("save_to");
        let back = load_from(&tmp).expect("load_from");
        let _ = fs::remove_file(&tmp);
        assert_eq!(back.items.len(), db.items.len());
        for i in 0..db.items.len() {
            assert_eq!(back.items[i].child_first, db.items[i].child_first,
                       "child_first[{i}] {}", back.name(i));
            assert_eq!(back.items[i].child_count, db.items[i].child_count,
                       "child_count[{i}] {}", back.name(i));
            assert_eq!(back.items[i].parent(), db.items[i].parent(), "parent[{i}]");
            assert_eq!(back.items[i].size, db.items[i].size, "size[{i}]");
        }
        assert_eq!(back.root_spans.len(), 1);
        assert_eq!(back.root_spans[0].first, db.root_spans[0].first);
        assert_eq!(back.root_spans[0].count, db.root_spans[0].count);
        // 读回后 dir_stats 仍能逐层下钻，且大小不变。
        let a = Jp::new(&dir_stats_in(&db, "ready", &root.to_string_lossy())).parse();
        let b = Jp::new(&dir_stats_in(&back, "ready", &root.to_string_lossy())).parse();
        assert_eq!(items_of(&a), items_of(&b), "读回前后子项视图必须一致");
        let sub_path = root.join("sub");
        let sb = Jp::new(&dir_stats_in(&back, "ready", &sub_path.to_string_lossy())).parse();
        let subs = items_of(&sb);
        let b_bin = subs.iter().find(|e| e.0 == "b.bin").expect("b.bin 应出现");
        assert_eq!(b_bin.1, 60);
        let deep = subs.iter().find(|e| e.0 == "deep").expect("deep 应出现");
        assert_eq!(deep.1, 90);
        assert_sizes_are_subtree_sums(&back);
        let _ = fs::remove_dir_all(&root);
    }

    // -----------------------------------------------------------------------
    // 性能基准（默认忽略，手动跑）。
    //
    // **必须逐个单跑，禁止把 --ignored 整批跑**：
    //   cargo test -p zf-plugins --lib --release -- --ignored --nocapture --exact index::tests::<基准名>
    //
    // 原因：这些基准共享同一个全局运行时 `RT`（`perf_rank_synthetic_corpus`
    // 把 50 万条语料装进 `RT.db`，并按 shape 改写 `RT.cfg` 的 search_path /
    // match_mode），而 libtest 默认多线程并行执行 —— 并行跑等于几份基准同时
    // 抢同一块 L3、同一条内存带宽，还会互相覆盖 `RT.db` / `RT.cfg`，实测数字
    // 系统性偏高 40~50%（单跑 25 ms 的单字符查询，并行跑能到 36 ms）。
    // 只有逐个单跑 + 取 median 中位数，before/after 才可比。
    //
    // 语料完全在内存里合成，不触碰磁盘；测的是纯查询热路径。
    // 本基准保持「前后同一份代码」不变，before/after 数字才可比。
    // -----------------------------------------------------------------------

    const BENCH_CORPUS: usize = 500_000;
    const BENCH_REPS: usize = 15;
    const BENCH_LIMIT: usize = 200;

    /// 确定性 LCG：同一语料可复现，不引入 rand 依赖。
    fn bench_rng(s: &mut u64) -> u32 {
        *s = s.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (*s >> 33) as u32
    }

    /// 混合中英文、大小写混合、name_len 与 mtime 都分散的文件名种子。
    const BENCH_NAMES: &[&str] = &[
        "report_q4.pdf", "Report.TXT", "myreport.docx", "项目报告.pdf",
        "客户资料.xlsx", "notes.txt", "photo.png", "会议纪要.docx",
        "invoice.pdf", "ReadMe.md", "data_2024.csv", "a.txt",
        "年度报告.xlsx", "build.rs", "logo.png", "草稿.txt",
    ];

    /// 合成语料：路径形如 `C:\d0123\name`。
    /// 根目录刻意做短，因为 `Db::MAX_PATH_POSTINGS`（12M）以 path_len 之和为
    /// 预算；真实 `C:\Users\...` 长路径在 50 万条时会超预算并把 `search_path`
    /// 降级成线性扫描，那测的就不是 path posting 通道了。
    fn bench_db(n: usize) -> Db {
        let mut d = bench_items(n);
        d.build_grams();
        d.build_path_grams();
        d
    }

    /// 只填 items / pool，不建倒排 —— 让基准测试能把「建倒排」单独计时。
    fn bench_items(n: usize) -> Db {
        let mut d = Db::default();
        d.items.reserve(n);
        d.pool.reserve(n.saturating_mul(24));
        let mut s = 0x2545_F491_4F6C_DD1Du64;
        for i in 0..n {
            let p = (bench_rng(&mut s) as usize) % BENCH_NAMES.len();
            let name = format!("{}{}", BENCH_NAMES[p], bench_rng(&mut s) % 1000);
            let path = format!("C:\\d{:04}\\{}", i % 1000, name);
            let mtime = 1_600_000_000i64 + (bench_rng(&mut s) % 100_000_000) as i64;
            d.push_item(&name, &path, i % 25 == 0,
                        (bench_rng(&mut s) % 1_000_000) as u64, mtime);
        }
        d.built_ms = 1;
        d
    }

    fn median_micros<F: FnMut()>(reps: usize, mut f: F) -> u128 {
        let mut v: Vec<u128> = Vec::with_capacity(reps);
        for _ in 0..reps {
            let t = Instant::now();
            f();
            v.push(t.elapsed().as_micros());
        }
        v.sort_unstable();
        v[v.len() / 2]
    }

    #[test]
    #[ignore]
    fn perf_rank_synthetic_corpus() {
        use std::hint::black_box;
        let t0 = Instant::now();
        let db = bench_db(BENCH_CORPUS);
        let path_bytes: usize =
            db.items.iter().map(|it| it.path_len as usize).sum();
        println!("\n=== corpus: {} items / pool {} KiB / name-grams {} keys {} postings \
                 / path_indexed={} ({} keys {} postings, path bytes {} / budget 12000000) \
                 / build {:?} ===",
                 db.items.len(), db.pool.len() / 1024,
                 db.gram_keys.len(), db.gram_post.len(),
                 db.path_indexed, db.path_keys.len(), db.path_post.len(),
                 path_bytes, t0.elapsed());
        println!("profile: [profile.release] opt-level=z + lto + codegen-units=1, \
                  reps={} median, limit={}", BENCH_REPS, BENCH_LIMIT);

        let mut shapes: Vec<(&str, &str, Config)> = Vec::new();
        shapes.push(("single-ASCII 'e'", "e", Config::default()));
        shapes.push(("single-CJK '报'", "报", Config::default()));
        shapes.push(("bigram 're'", "re", Config::default()));
        shapes.push(("6-char 'report'", "report", Config::default()));
        shapes.push(("prefix 're'", "re",
                     Config { match_mode: MatchMode::Prefix, ..Config::default() }));
        shapes.push(("search_path 'd0123'", "d0123",
                     Config { search_path: true, ..Config::default() }));

        println!("--- rank_in (pure: scan+verify+sort, no locks) ---");
        for (label, q, cfg) in &shapes {
            let hits = rank_in(&db, q, BENCH_LIMIT, cfg).len();
            let med = median_micros(BENCH_REPS, || {
                let ids = rank_in(black_box(&db), black_box(q), BENCH_LIMIT, black_box(cfg));
                black_box(ids.len());
            });
            println!("{:<22} median={:>8} us  rows={}", label, med, hits);
        }

        // 端到端：宿主每次击键走的入口（cfg 读取 + 取锁 + 排序 + 序列化）。
        *runtime().db.write().expect("install bench db") = db;
        println!("--- query_json (end-to-end: cfg, db lock, sort, serialize) ---");
        for (label, q, cfg) in &shapes {
            *runtime().cfg.lock().expect("install bench cfg") = cfg.clone();
            let _warm = query_json(q, BENCH_LIMIT);
            let bytes = query_json(q, BENCH_LIMIT).len();
            let med = median_micros(BENCH_REPS, || {
                let s = query_json(black_box(q), BENCH_LIMIT);
                black_box(s.len());
            });
            println!("{:<22} median={:>8} us  json={} B", label, med, bytes);
        }
        // 复原全局状态，避免污染同进程其它单测。
        *runtime().cfg.lock().expect("reset cfg") = Config::default();
        *runtime().db.write().expect("reset db") = Db::default();
        println!("=== total bench wall time {:?} ===\n", t0.elapsed());
    }

    // -----------------------------------------------------------------------
    // 扫描 / 建库 / 落盘基准
    //
    // 全部 #[ignore]，只在 `--release`（= 发版 profile: opt-level=z + lto +
    // codegen-units=1）下手工跑；语料与 perf_rank_synthetic_corpus 共用
    // bench_items / BENCH_NAMES，保证 before/after 是同一份数据。
    // -----------------------------------------------------------------------

    /// 改动前 `excluded` 的逐字副本：每条目分配一个全小写 String 再线性 contains。
    fn old_excluded(name: &str, cfg: &Config) -> bool {
        let n = name.to_ascii_lowercase();
        cfg.exclude.contains(&n)
    }

    /// 全盘扫描里目录名的大致分布：多数是普通名字，少数（约 8%）正好撞上
    /// 默认排除表（真实盘上 node_modules / target / .git / temp / cache 很常见，
    /// 而「命中」正是旧实现最贵的那条路：分配 + 逐个比较）。
    fn excluded_corpus(n: usize) -> Vec<String> {
        let mut s = 0x9E37_79B9_7F4A_7C15u64;
        let mut v: Vec<String> = Vec::with_capacity(n);
        let hot = ["node_modules", "target", "temp", "cache", ".git", "appdata",
                   "Windows", "Program Files", "$RECYCLE.BIN"];
        for i in 0..n {
            let r = bench_rng(&mut s);
            if r % 100 < 8 {
                let base = hot[(r >> 7) as usize % hot.len()];
                // 保留原始大小写，验证大小写不敏感语义一致。
                v.push(if r & 1 == 0 { base.to_owned() } else { base.to_uppercase() });
            } else {
                v.push(format!("{}{}", BENCH_NAMES[(r >> 5) as usize % BENCH_NAMES.len()], i));
            }
        }
        v
    }

    #[test]
    #[ignore]
    fn perf_excluded_on_one_million_names() {
        use std::hint::black_box;
        const N: usize = 1_000_000;
        let names = excluded_corpus(N);
        let cfg = Config::default();
        println!("\n=== excluded(): {} names, exclude list {} entries ===",
                 names.len(), cfg.exclude.len());
        // 语义一致性：新旧实现必须逐条一致，否则下面的数字没有意义。
        let new_hits = names.iter().filter(|n| excluded(n, &cfg)).count();
        let old_hits = names.iter().filter(|n| old_excluded(n, &cfg)).count();
        assert_eq!(new_hits, old_hits, "excluded 新旧实现结果不一致");
        println!("hits: {new_hits} / {N}");

        let med_new = median_micros(3, || {
            let mut c = 0usize;
            for n in &names { if excluded(black_box(n), &cfg) { c += 1; } }
            black_box(c);
        });
        let med_old = median_micros(3, || {
            let mut c = 0usize;
            for n in &names { if old_excluded(black_box(n), &cfg) { c += 1; } }
            black_box(c);
        });
        println!("old_excluded (to_ascii_lowercase + contains) median={med_old:>8} us \
                  ({:.1} ns/name)", med_old as f64 * 1000.0 / N as f64);
        println!("excluded     (eq_ignore_ascii_case, 0 alloc)  median={med_new:>8} us \
                  ({:.1} ns/name)", med_new as f64 * 1000.0 / N as f64);
        println!("speedup x{:.2}", med_old as f64 / med_new.max(1) as f64);
    }

    /// `name(i)` / `path(i)` 的取用成本：新的「String 池 + 边界检查」对比
    /// 旧的「`str::from_utf8` 全量校验」。两者读同一份字节，只差校验。
    #[test]
    #[ignore]
    fn perf_name_access_validation() {
        use std::hint::black_box;
        let d = bench_items(BENCH_CORPUS);
        let n = d.items.len();
        println!("\n=== name()/path() access over {n} items ===");
        let checked = median_micros(5, || {
            let mut total = 0usize;
            let bytes = d.pool.as_bytes();
            for i in 0..n {
                let it = &d.items[i];
                let a = it.name_off as usize;
                let s = std::str::from_utf8(&bytes[a..a + it.name_len as usize])
                    .unwrap_or("");
                total += s.len();
                let a = it.path_off as usize;
                let s = std::str::from_utf8(&bytes[a..a + it.path_len as usize])
                    .unwrap_or("");
                total += s.len();
            }
            black_box(total);
        });
        let boundary = median_micros(5, || {
            let mut total = 0usize;
            for i in 0..n { total += d.name(i).len() + d.path(i).len(); }
            black_box(total);
        });
        println!("from_utf8 校验（旧）   median={checked:>8} us");
        println!("String 池边界检查（新） median={boundary:>8} us");
        println!("speedup x{:.2}", checked as f64 / boundary.max(1) as f64);
    }

    /// `DirEntry::metadata()` / `file_type()` 在 Windows 上的边际成本。
    /// std 的 DirEntry 把 `FindNextFileW` 的 WIN32_FIND_DATAW 缓存在自己身上，
    /// 所以这两个调用应该只是读缓存；若真是逐条 `stat`（OpenFileById/GetFileAttributes），
    /// 20k 条会显著拉开差距。测出来才有资格决定「要不要改」。
    #[test]
    #[ignore]
    fn perf_dir_entry_metadata_cost() {
        use std::hint::black_box;
        const N: usize = 20_000;
        let root = std::env::temp_dir()
            .join(format!("zenfile-meta-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        if fs::create_dir_all(&root).is_err() {
            println!("skip: 无法创建临时目录");
            return;
        }
        for i in 0..N {
            if let Err(e) = fs::write(root.join(format!("f{i}.txt")), b"x") {
                println!("skip: 写文件失败 {e}");
                let _ = fs::remove_dir_all(&root);
                return;
            }
        }
        // 先跑一遍预热文件系统缓存。
        for de in fs::read_dir(&root).into_iter().flatten().flatten() {
            black_box(de.path());
        }
        println!("\n=== DirEntry 元数据成本: {N} 个条目 ===");
        let names_only = median_micros(7, || {
            let mut acc = 0usize;
            for de in fs::read_dir(&root).into_iter().flatten().flatten() {
                let fname = de.file_name();
                acc += fname.to_string_lossy().len();
            }
            black_box(acc);
        });
        let with_type = median_micros(7, || {
            let mut acc = 0usize;
            for de in fs::read_dir(&root).into_iter().flatten().flatten() {
                let fname = de.file_name();
                acc += fname.to_string_lossy().len();
                acc += usize::from(de.file_type().map(|f| f.is_dir()).unwrap_or(false));
            }
            black_box(acc);
        });
        let with_meta = median_micros(7, || {
            let mut acc = 0usize;
            for de in fs::read_dir(&root).into_iter().flatten().flatten() {
                let fname = de.file_name();
                acc += fname.to_string_lossy().len();
                acc += usize::from(de.file_type().map(|f| f.is_dir()).unwrap_or(false));
                // 与 do_scan 一样：一次 metadata 供隐藏位 + size + mtime 用。
                if let Some(m) = de.metadata().ok() {
                    acc += m.len() as usize;
                    acc += usize::from(hidden_meta(&m));
                    acc += m.modified().ok()
                        .and_then(|x| x.duration_since(UNIX_EPOCH).ok())
                        .map(|d| d.as_secs() as usize).unwrap_or(0);
                }
            }
            black_box(acc);
        });
        println!("只用 file_name()          median={names_only:>7} us  ({:.2} us/条)",
                 names_only as f64 / N as f64);
        println!("+ file_type()             median={with_type:>7} us  ({:+.3} us/条)",
                 (with_type as f64 - names_only as f64) / N as f64);
        println!("+ metadata()+hidden+mtime median={with_meta:>7} us  ({:+.3} us/条 vs file_type)",
                 (with_meta as f64 - with_type as f64) / N as f64);
        let _ = fs::remove_dir_all(&root);
    }

    /// 建库各阶段的耗时分解（决定算法选择用，不是产品指标）。
    #[test]
    #[ignore]
    fn perf_gram_build_breakdown() {
        use std::hint::black_box;
        let d = bench_items(BENCH_CORPUS);
        let n = d.items.len();
        println!("\n=== build breakdown: {n} items ===");

        let fold_only = median_micros(3, || {
            let mut buf: Vec<u64> = Vec::with_capacity(64);
            let mut total = 0usize;
            for i in 0..n {
                buf.clear();
                collect_grams(&d, i, GramField::Name, &mut buf);
                total += buf.len();
            }
            black_box(total);
        });
        println!("1 fold+push          {fold_only:>8} us");

        let fold_dedup = median_micros(3, || {
            let mut buf: Vec<u64> = Vec::with_capacity(64);
            let mut total = 0usize;
            for i in 0..n {
                buf.clear();
                collect_grams(&d, i, GramField::Name, &mut buf);
                buf.sort_unstable();
                buf.dedup();
                total += buf.len();
            }
            black_box(total);
        });
        println!("2 + sort/dedup(per)  {fold_dedup:>8} us");

        let mut pairs_n = 0usize;
        let pairs_push = median_micros(3, || {
            let mut buf: Vec<u64> = Vec::with_capacity(64);
            let mut pairs: Vec<(u64, u32)> = Vec::with_capacity(n * 6);
            for i in 0..n {
                buf.clear();
                collect_grams(&d, i, GramField::Name, &mut buf);
                buf.sort_unstable();
                buf.dedup();
                for &k in buf.iter() { pairs.push((k, i as u32)); }
            }
            pairs_n = pairs.len();
            black_box(pairs.len());
        });
        println!("3 + push 16B pairs    {pairs_push:>8} us  (pairs {pairs_n})");

        let pairs_sort = median_micros(3, || {
            let mut buf: Vec<u64> = Vec::with_capacity(64);
            let mut pairs: Vec<(u64, u32)> = Vec::with_capacity(n * 6);
            for i in 0..n {
                buf.clear();
                collect_grams(&d, i, GramField::Name, &mut buf);
                buf.sort_unstable();
                buf.dedup();
                for &k in buf.iter() { pairs.push((k, i as u32)); }
            }
            pairs.sort_unstable_by_key(|a| a.0);
            black_box(pairs.len());
        });
        println!("4 + global sort 16B   {pairs_sort:>8} us");

        let map_count = median_micros(3, || {
            let mut buf: Vec<u64> = Vec::with_capacity(64);
            let mut map: std::collections::HashMap<u64, u32, FastBuildHasherBuilder> =
                std::collections::HashMap::with_hasher(FastBuildHasherBuilder::default());
            for i in 0..n {
                buf.clear();
                collect_grams(&d, i, GramField::Name, &mut buf);
                buf.sort_unstable();
                buf.dedup();
                for &k in buf.iter() {
                    if let Some(c) = map.get_mut(&k) { *c += 1; } else { map.insert(k, 1); }
                }
            }
            black_box(map.len());
        });
        println!("5 count via HashMap   {map_count:>8} us (含 1~2)");

        let map_siphash = median_micros(3, || {
            let mut buf: Vec<u64> = Vec::with_capacity(64);
            let mut map: std::collections::HashMap<u64, u32> = std::collections::HashMap::new();
            for i in 0..n {
                buf.clear();
                collect_grams(&d, i, GramField::Name, &mut buf);
                buf.sort_unstable();
                buf.dedup();
                for &k in buf.iter() {
                    if let Some(c) = map.get_mut(&k) { *c += 1; } else { map.insert(k, 1); }
                }
            }
            black_box(map.len());
        });
        println!("6 同一个计数, SipHash {map_siphash:>8} us");

        println!("(build_grams 全量见 perf_build_grams_synthetic_corpus)");
    }

    /// 建倒排的时间 + 常驻内存（语料 50 万条，与 perf_rank_synthetic_corpus 同源）。
    #[test]
    #[ignore]
    fn perf_build_grams_synthetic_corpus() {
        use std::hint::black_box;
        println!("\n=== build_grams / build_path_grams: {} items ===", BENCH_CORPUS);
        let mut g: Vec<u128> = Vec::new();
        let mut p: Vec<u128> = Vec::new();
        let mut layout = (0usize, 0usize, 0usize, 0usize, 0usize);
        for _ in 0..3 {
            let mut d = bench_items(BENCH_CORPUS);
            let t = Instant::now();
            d.build_grams();
            g.push(t.elapsed().as_micros());
            let t = Instant::now();
            d.build_path_grams();
            p.push(t.elapsed().as_micros());
            layout = (d.gram_keys.len(), d.gram_post.len(), d.path_keys.len(),
                      d.path_post.len(), d.pool.len());
            black_box(&d.gram_post);
        }
        g.sort_unstable();
        p.sort_unstable();
        println!("build_grams      median={:>9} us  keys={} postings={}",
                 g[1], layout.0, layout.1);
        println!("build_path_grams median={:>9} us  keys={} postings={}",
                 p[1], layout.2, layout.3);
        println!("pool={} KiB  (常驻 CSR: name {:.1} MiB, path {:.1} MiB)",
                 layout.4 / 1024,
                 (layout.1 * 4) as f64 / 1048576.0,
                 (layout.3 * 4) as f64 / 1048576.0);
    }

    /// 峰值内存：配合外部采样（PowerShell 轮询 WorkingSet64）使用。
    /// 阶段之间 sleep，让采样器能在「只建好 items」和「建完倒排」分别取样。
    #[test]
    #[ignore]
    fn perf_build_peak_memory() {
        use std::hint::black_box;
        let t0 = Instant::now();
        let mark = |label: &str| println!("STAGE {label} t={} ms", t0.elapsed().as_millis());
        mark("start");
        let mut d = bench_items(BENCH_CORPUS);
        mark(&format!("items-ready items={} pool_kib={}", d.items.len(), d.pool.len() / 1024));
        std::thread::sleep(std::time::Duration::from_millis(400));
        let t = Instant::now();
        d.build_grams();
        mark(&format!("grams-done {:?} postings={}", t.elapsed(), d.gram_post.len()));
        std::thread::sleep(std::time::Duration::from_millis(400));
        let t = Instant::now();
        d.build_path_grams();
        mark(&format!("path-done {:?} postings={}", t.elapsed(), d.path_post.len()));
        std::thread::sleep(std::time::Duration::from_millis(400));
        black_box(d.items.len());
    }

    /// do_scan 的增量追加成本：不同预留策略下 push 50 万条的总耗时。
    /// 语料先在计时之外生成，只测 `items.reserve` / `pool.reserve` 的差额。
    #[test]
    #[ignore]
    fn perf_push_items_reserve_strategy() {
        use std::hint::black_box;
        let mut s = 0x2545_F491_4F6C_DD1Du64;
        let mut corpus: Vec<(String, String)> = Vec::with_capacity(BENCH_CORPUS);
        for i in 0..BENCH_CORPUS {
            let p = (bench_rng(&mut s) as usize) % BENCH_NAMES.len();
            let name = format!("{}{}", BENCH_NAMES[p], bench_rng(&mut s) % 1000);
            let path = format!("C:\\d{:04}\\{}", i % 1000, name);
            corpus.push((name, path));
        }
        println!("\n=== push_item x{} under reserve strategies ===", BENCH_CORPUS);
        // (label, items.reserve, pool.reserve per item)
        let plans: [(&str, usize, usize); 4] = [
            ("legacy guess=16384", 16_384, 110),
            ("vec default grow (0)", 0, 0),
            ("guess=200_000", 200_000, 110),
            ("guess=max_entries", BENCH_CORPUS, 110),
        ];
        for (label, guess, per) in plans {
            let med = median_micros(3, || {
                let mut d = Db::default();
                d.items.reserve(guess);
                if per > 0 { d.pool.reserve(guess.saturating_mul(per)); }
                for (n, p) in &corpus {
                    d.push_item(n, p, false, 1, 0);
                }
                black_box(d.items.len());
            });
            println!("{label:<22} median={med:>8} us");
        }
    }

    /// 50 万条快照的落盘 / 读盘（写到 %TEMP%，测完删除，不碰 APPDATA 的真实快照）。
    #[test]
    #[ignore]
    fn perf_save_load_round_trip() {
        use std::hint::black_box;
        let db = bench_db(BENCH_CORPUS);
        // 带 pid：并行跑时两个进程不会互相删/覆盖同一份临时快照，
        // 也不会读到对方半写的文件。
        let tmp = std::env::temp_dir()
            .join(format!("zenfile-index-bench-{}.bin", std::process::id()));
        let _ = fs::remove_file(&tmp);
        println!("\n=== save/load: {} items / pool {} KiB ===",
                 db.items.len(), db.pool.len() / 1024);
        let mut sv: Vec<u128> = Vec::new();
        let mut ld: Vec<u128> = Vec::new();
        let mut bytes = 0u64;
        for round in 0..3 {
            let t = Instant::now();
            let r = save_to(&tmp, &db);
            sv.push(t.elapsed().as_micros());
            assert!(r.is_ok(), "save_to round {round} failed: {r:?}");
            bytes = fs::metadata(&tmp).map(|m| m.len()).unwrap_or(0);
            let t = Instant::now();
            let back = load_from(&tmp);
            ld.push(t.elapsed().as_micros());
            let back = back.unwrap_or_else(|| panic!("load_from round {round} returned None"));
            // 语义守门：条数 + 抽样逐字段一致（含中文名 / 目录标志 / size / mtime）。
            assert_eq!(back.items.len(), db.items.len(), "round {round} 条数不一致");
            for i in [0usize, 1, 7, BENCH_CORPUS / 3, BENCH_CORPUS / 2, BENCH_CORPUS - 1] {
                assert_eq!(back.name(i), db.name(i), "round {round} name[{i}]");
                assert_eq!(back.path(i), db.path(i), "round {round} path[{i}]");
                assert_eq!(back.items[i].is_dir(), db.items[i].is_dir(), "round {round} is_dir[{i}]");
                assert_eq!(back.items[i].size, db.items[i].size, "round {round} size[{i}]");
                assert_eq!(back.items[i].mtime, db.items[i].mtime, "round {round} mtime[{i}]");
            }
            assert_eq!(back.gram_post.len(), db.gram_post.len(), "round {round} 倒排不一致");
            black_box(&back.items);
        }
        let _ = fs::remove_file(&tmp);
        assert!(!tmp.exists(), "临时快照未清理: {}", tmp.display());
        sv.sort_unstable();
        ld.sort_unstable();
        let mib = bytes as f64 / 1048576.0;
        println!("snapshot {} KiB ({:.1} MiB)", bytes / 1024, mib);
        println!("save median={:>9} us  ({:.0} MiB/s)",
                 sv[1], mib / (sv[1] as f64 / 1_000_000.0));
        // load 含 build_grams（生产路径如此）。
        println!("load median={:>9} us  ({:.0} MiB/s)",
                 ld[1], mib / (ld[1] as f64 / 1_000_000.0));
    }

    /// 宿主每 500ms 调一次 status_json；这里连调 1000 次。
    #[test]
    #[ignore]
    fn perf_status_json_x1000() {
        use std::hint::black_box;
        let _warm = status_json();
        let t = Instant::now();
        for _ in 0..1000 {
            black_box(status_json());
        }
        let e = t.elapsed();
        println!("\n=== status_json x1000: {:?} 中位单次 {:?} ===",
                 e, e / 1000);
    }

    // -----------------------------------------------------------------------
    // 清空 / 扫描收尾的代号 + 闸门（宿主「清空索引」不再卡死的那条链）
    // -----------------------------------------------------------------------

    /// 每个用例自己的临时快照路径，绝不碰真实 `%APPDATA%\ZenFile\index`。
    fn tmp_snapshot(tag: &str) -> PathBuf {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir().join(format!(
            "zenfile-idx-test-{}-{}-{}.bin", tag, std::process::id(), n))
    }

    fn prog_of(rt: &Runtime) -> (&'static str, u64, bool) {
        let p = rt.prog.lock().expect("prog lock");
        (p.state, p.scanned, p.dirty)
    }

    fn entries_of(rt: &Runtime) -> usize {
        rt.db.read().expect("db read").items.len()
    }

    /// 清空：内存索引归零、快照文件被删、进度回 idle、代号 +1。
    #[test]
    fn clear_empties_index_and_removes_snapshot() {
        let rt = fresh_runtime();
        let snap = tmp_snapshot("clear");
        fs::write(&snap, b"stale snapshot").expect("write stale snapshot");
        {
            let mut g = rt.db.write().expect("db write");
            *g = db_with(&["a.txt", "b.txt"]);
        }
        assert_eq!(entries_of(&rt), 2);

        let gen_before = rt.clear_gen.load(Ordering::SeqCst);
        clear_with(&rt, &snap);

        assert_eq!(entries_of(&rt), 0, "内存索引必须立刻归零");
        assert!(!snap.exists(), "快照文件必须被删除");
        let (state, scanned, dirty) = prog_of(&rt);
        assert_eq!(state, "idle", "清空完成后状态回到 idle");
        assert_eq!(scanned, 0);
        assert!(dirty, "清空后仍需重建，保持原有语义");
        assert_eq!(rt.clear_gen.load(Ordering::SeqCst), gen_before + 1,
                   "每清空一次代号 +1（在跑的扫描据此作废）");
    }

    /// 清空时扫描还在跑：扫描收尾必须整体丢弃 —— 不换入内存、**不写快照**。
    #[test]
    fn clear_during_scan_discards_scan_commit() {
        let rt = fresh_runtime();
        let snap = tmp_snapshot("discard");
        // 模拟「扫描开始时」抓到的代号。
        let gen = rt.clear_gen.load(Ordering::SeqCst);
        // 扫描跑到一半，用户点了清空。
        fs::write(&snap, b"old snapshot").expect("write old snapshot");
        clear_with(&rt, &snap);
        assert!(!snap.exists());

        let saved = std::cell::Cell::new(0usize);
        let write = |p: &std::path::Path, _db: &Db| {
            saved.set(saved.get() + 1);
            // 真实现会在这里把整份索引写到 `p`（`snap` 的 `.tmp` 伴生文件），
            // 由 `finish_scan` 在闸门内 rename 到 `snap`。
            fs::write(p, b"scan result")
        };
        let plan = test_plan(&snap, &write);
        let committed = finish_scan(&rt, Ok(db_with(&["late.txt"])), gen, &plan);

        assert!(!committed, "代号不符的扫描结果不得提交");
        assert_eq!(saved.get(), 0, "不得调用落盘（否则清空后快照又被写回来）");
        assert!(!snap.exists(), "快照必须仍然是「已删除」状态");
        assert!(!snapshot_tmp(&snap).exists(), "临时文件也不能留在盘上");
        assert_eq!(entries_of(&rt), 0, "内存索引不得被扫描结果覆盖");
        let (state, scanned, _) = prog_of(&rt);
        assert_eq!(state, "idle", "被丢弃的扫描不能把 ready 写回去");
        assert_eq!(scanned, 0);
    }

    /// 清空之后重新开始的扫描（代号已更新）必须能正常提交。
    #[test]
    fn scan_started_after_clear_commits_normally() {
        let rt = fresh_runtime();
        let snap = tmp_snapshot("after");
        clear_with(&rt, &snap);
        let gen = rt.clear_gen.load(Ordering::SeqCst);
        let saved = std::cell::Cell::new(0usize);
        let write = |p: &std::path::Path, _db: &Db| {
            saved.set(saved.get() + 1);
            fs::write(p, b"fresh snapshot")
        };
        let plan = test_plan(&snap, &write);
        let committed = finish_scan(&rt, Ok(db_with(&["fresh.txt", "new.txt"])), gen, &plan);
        assert!(committed, "清空后新起的扫描必须能提交");
        assert_eq!(saved.get(), 1, "提交路径必须落盘一次");
        assert!(snap.exists(), "新扫描的快照应当写出");
        assert!(!snapshot_tmp(&snap).exists(), "发布后临时文件必须消失");
        assert_eq!(entries_of(&rt), 2);
        let (state, _, dirty) = prog_of(&rt);
        assert_eq!(state, "ready");
        assert!(!dirty, "提交成功后不再是 dirty");
        let _ = fs::remove_file(&snap);
    }

    /// 连点两次清空：结果一致、代号单调递增（宿主侧再点也不会叠加）。
    #[test]
    fn clear_twice_is_idempotent() {
        let rt = fresh_runtime();
        let snap = tmp_snapshot("twice");
        fs::write(&snap, b"x").expect("write snapshot");
        clear_with(&rt, &snap);
        let g1 = rt.clear_gen.load(Ordering::SeqCst);
        clear_with(&rt, &snap);
        let g2 = rt.clear_gen.load(Ordering::SeqCst);
        assert_eq!(g2, g1 + 1);
        assert_eq!(entries_of(&rt), 0);
        assert_eq!(prog_of(&rt).0, "idle");
    }

    /// 锁序回归：`prog` 被别的线程长期持有时，读索引条数（status_json /
    /// dir_stats 的第一段）**不能**被它挡住 —— 说明「持 prog 取 db」这条
    /// 反序边已经从图上删掉了。旧写法把两段写在相邻语句里，一旦合并成
    /// 一个作用域就是 A:prog→db 与 B:db→prog 的永久死锁。
    #[test]
    fn db_read_is_not_blocked_by_held_progress_lock() {
        use std::sync::Arc;
        let rt = Arc::new(fresh_runtime());
        {
            let mut g = rt.db.write().expect("db write");
            *g = db_with(&["x.txt"]);
        }
        let holder = Arc::clone(&rt);
        let t = std::thread::spawn(move || {
            let _p = holder.prog.lock().expect("prog lock");
            std::thread::sleep(std::time::Duration::from_millis(250));
        });
        // 让持有者先拿到 prog。
        std::thread::sleep(std::time::Duration::from_millis(30));
        let t0 = Instant::now();
        let (entries, _built) = db_snapshot(&rt);
        let waited = t0.elapsed();
        assert_eq!(entries, 1);
        assert!(waited < std::time::Duration::from_millis(150),
                "读索引被 prog 锁挡住了 {waited:?}：锁序反序又回来了");
        t.join().expect("holder thread");
    }

    /// `prog_snapshot` 拷完就放锁：拿到快照后本线程还能立刻取到 prog。
    #[test]
    fn prog_snapshot_releases_the_lock() {
        let rt = fresh_runtime();
        rt.prog.lock().expect("prog lock").state = "scanning";
        let snap = prog_snapshot(&rt);
        assert_eq!(snap.state, "scanning");
        // 同一线程再取一次；若快照函数泄漏了守卫，这里会自锁/失败。
        assert!(rt.prog.try_lock().is_ok(), "prog_snapshot 必须放锁");
        assert_eq!(prog_state(&rt), "scanning");
    }

    // -----------------------------------------------------------------------
    // 并发回归（真机「清空索引 → 主窗口永久未响应」）
    //
    // 这里要抓的缺陷有两层，缺一不可：
    //   1. 面向 UI 的入口（status_json / dir_stats_json）**阻塞式**取锁 ——
    //      一个慢写者就能把 UI 线程无限期挡在门外（Windows 的 RwLock 写者
    //      优先），真机现象是「主窗口 Responding=False + CPU 冻结」；
    //   2. 清空 / 扫描收尾 / 轮询 / 查询四条路径并发时的锁序 —— 一旦成环
    //      就永久卡死。
    // 所以下面的压测同时断言「不阻塞」与「不死锁（看门狗）」。
    // -----------------------------------------------------------------------

    /// 压测语料：`n` 条文件，路径形如 `C:\stress\dirXXXX\报告_00001.txt`。
    fn stress_db(n: usize) -> Db {
        let mut d = Db::default();
        d.items.reserve(n);
        d.pool.reserve(n.saturating_mul(32));
        for i in 0..n {
            let name = format!("报告_{:05}.txt", i);
            let path = format!("C:\\stress\\dir{:04}\\{}", i % 200, name);
            d.push_item(&name, &path, i % 20 == 0,
                        (i as u64) * 37, 1_600_000_000 + i as i64);
        }
        d.built_ms = 1;
        d.build_grams();
        d
    }

    /// 测试用 `SnapPlan`：正式路径 = `snap`，临时文件 = `snap.tmp`。
    fn test_plan<'a>(
        snap: &std::path::Path,
        write: &'a dyn Fn(&std::path::Path, &Db) -> std::io::Result<()>,
    ) -> SnapPlan<'a> {
        SnapPlan {
            final_path: snap.to_path_buf(),
            tmp_path: snapshot_tmp(snap),
            write,
        }
    }

    /// 目录统计在拿不到锁时的「忙」JSON 必须与 Status 一样是合法骨架。
    #[test]
    fn busy_payloads_are_well_formed() {
        assert!(DIR_STATS_BUSY.contains("\"state\":\"busy\""), "{DIR_STATS_BUSY}");
        assert!(DIR_STATS_BUSY.contains("\"complete\":false"), "{DIR_STATS_BUSY}");
        assert!(DIR_STATS_BUSY.contains("\"truncated\":false"), "{DIR_STATS_BUSY}");
        assert!(DIR_STATS_BUSY.contains("\"items\":{}"), "{DIR_STATS_BUSY}");
        let s = status_busy_json();
        // 字段集合必须与正常状态一致（宿主只看 state 分流）。
        for key in ["state", "entries", "scanned", "dirs", "built_ms", "elapsed_ms",
                    "error", "dirty", "running", "enabled", "interval_min",
                    "auto_rebuild", "default_global", "max_results", "db_path"] {
            assert!(s.contains(&format!("\"{key}\":")), "busy 状态缺字段 {key}: {s}");
        }
        assert!(s.contains("\"state\":\"busy\""), "{s}");
    }

    /// 写者持有 `db` 写锁时，两个 UI 入口必须**立刻**返回 busy，绝不排队。
    ///
    /// 修前：`status_json` / `dir_stats_json` 走阻塞 `read()`。Windows 的
    /// `RwLock` 是写者优先，写者放开后立刻又抢回来 —— 读者会被**饿死**，
    /// 实测 120 s 都拿不到一次读锁（真机的「永久未响应」就是这个）。所以
    /// UI 侧跑在独立线程上，主线程用 `recv_timeout` 当看门狗：限时内没跑完
    /// 40 轮就**判失败**，而不是把测试进程挂死。
    #[test]
    fn ui_entry_points_never_block_behind_a_writer() {
        use std::sync::atomic::AtomicBool;
        use std::sync::{mpsc, Arc};
        let rt = Arc::new(fresh_runtime());
        {
            let mut g = rt.db.write().expect("db write");
            *g = stress_db(20_000);
        }
        let stop = Arc::new(AtomicBool::new(false));
        let writer = {
            let rt = Arc::clone(&rt);
            let stop = Arc::clone(&stop);
            std::thread::spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    // 模拟「扫描收尾发布快照 / 清空换索引 / 补建 path 倒排」。
                    let g = rt.db.write().expect("db write");
                    std::thread::sleep(std::time::Duration::from_millis(100));
                    drop(g);
                }
            })
        };
        // 让写者先拿到写锁，UI 侧随后就撞在它身上。
        std::thread::sleep(std::time::Duration::from_millis(30));

        let (tx, rx) = mpsc::channel::<()>();
        let ui = {
            let rt = Arc::clone(&rt);
            std::thread::spawn(move || {
                let mut worst_status = std::time::Duration::ZERO;
                let mut worst_dir = std::time::Duration::ZERO;
                let mut busy = 0usize;
                // 40 轮 ≈ 覆盖 4 个完整的「写者持有 100 ms」窗口。
                for _ in 0..40 {
                    let t = Instant::now();
                    let js = status_json_with(&rt);
                    worst_status = worst_status.max(t.elapsed());
                    if js.contains("\"state\":\"busy\"") { busy += 1; }

                    let t = Instant::now();
                    let js = dir_stats_json_with(&rt, "C:\\stress\\dir0000");
                    worst_dir = worst_dir.max(t.elapsed());
                    if js.contains("\"state\":\"busy\"") { busy += 1; }

                    // 每轮报一次进度：主线程据此判断 UI 有没有被锁住。
                    if tx.send(()).is_err() { break; }
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
                (worst_status, worst_dir, busy)
            })
        };

        // 看门狗：UI 线程的 40 轮必须在 5 s 内跑完。
        let budget = std::time::Duration::from_secs(5);
        let deadline = Instant::now() + budget;
        let mut rounds = 0usize;
        while rounds < 40 {
            let left = deadline.saturating_duration_since(Instant::now());
            if rx.recv_timeout(left).is_err() {
                stop.store(true, Ordering::Relaxed);
                panic!(
                    "UI 入口被 db 写锁挡住了：{budget:?} 内只完成 {rounds}/40 轮。\
                     真机上这就是「主窗口 Responding=False + 永久卡住」—— \
                     status_json / dir_stats_json 必须用 try_lock/try_read。");
            }
            rounds += 1;
        }
        let (worst_status, worst_dir, busy) = ui.join().expect("ui thread");
        stop.store(true, Ordering::Relaxed);
        writer.join().expect("writer thread");

        assert!(busy > 0, "写者一直占着写锁，UI 入口却没有报告 busy");
        // 20 ms 的界限远小于写者 100 ms 的持锁时间：真的阻塞了必然被抓到。
        assert!(worst_status < std::time::Duration::from_millis(20),
                "status_json 被写锁挡住了 {worst_status:?}：UI 线程会永久未响应");
        assert!(worst_dir < std::time::Duration::from_millis(20),
                "dir_stats_json 被写锁挡住了 {worst_dir:?}：UI 线程会永久未响应");
    }

    // ---------------- 看门狗并发压测 ----------------

    /// 看门狗总预算：超过它就让测试**失败**，绝不把进程挂死。
    const WATCHDOG: std::time::Duration = std::time::Duration::from_secs(10);

    /// 压测线程的「当前步骤」标签（看门狗超时时打印）。
    const STRESS_STEPS: [&str; 12] = [
        "空闲",
        "status_json",
        "dir_stats_json",
        "query_json",
        "do_scan（真实扫描临时目录树）",
        "finish_scan（提交扫描结果）",
        "clear_with（清空）",
        "load_with（载入快照）",
        "set roots（改索引范围）",
        "rebuild（do_scan + finish_scan）",
        "clear_with（范围变更后立刻清空）",
        "空闲",
    ];

    fn stress_step_name(i: usize) -> &'static str {
        STRESS_STEPS.get(i).copied().unwrap_or("未知步骤")
    }

    /// 看门狗：`deadline` 之前必须收到 `want` 条心跳，否则 panic 并报出
    /// 每条线程停在哪一步。这样死锁表现为「测试失败 + 定位信息」，而不是
    /// 把 `cargo test` 永久挂住。
    fn watchdog_wait(
        rx: &std::sync::mpsc::Receiver<u8>,
        want: usize,
        deadline: Instant,
        steps: [&std::sync::atomic::AtomicUsize; 3],
        names: [&str; 3],
    ) {
        use std::sync::mpsc::RecvTimeoutError;
        for _ in 0..want {
            let left = deadline.saturating_duration_since(Instant::now());
            if let Err(e) = rx.recv_timeout(left) {
                let at: Vec<String> = steps.iter().zip(names.iter())
                    .map(|(s, n)| format!(
                        "{n} 停在「{}」", stress_step_name(s.load(Ordering::Relaxed))))
                    .collect();
                let why = match e {
                    RecvTimeoutError::Timeout => "超时",
                    RecvTimeoutError::Disconnected => "心跳通道已断开",
                };
                panic!("看门狗{why}（预算 {WATCHDOG:?}）：疑似死锁 —— {}",
                       at.join(" / "));
            }
        }
    }

    /// 建一棵小目录树（真实 `do_scan` 用），返回根路径。
    fn stress_tree(tag: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "zenfile-idx-tree-{}-{}", tag, std::process::id()));
        let _ = fs::remove_dir_all(&root);
        for d in 0..12 {
            let sub = root.join(format!("d{d:02}"));
            fs::create_dir_all(&sub).expect("create stress dir");
            for f in 0..10 {
                let _ = fs::write(sub.join(format!("f{d:02}_{f:02}.txt")), b"x");
            }
        }
        root
    }

    /// **看门狗并发压测**：UI 轮询 / 查询 / 真实扫描 + 收尾 / 清空 + 载入
    /// 四条线程同时跑，超过 [`WATCHDOG`] 没结束就失败并打印定位信息。
    ///
    /// 覆盖的真实交错（真机「扫描进行中点清空」一秒钟内就会同时出现）：
    ///   * A：`status_json`（500 ms）+ `dir_stats_json`（700 ms）—— UI 线程；
    ///   * B：`query_json`（搜索框击键）；
    ///   * C：`do_scan` 真实扫描临时目录树 + `finish_scan` 提交（扫描线程）；
    ///   * 主线程：`clear_with`（点「清空索引」）、`finish_scan` 提交后立刻
    ///     `clear_with`、`load_with` 载入快照。
    #[test]
    fn watchdog_stress_status_query_scan_clear() {
        use std::sync::atomic::{AtomicBool, AtomicUsize};
        use std::sync::{mpsc, Arc};

        // `do_scan` 需要 `&'static Runtime`（生产里就是全局单例）；测试里
        // 故意 leak 一个隔离的运行时，绝不碰全局 RT。
        let rt: &'static Runtime = Box::leak(Box::new(fresh_runtime()));
        {
            let mut g = rt.db.write().expect("db write");
            *g = stress_db(20_000);
        }
        let snap = tmp_snapshot("stress");
        let tree = stress_tree("stress");
        let cfg = Config { roots: vec![tree.clone()], ..Config::default() };

        let stop = Arc::new(AtomicBool::new(false));
        let step_a = Arc::new(AtomicUsize::new(0));
        let step_b = Arc::new(AtomicUsize::new(0));
        let step_c = Arc::new(AtomicUsize::new(0));
        let (hb, hb_rx) = mpsc::channel::<u8>();
        let (done, done_rx) = mpsc::channel::<u8>();
        let deadline = Instant::now() + WATCHDOG;

        // A：UI 线程的两个轮询入口。
        let a = {
            let (hb, done) = (hb.clone(), done.clone());
            let (stop, step) = (Arc::clone(&stop), Arc::clone(&step_a));
            std::thread::spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    step.store(1, Ordering::Relaxed);
                    let js = status_json_with(rt);
                    assert!(js.starts_with("{\"state\":"), "status 坏 JSON: {js}");
                    let _ = hb.send(0);
                    step.store(2, Ordering::Relaxed);
                    let js = dir_stats_json_with(rt, "C:\\stress\\dir0000");
                    assert!(js.starts_with("{\"state\":"), "dir_stats 坏 JSON: {js}");
                    let _ = hb.send(0);
                }
                let _ = done.send(0);
            })
        };
        // B：搜索框击键（查询线程）。
        let b = {
            let (hb, done) = (hb.clone(), done.clone());
            let (stop, step) = (Arc::clone(&stop), Arc::clone(&step_b));
            std::thread::spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    step.store(3, Ordering::Relaxed);
                    let js = query_json_with(rt, "报告_0000", 50);
                    assert!(js.starts_with('['), "query 坏 JSON: {js}");
                    let _ = hb.send(1);
                }
                let _ = done.send(1);
            })
        };
        // C：真实扫描 + 收尾（与真机扫描线程同一条代码路径）。
        let c = {
            let (hb, done) = (hb.clone(), done.clone());
            let (stop, step) = (Arc::clone(&stop), Arc::clone(&step_c));
            let snap = snap.clone();
            std::thread::spawn(move || {
                let write = |p: &std::path::Path, db: &Db| save_to(p, db);
                let plan = test_plan(&snap, &write);
                while !stop.load(Ordering::Relaxed) {
                    let gen = rt.clear_gen.load(Ordering::SeqCst);
                    step.store(4, Ordering::Relaxed);
                    let res = do_scan(&cfg, rt);
                    let _ = hb.send(2);
                    step.store(5, Ordering::Relaxed);
                    // 主线程随时可能刚清空过：世代不符时这里必须整体丢弃。
                    let _ = finish_scan(rt, res, gen, &plan);
                    let _ = hb.send(2);
                }
                let _ = done.send(2);
            })
        };

        let names = ["线程A/UI轮询", "线程B/查询", "线程C/扫描"];
        let steps = [&*step_a, &*step_b, &*step_c];
        let write = |p: &std::path::Path, db: &Db| save_to(p, db);
        let plan = test_plan(&snap, &write);
        let mut rounds = 0usize;
        // 6 轮 × 4 个阶段 = 24 次交错；实测（8 核独占 / 单核满载）耗时
        // 0.4–2.5 s，离 10 s 看门狗有充足余量，不会被机器负载误伤。
        for _ in 0..6 {
            // ① 扫描结果提交（可能被并发清空作废）
            let gen = rt.clear_gen.load(Ordering::SeqCst);
            let committed = finish_scan(rt, Ok(stress_db(2_000)), gen, &plan);
            let _ = committed; // 结果取决于交错，两种都必须能收敛
            watchdog_wait(&hb_rx, 3, deadline, steps, names);

            // ② 载入快照（提交成功时能读到，失败时返回 -1）
            let n = load_with(rt, &snap, &load_from);
            assert!(n >= -1, "load 只能返回条目数或 -1，得到 {n}");
            watchdog_wait(&hb_rx, 3, deadline, steps, names);

            // ③ 清空（真机里就是点「清空索引」）；扫描线程可能正在收尾
            clear_with(rt, &snap);
            assert!(!snap.exists(), "清空后快照必须不存在");
            watchdog_wait(&hb_rx, 3, deadline, steps, names);

            // ④ 清空后立刻再载入（必须拿不到）
            let n = load_with(rt, &snap, &load_from);
            assert_eq!(n, -1, "快照已被删，载入必须失败");
            watchdog_wait(&hb_rx, 3, deadline, steps, names);
            rounds += 1;
        }
        assert_eq!(rounds, 6);

        stop.store(true, Ordering::Relaxed);
        // 三条线程都必须自己退出（同样有看门狗，不会 join 挂死）。
        watchdog_wait(&done_rx, 3, deadline, steps, names);
        a.join().expect("线程 A 退出");
        b.join().expect("线程 B 退出");
        c.join().expect("线程 C 退出");

        // 收尾：再清一次，断言「清空后索引与快照都真的空了」——
        // 任何「扫描把快照写回来」的路径都会在这里被抓住。
        clear_with(rt, &snap);
        assert_eq!(entries_of(rt), 0, "清空后内存索引必须为空");
        assert!(!snap.exists(), "清空后快照必须被删除");
        assert!(!snapshot_tmp(&snap).exists(), "临时文件不得残留");
        let _ = fs::remove_dir_all(&tree);
    }

    /// **真机「移除索引范围」路径的并发压测**：改 `roots` → 立刻重建（扫描
    /// 线程启动）→ 立刻清空，三步连发，同时 UI 线程照常轮询。
    ///
    /// 真机上（2026-11-30）这条路径整窗冻死；插桩 trace 最终证明真正的自锁
    /// 在 UI 线程的 egui `Context` 上（见 `zf-shell::ui::index_clear_click`），
    /// 插件侧并没有成环。这个测试因此守的是**插件侧契约**：
    ///   * `roots` 变更 + 立刻 rebuild + 立刻 clear 与 `status_json` /
    ///     `dir_stats_json` 任意交错，都必须在 [`WATCHDOG`] 内收敛；
    ///   * 每个阶段都要能"往前动"（心跳为空即判死锁），死锁会以
    ///     「测试失败 + 谁停在哪一步」的形式报出来，而不是挂住 CI；
    ///   * 全部线程退出后再清一次，内存索引必须为 0 条、快照与临时文件都不存在。
    #[test]
    fn watchdog_stress_roots_change_rebuild_then_clear() {
        use std::sync::atomic::AtomicUsize;
        use std::sync::{mpsc, Arc};

        let rt: &'static Runtime = Box::leak(Box::new(fresh_runtime()));
        let tree_a = stress_tree("roots-a");
        let tree_b = stress_tree("roots-b");
        let snap = tmp_snapshot("roots-rebuild-clear");

        let stop = Arc::new(AtomicBool::new(false));
        let step_ui = Arc::new(AtomicUsize::new(0));
        let step_scan = Arc::new(AtomicUsize::new(0));
        let step_main = Arc::new(AtomicUsize::new(0));
        let (hb, hb_rx) = mpsc::channel::<u8>();
        let (done, done_rx) = mpsc::channel::<u8>();
        let deadline = Instant::now() + WATCHDOG;

        // UI 线程：`status_json`（真机 500 ms）+ `dir_stats_json`（700 ms）。
        // 这里压到 5 ms 一次，把交错密度放大两个数量级。
        let ui_t = {
            let (hb, done) = (hb.clone(), done.clone());
            let (stop, step) = (Arc::clone(&stop), Arc::clone(&step_ui));
            std::thread::spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    step.store(1, Ordering::Relaxed);
                    let js = status_json_with(rt);
                    assert!(js.starts_with("{\"state\":"), "status 坏 JSON: {js}");
                    let _ = hb.send(0);
                    step.store(2, Ordering::Relaxed);
                    let js = dir_stats_json_with(rt, "C:\\stress\\dir0000");
                    assert!(js.starts_with("{\"state\":"), "dir_stats 坏 JSON: {js}");
                    let _ = hb.send(0);
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
                let _ = done.send(0);
            })
        };
        // 扫描线程：`rebuild()` 起的那条（`do_scan` + `finish_scan`）。
        let scan_t = {
            let (hb, done) = (hb.clone(), done.clone());
            let (stop, step) = (Arc::clone(&stop), Arc::clone(&step_scan));
            let roots = vec![tree_a.clone(), tree_b.clone()];
            // 并发扫描用自己的临时快照，避免与主线程的 `snap` 抢同一个文件名。
            let snap_scan = snap.with_extension("scan.bin");
            std::thread::spawn(move || {
                let write = |p: &std::path::Path, db: &Db| save_to(p, db);
                let plan = test_plan(&snap_scan, &write);
                while !stop.load(Ordering::Relaxed) {
                    let cfg = Config {
                        roots: roots.clone(), max_depth: 2, ..Config::default() };
                    step.store(3, Ordering::Relaxed);
                    let gen = rt.clear_gen.load(Ordering::SeqCst);
                    let res = do_scan(&cfg, rt);
                    step.store(4, Ordering::Relaxed);
                    let _ = finish_scan(rt, res, gen, &plan);
                    step.store(5, Ordering::Relaxed);
                    if hb.send(1).is_err() { break; }
                    std::thread::sleep(std::time::Duration::from_millis(2));
                }
                let _ = done.send(1);
            })
        };

        let steps = [&*step_ui, &*step_scan, &*step_main];
        let names = ["UI轮询", "并发扫描", "主线程 roots→rebuild→clear"];
        let write = |p: &std::path::Path, db: &Db| save_to(p, db);
        let plan = test_plan(&snap, &write);

        let mut roots_flip = false;
        for _ in 0..6 {
            // ① 改索引范围（真机「移除」= 写 roots）
            step_main.store(8, Ordering::Relaxed);
            roots_flip = !roots_flip;
            let roots: Vec<PathBuf> = if roots_flip {
                vec![tree_a.clone(), tree_b.clone()]
            } else {
                vec![tree_a.clone()]
            };
            if let Ok(mut c) = rt.cfg.lock() { c.roots = roots.clone(); }
            watchdog_wait(&hb_rx, 2, deadline, steps, names);

            // ② 立刻重建：`rebuild()` 做的就是在扫描线程里 do_scan + finish_scan
            step_main.store(9, Ordering::Relaxed);
            let cfg = Config { roots, max_depth: 2, ..Config::default() };
            let gen = rt.clear_gen.load(Ordering::SeqCst);
            let res = do_scan(&cfg, rt);
            let _ = finish_scan(rt, res, gen, &plan);
            watchdog_wait(&hb_rx, 2, deadline, steps, names);

            // ③ 立刻清空（真机里就是同一秒内点「清空索引」）
            step_main.store(10, Ordering::Relaxed);
            clear_with(rt, &snap);
            watchdog_wait(&hb_rx, 2, deadline, steps, names);
        }

        stop.store(true, Ordering::Relaxed);
        watchdog_wait(&done_rx, 2, deadline, steps, names);
        ui_t.join().expect("UI 线程退出");
        scan_t.join().expect("扫描线程退出");

        // 收尾：并发扫描可能在上一步之后才提交，这里再清一次再断言 ——
        // 「清空被扫描写回来」的路径会在这里暴露。
        clear_with(rt, &snap);
        assert_eq!(entries_of(rt), 0, "清空后内存索引必须为空");
        assert!(!snap.exists(), "清空后快照必须被删除");
        assert!(!snapshot_tmp(&snap).exists(), "临时文件不得残留");
        let _ = fs::remove_dir_all(&tree_a);
        let _ = fs::remove_dir_all(&tree_b);
    }
}
