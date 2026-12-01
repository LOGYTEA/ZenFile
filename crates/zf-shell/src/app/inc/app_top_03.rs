fn restorable_path(path: &Path) -> bool {
    restorable_path_with_probe(path, |path| path.is_dir())
}

fn persisted_startup_paths<'a>(paths: impl IntoIterator<Item = &'a str>) -> Vec<PathBuf> {
    paths.into_iter()
        .map(PathBuf::from)
        .filter(|path| restorable_path(path))
        .take(8)
        .collect()
}

fn persistable_path(path: &Path) -> bool {
    !crate::cloud::path::malformed_cloud_namespace(path)
}

/// 「曲线」页：切换一条指标曲线的显示。返回配置是否真的变了。
///
/// `series` 越界（历史配置 / 手工改坏的数据）直接忽略；只剩最后一条时不允许
/// 关闭——文件操作窗一条曲线都不画就失去了这张图的意义，UI 上另有一条状态行
/// 把这条保底规则写出来，免得用户以为开关失灵。
fn opchart_toggle(cfg: &mut crate::opchart::OpChartCfg, series: u8) -> bool {
    let Some(s) = crate::opchart::Series::from_index(series as usize) else { return false };
    // 用「启用位有没有真的变」判定结果，而不是「调用是否发生」：关最后一条时
    // `set_on` 会静静地拒绝，这里若一律报「改过了」，就会白写一次状态文件。
    let before = cfg.active;
    cfg.set_on(s, !cfg.on(s));
    if cfg.active == 0 {
        // `set_on` 自己已经保证至少一条；这里再兜一层，改动并行代码时就算
        // 那条规则被弄丢，也只会「关不掉」，不会让整张图空掉。
        cfg.set_on(s, true);
    }
    cfg.active != before
}

/// 「曲线」页：把一条曲线的颜色循环到调色板的下一个槽位。返回配置是否变了。
///
/// 调色板固定 8 格，`cycle_color` 只在「没被其它曲线占用」的槽之间走，因此
/// 换色只可能落在合法槽位上，不需要额外的越界检查。
fn opchart_cycle_color(cfg: &mut crate::opchart::OpChartCfg, series: u8) -> bool {
    let Some(s) = crate::opchart::Series::from_index(series as usize) else { return false };
    // 与 `opchart_toggle` 一样按前后状态判定：颜色真的挪了才置 `dirty`，
    // 否则就是白写一次状态文件。
    let before = *cfg;
    cfg.cycle_color(s);
    *cfg != before
}

/// 「曲线」页：曲线选择与配色一起恢复出厂默认（速度 + 硬盘读取 + 硬盘写入）。
///
/// 与另外两个动作同样返回「配置是否变了」，这样 `apply_one` 里三个分支写法
/// 一致，也便于单测直接覆盖 App 真正调用的这段代码；本来就是默认值时不该
/// 白写一次状态文件。
fn opchart_reset(cfg: &mut crate::opchart::OpChartCfg) -> bool {
    let before = *cfg;
    cfg.reset();
    *cfg != before
}

fn filesystem_watch_allowed(path: &Path) -> bool {
    !crate::cloud::path::cloud_namespace_candidate(path)
}

fn watch_result_is_current(current_generation: u64, result_generation: u64) -> bool {
    current_generation == result_generation
}

fn is_direct_parent(child: &Path, parent: &Path) -> bool {
    child.parent() == Some(parent)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CloudLogoutGate {
    Open,
    SavePending,
    Unavailable,
}

fn cloud_logout_gate(
    provider: &str,
    store_job: Option<&crate::cloud::ui::CloudSessionJob>,
    logout_jobs: &HashMap<String, crate::cloud::ui::CloudSessionJob>,
) -> CloudLogoutGate {
    if !crate::cloud::ui::is_known_provider(provider) || logout_jobs.contains_key(provider) {
        CloudLogoutGate::Unavailable
    } else if crate::cloud::ui::pending_save_provider(store_job, provider) {
        CloudLogoutGate::SavePending
    } else {
        CloudLogoutGate::Open
    }
}

fn cloud_logout_blocks_clicks(ui: &crate::cloud::ui::CloudUiState) -> bool {
    ui.logout_confirm.is_some()
}

fn request_cloud_logout(
    ui: &mut crate::cloud::ui::CloudUiState,
    store_job: Option<&crate::cloud::ui::CloudSessionJob>,
    logout_jobs: &HashMap<String, crate::cloud::ui::CloudSessionJob>,
    provider: &str,
) -> CloudLogoutGate {
    let gate = cloud_logout_gate(provider, store_job, logout_jobs);
    if gate == CloudLogoutGate::Open {
        ui.request_logout(provider);
    }
    gate
}

fn begin_confirmed_cloud_logout(
    manager: Arc<crate::cloud::CloudManager>,
    ui: &mut crate::cloud::ui::CloudUiState,
    store_job: Option<&crate::cloud::ui::CloudSessionJob>,
    logout_jobs: &mut HashMap<String, crate::cloud::ui::CloudSessionJob>,
    provider: String,
) -> bool {
    if cloud_logout_gate(&provider, store_job, logout_jobs) != CloudLogoutGate::Open {
        return false;
    }
    let Some(provider) = ui.confirm_logout(&provider) else {
        return false;
    };
    let job = crate::cloud::ui::spawn_clear_session(manager, provider.clone());
    logout_jobs.insert(provider, job);
    true
}

fn require_hot_window_guard(
    hwnd: isize,
    hot_mode: bool,
) -> eframe::Result<Option<tray::HiddenWindowGuard>> {
    if !hot_mode {
        return Ok(None);
    }
    let guard = tray::HiddenWindowGuard::new(hwnd).ok_or_else(|| {
        eframe::Error::AppCreation(Box::new(std::io::Error::other(
            "failed to install transparent hot-window visibility guard",
        )))
    })?;
    if !tray::show_transparent_hwnd(hwnd) {
        return Err(eframe::Error::AppCreation(Box::new(std::io::Error::other(
            "failed to show hot window as visible and transparent",
        ))));
    }
    Ok(Some(guard))
}

fn apply_watch_result(
    tab_id: u64,
    stamp: (u64, u64),
    complete: bool,
    baseline: bool,
    stamps: &mut HashMap<u64, (u64, u64)>,
    pending: &mut HashMap<u64, Instant>,
    now: Instant,
) {
    if baseline {
        stamps.insert(tab_id, stamp);
        pending.remove(&tab_id);
        return;
    }
    match stamps.get(&tab_id) {
        Some(old) if *old == stamp => {
            pending.remove(&tab_id);
        }
        Some(_) => {
            stamps.insert(tab_id, stamp);
            if complete {
                pending.entry(tab_id).or_insert(now);
            }
        }
        // First sighting is only a baseline. Treating it as a change made every
        // freshly opened directory reload itself once.
        None => {
            stamps.insert(tab_id, stamp);
            pending.remove(&tab_id);
        }
    }
}

fn reset_watch_baseline(
    tab_id: u64,
    stamps: &mut HashMap<u64, (u64, u64)>,
    pending: &mut HashMap<u64, Instant>,
    inflight: &mut HashMap<u64, u64>,
) {
    stamps.remove(&tab_id);
    pending.remove(&tab_id);
    inflight.remove(&tab_id);
}

// ---------------------------------------------------------------------------
// 索引子项统计：列表「大小」列的霓虹占用条 + 未索引时的扫光动画
//
// 数据来自插件 `zf_index_dir_stats`。**每次目录枚举完成后取一次，不逐帧
// 跨 FFI**：枚举推进（或换目录）才重取，扫描进行中最多 ~700ms 重取一次当前
// 目录，索引未启用 / ABI 缺符号时完全不做。
// ---------------------------------------------------------------------------

/// 缓存里保留多少个目录的子项统计（超出按最久未用淘汰）。
const INDEX_DIR_CACHE_MAX: usize = 8;
/// 这个缓存的**字节**预算 —— `docs/performance.md` 的红线是「每个缓存按字节
/// LRU 淘汰」，只按目录数封顶不算数：一个 20,000 条的大目录本身就能占几 MB。
///
/// 记账口径（推导见下面 `INDEX_CHILD_OVERHEAD` / `INDEX_LOAD_*`）：
/// 每条子项 ≈ `(名字 len + 64 B) × 1.5`，每条目录再加路径与固定头。
/// 于是：普通目录（50 条、名字 ~16 B）≈ 6 KB；2,000 条 ≈ 235 KB；
/// 插件允许的最大目录（`DIR_STATS_MAX_ITEMS` = 20,000 条）≈ 2.3 MiB。
///
/// 6 MiB 的取值依据：**至少装得下两个满额大目录**（分屏 / 来回切标签时两栏
/// 同时是大目录也不能互相挤掉，否则霓虹条会凭空消失）+ 一圈普通目录；
/// 同时把最坏情况钉死在 6 MiB（≈ 一个满额目录 2.6 倍），不随目录数 /
/// 目录大小增长。常规目录（2,000 条 ≈ 235 KB × `INDEX_DIR_CACHE_MAX` = 8
/// ≈ 1.9 MiB）其实先撞的是条数上限，字节预算只对大目录生效。
const INDEX_DIR_CACHE_BYTES: usize = 6 * 1024 * 1024;
/// 每条子项的固定开销（≈ 64 B），与 [`INDEX_LOAD_NUM`] 一起给出保守估算。
///
/// 推导（`HashMap<String, IndexChild>`，`IndexChild` = `u64 size` + `u8 state`）：
/// * `String` 头 24 B（ptr/cap/len）+ 堆上名字 `len` 字节（分配器按 16 B 取整，
///   这里不计取整的损耗，交给下面的装载因子折算吸收）；
/// * 值 `IndexChild` 16 B（`u64` + `u8` + 7 B 对齐填充）；
/// * 键值对在 hashbrown 的桶里还要一个 1 B 的控制字节，且桶数组按
///   `(24 + 16 + 1)` 的整数倍分配 —— 24 + 16 = 40，实际约 41 B/桶；
/// * 再留出「名字很短的目录」这一档的余量，取整到 64 B。
const INDEX_CHILD_OVERHEAD: usize = 64;
/// 装载因子折算的分子（配合 `INDEX_LOAD_DEN`）。
///
/// hashbrown 的桶数组按 **1 / 装载因子** 放大：即使按 7/8 的最大装载率算，
/// 每条真实条目也要摊到 ~1.14 个桶；而 `HashMap::reserve` 之后实际占用常常
/// 停在 1/2 ~ 7/8 之间，于是「每条条目摊到的桶数」可达 2 倍。取 1.5 倍是个
/// 折中：比真实最好情况保守 30%+，又不会让预算虚高到装不下东西。
const INDEX_LOAD_NUM: usize = 3;
const INDEX_LOAD_DEN: usize = 2;
/// 每条目录的固定开销（`PathBuf` 头 + `IndexDirStats` 字段 + 哈希桶）。
const INDEX_DIR_ENTRY_OVERHEAD: usize = 64;
/// 扫描进行中重取当前目录统计的最小间隔。
const INDEX_DIR_REFRESH_MS: u64 = 700;
/// 被淘汰（或被字节预算挤掉）的目录「补取一次」的最小间隔。
///
/// 缓存是有界的，一个目录随时可能被挤出去；如果只按「枚举推进」触发取数，
/// 被挤掉的目录在用户换目录之前会一直「没有数据」（霓虹条 / 扫光消失）。
/// 这里给补取设三重闸门：**同一目录 400 ms 内最多一次**、**每帧最多一个**、
/// 只在当前帧没有别的取数动作时才发起，绝不可能变成逐帧跨 FFI。
const INDEX_DIR_RETRY_MS: u64 = 400;
/// 状态栏「目录条目被截断」提示的淡出保留期（毫秒）。
///
/// 提示文本本身要留到 `anim::fade` 把 alpha 降到 0 之后才能撤：截断消失的
/// 那一帧就把文本清掉，状态栏会「啪」地少一截。`anim::SLOW`（0.15 s）走完
/// 淡出，留 600 ms 足够，也不会让过期文案在切目录后继续挂在状态栏上。
const INDEX_TRUNC_LINGER_MS: u64 = 600;

/// 一个子项（文件或目录）的索引统计。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct IndexChild {
    /// 文件字节数；目录是子树内文件字节和。
    pub size: u64,
    /// 0 = 已完整索引，1 = 索引中（扫描在跑，还没有这一条），2 = 未收录。
    pub state: u8,
}

/// 一个目录的子项统计快照（有界缓存里的一项）。
#[derive(Clone, Debug, Default)]
pub struct IndexDirStats {
    /// 最近一次写入的自增序号：淘汰时丢最小的（LRU）。
    used: u64,
    /// 这一条只是「插件正忙」的占位（`state:"busy"`），不是真数据。
    ///
    /// 占位条目只为「这一帧也别把文件画成未收录」而存在：`missing_state` 取
    /// 1（索引中 = 扫光），并且下一帧起由 `refresh_index_dir_stats` 的补取
    /// 通道（同一目录 400 ms 内最多一次）替换成真数据。
    busy: bool,
    /// 「表里没有这个名字」该当作什么状态：仅「扫描进行中」才是 1（索引中，
    /// 画扫光），ready / idle / error 都是 2（未收录，只留极淡的轨道）。
    /// idle 也按 2 处理 —— 否则没建过索引的机器上整页文件会永远在扫光。
    pub missing_state: u8,
    /// 子项名 → 统计。用 `Arc` 是为了让每帧交给 `Draw` 的只是引用计数克隆，
    /// 不用把一个几千条的目录表逐帧深拷贝一遍。
    pub children: std::sync::Arc<HashMap<String, IndexChild>>,
    /// 插件的 `items` 是否被它的上界截断（条目 20,000 条 / 字节 3 MiB 兜底）。
    ///
    /// 截断**只**表示「表是前缀」，不表示出错：已有的条目照画，缺的部分按
    /// `missing_state` 处理，绝不能把整个目录降级成「未收录」。当前可见目录
    /// 被截断时，状态栏会多一句淡入淡出的说明（见 `index_trunc_note`）。
    pub truncated: bool,
}

/// 交给 `Draw` 的「某个标签（栏位）当前目录」的索引快照。
///
/// 为什么要按标签分开：分屏时两栏是**两个不同目录**，`Draw` 里只放一张表
/// 的话，另一栏的行会拿自己目录的名字去查对面目录的表 —— 名字撞上就画错位
/// 的霓虹条，撞不上就把有索引的文件画成「未收录」。所以 App 每帧按标签 id
/// 铺一张小表（`App::index_pane_view`），`Draw` 只按栏位自己的 `tab.id` 取。
///
/// 值里全是引用计数克隆（`Arc`）+ 两个小字段，每帧重建的成本是「标签数」级。
#[derive(Clone, Debug, Default)]
pub struct IndexPaneStats {
    /// 该标签当前目录的子项表（缺数据时是共享的空表）。
    pub children: std::sync::Arc<HashMap<String, IndexChild>>,
    /// 表里没有这个名字时的状态：1 = 索引中（扫光），2 = 未收录。
    pub missing_state: u8,
    /// 该目录的条目被插件截断（只影响提示，不影响画法）。
    pub truncated: bool,
}

/// 一个标签要用的快照：`None` = 这个目录当前欠着表（被淘汰 / 还没取过）。
///
/// 缺数据时给共享空表 + `missing_state = 2`（未收录），画法与「没有索引数据」
/// 完全一致，等 `refresh_index_dir_stats` 的补取成功后再变成真数据 —— 中途
/// 不会闪成别的状态，也不会被当成错误。
fn index_pane_entry(entry: Option<&IndexDirStats>) -> IndexPaneStats {
    IndexPaneStats {
        children: match entry {
            Some(s) => std::sync::Arc::clone(&s.children),
            None => empty_index_children(),
        },
        missing_state: entry.map(|s| s.missing_state).unwrap_or(2),
        truncated: entry.map(|s| s.truncated).unwrap_or(false),
    }
}

/// 按标签铺出「每个栏位该用哪张表」。
///
/// 纯函数（只读缓存 + 一组 `(标签 id, 目录)`），单测可以直接喂两个标签两个
/// 目录，断言两栏各自拿到自己那一张 —— 这正是分屏用错表那个 bug 的回归点。
/// `App::rebuild_index_pane_view` 走的是同一个 `index_pane_entry`，所以这条
/// 单测覆盖的映射就是真机那条路径（只是它自己按 `tree` 遍历标签）。
#[cfg_attr(not(test), allow(dead_code))]
fn index_pane_stats<'a>(
    tabs: impl IntoIterator<Item = (u64, &'a Path)>,
    cache: &HashMap<PathBuf, IndexDirStats>,
) -> HashMap<u64, IndexPaneStats> {
    let mut out = HashMap::new();
    for (tab_id, dir) in tabs {
        out.insert(tab_id, index_pane_entry(cache.get(dir)));
    }
    out
}

/// 从「欠着表的可见目录」里挑一个可以补取的（`None` = 这次不补）。
///
/// 两道闸门，缺一条就会变成逐帧跨 FFI：
/// * **同一目录 `INDEX_DIR_RETRY_MS`（400 ms）内最多补一次** —— 记录在
///   `last` 里，比这个间隔老的记录先被清掉（顺带把这张表的大小钉在「最近
///   400 ms 补过的那几个目录」）；
/// * **一次调用只返回一个** —— 调用方每帧只调一次，于是每帧最多一个 FFI。
///
/// 补取失败（ABI 异常）时目录不会进缓存，仍是候选，所以要靠 400 ms 的节流兜
/// 住重试频率：单个目录最坏 2.5 次/秒，不会更密。
fn pick_index_dir_retry(
    candidates: &[PathBuf],
    last: &mut HashMap<PathBuf, Instant>,
    now: Instant,
) -> Option<PathBuf> {
    let window = Duration::from_millis(INDEX_DIR_RETRY_MS);
    last.retain(|_, at| now.saturating_duration_since(*at) < window);
    for dir in candidates {
        if last.contains_key(dir) { continue; }
        last.insert(dir.clone(), now);
        return Some(dir.clone());
    }
    None
}

/// 从 `zf_index_status` 的 JSON 里取条目数。解析失败 / 缺字段一律当 0
/// （「清空」判定用：条目数为 0 才算真的空了）。
fn index_entries(status: &str) -> u64 {
    serde_json::from_str::<serde_json::Value>(status)
        .ok()
        .and_then(|v| v.get("entries").and_then(|x| x.as_u64()))
        .unwrap_or(0)
}

/// 清空是否真的生效：状态 JSON 能解析、条目数为 0、且没有扫描在跑（否则
/// 数字可能只是「刚清空、扫描正准备写回来」的中间态）。
///
/// 纯函数，单测直接喂 JSON —— 后台线程只用它的结论，UI 不会因此阻塞。
fn index_clear_verdict(status: Option<&str>) -> bool {
    let Some(s) = status else { return false };
    // 插件报 busy（本帧拿不到锁）时它根本没说「有没有条目」，不能据此报成功。
    if index_is_busy(s) { return false; }
    let Ok(v) = serde_json::from_str::<serde_json::Value>(s) else { return false };
    // 必须**明确**给出 entries：字段缺失说明这份状态不是我们认识的格式，
    // 不能因为「取不到就当 0」而报一个假成功。
    if v.get("entries").and_then(|x| x.as_u64()).is_none() { return false; }
    let running = v.get("running").and_then(|x| x.as_bool()).unwrap_or(false);
    index_entries(s) == 0 && !running
}

/// 把一条路径并进 `;` 分隔的 `roots` 串（大小写不敏感去重）。
///
/// 返回 `None` 表示这条路径已经在范围里（或为空），调用方据此避免「选同一条
/// 根」把快照重建两遍。抽成纯函数是为了让「选择器结果只应用一次 / 不重复追加」
/// 能被单测直接覆盖，不必构造一整个 `App`。
fn push_root_unique(current: &str, add: &str) -> Option<String> {
    let add = add.trim();
    if add.is_empty() { return None; }
    let mut parts: Vec<String> = current.split(';')
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .collect();
    if parts.iter().any(|p| p.eq_ignore_ascii_case(add)) { return None; }
    parts.push(add.to_owned());
    Some(parts.join(";"))
}

/// `state:"busy"` —— 插件侧的「本帧拿不到锁，暂时不知道」。
///
/// 插件为了**永不阻塞 UI 线程**，`status_json` / `dir_stats_json` 都用
/// `try_lock` / `try_read`：拿不到就立刻回 `state:"busy"`。宿主必须把它当成
/// 「本帧无新信息」：保持上一帧的状态、上一帧的霓虹条与扫光，
/// **绝不能**当成 `idle` / 空索引 / 「未收录」—— 否则清空或扫描收尾的那
/// 几百毫秒里，整页会先被抹掉再长回来（闪烁），甚至永久停在「未收录」。
fn index_is_busy(json: &str) -> bool { index_status_state(json) == "busy" }

/// 用一份新的状态 JSON 覆盖上一份；`state:"busy"` 的帧**不覆盖**。
///
/// 返回 true 表示这一帧真的有信息（调用方据此重取子项统计 / 重置计时）。
/// 抽成纯函数是为了让「busy 不覆盖上一帧」这条规则可以被单测直接盯住 ——
/// 它是「清空时霓虹条不闪烁、状态卡不跳字」的唯一保证。
fn merge_index_status(prev: &mut String, new: &str) -> bool {
    if index_is_busy(new) { return false; }
    *prev = new.to_owned();
    true
}

/// 目录统计**已有的那一条**：只有在「本来没有真数据」时才给出「忙」占位。
///
/// 返回 `None` = 保持缓存原样（已经有真数据，一个像素都别动）；
/// 返回 `Some(stats)` = 写入这条占位：`missing_state = 1`（索引中 → 扫光），
/// `busy = true`（下一帧由补取通道替换成真数据）。
/// 注意占位**永远不会**是 `missing_state = 2`（未收录）：那会把「暂时不知道」
/// 画成「这个文件没被索引」，正是之前那一版闪烁的来源。
fn busy_placeholder(prev: Option<&IndexDirStats>) -> Option<IndexDirStats> {
    if prev.map_or(false, |s| !s.busy) { return None; }
    Some(IndexDirStats { missing_state: 1, busy: true, ..Default::default() })
}

/// 解析 `zf_index_dir_stats` 的 JSON（真实契约见 `loader::index_dir_stats`）。
///
/// 只用 `serde_json::Value` 按名取字段，所以**未知的顶层 / 子项字段一律忽略**
/// 而不是报错：插件以后加字段（比如更细的耗时）不会把整个目录打成「未收录」。
/// 任何缺字段都退化成「未收录」，绝不 panic，也绝不把未知状态当成「已完整
/// 索引」。
///
/// `truncated` 显式读取（缺省 `false`）：它表示 `items` 只是前缀，画法不变，
/// 只用来给状态栏一句非阻塞提示，**不**参与「这个目录有没有索引」的判断。
///
/// `state:"busy"` 是特例：插件本帧拿不到锁。它的 `missing_state` 取 1
/// （索引中 = 扫光），不是 2（未收录）——「暂时不知道」绝不能表达成
/// 「这个文件没被索引」。正常路径下 `fetch_index_dir_stats` 会在写缓存前
/// 就拦下 busy，这里是二道保险。
fn parse_index_dir_stats(js: &str) -> IndexDirStats {
    let mut out = IndexDirStats { missing_state: 2, ..Default::default() };
    let Ok(v) = serde_json::from_str::<serde_json::Value>(js) else { return out };
    let state = v.get("state").and_then(|x| x.as_str()).unwrap_or("");
    let complete = v.get("complete").and_then(|x| x.as_bool()).unwrap_or(false);
    out.missing_state = if state == "busy" || (!complete && state == "scanning") {
        1
    } else {
        2
    };
    out.truncated = v.get("truncated").and_then(|x| x.as_bool()).unwrap_or(false);
    let mut map = HashMap::new();
    if let Some(items) = v.get("items").and_then(|x| x.as_object()) {
        map.reserve(items.len().min(4096));
        for (name, c) in items {
            let size = c.get("s").and_then(|x| x.as_u64()).unwrap_or(0);
            let k = c.get("k").and_then(|x| x.as_u64()).unwrap_or(2) as u8;
            map.insert(name.clone(), IndexChild { size, state: k.min(2) });
        }
    }
    out.children = std::sync::Arc::new(map);
    out
}

/// 从索引状态 JSON 里取 `state`（形如 `"state":"ready"`，键序固定）。
/// 只做子串查找，避免为了每帧一次判断反序列化整份 JSON。
fn index_status_state(json: &str) -> &str {
    let Some(i) = json.find("\"state\":\"") else { return "" };
    let rest = &json[i + 9..];
    match rest.find('"') {
        Some(j) => &rest[..j],
        None => "",
    }
}

/// 没有索引快照时交给 `Draw` 的空表（共享一份，避免每帧分配）。
fn empty_index_children() -> std::sync::Arc<HashMap<String, IndexChild>> {
    static EMPTY: std::sync::OnceLock<std::sync::Arc<HashMap<String, IndexChild>>> =
        std::sync::OnceLock::new();
    EMPTY.get_or_init(|| std::sync::Arc::new(HashMap::new())).clone()
}

/// 一条目录快照的估算内存占用。
///
/// 口径（保守，宁可高估）：每条子项 `(名字 len + INDEX_CHILD_OVERHEAD)` 再乘
/// `INDEX_LOAD_NUM / INDEX_LOAD_DEN`（装载因子折算），目录本身算路径 UTF-16
/// 长度 + 固定头。推导见 `INDEX_DIR_CACHE_BYTES` / `INDEX_CHILD_OVERHEAD`。
fn index_dir_stats_cost(dir: &Path, stats: &IndexDirStats) -> usize {
    let mut bytes = dir.as_os_str().len()
        .saturating_mul(2) // Windows 路径是 UTF-16 存储
        .saturating_add(INDEX_DIR_ENTRY_OVERHEAD);
    for name in stats.children.keys() {
        let per = name.len().saturating_add(INDEX_CHILD_OVERHEAD);
        bytes = bytes.saturating_add(per.saturating_mul(INDEX_LOAD_NUM) / INDEX_LOAD_DEN);
    }
    bytes
}

/// 缓存当前的估算占用（字节）。
fn index_dir_cache_bytes(cache: &HashMap<PathBuf, IndexDirStats>) -> usize {
    cache.iter().fold(0usize, |acc, (k, v)| acc.saturating_add(index_dir_stats_cost(k, v)))
}

/// 把缓存压回预算内：目录数 ≤ `INDEX_DIR_CACHE_MAX` **且** 字节 ≤
/// `INDEX_DIR_CACHE_BYTES`，两个上限都按「最久未用」（`used` 最小）优先淘汰。
///
/// 只在 `len() > 1` 时淘汰：刚取到的那条目录统计必须留下。否则一个 20,000 条
/// 的大目录会把自己挤掉，列表反而一条条都没有（比超预算更糟）。
fn trim_index_dir_cache(cache: &mut HashMap<PathBuf, IndexDirStats>) {
    while cache.len() > 1
        && (cache.len() > INDEX_DIR_CACHE_MAX
            || index_dir_cache_bytes(cache) > INDEX_DIR_CACHE_BYTES)
    {
        let Some(oldest) = cache.iter().min_by_key(|(_, v)| v.used).map(|(k, _)| k.clone())
        else { break };
        cache.remove(&oldest);
    }
}

