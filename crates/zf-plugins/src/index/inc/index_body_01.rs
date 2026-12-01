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

