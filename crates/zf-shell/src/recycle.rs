//! 回收站支持：枚举 / 还原 / 永久删除 / 清空。
//!
//! 底层是 `trash` crate 的 `os_limited` API（Windows Shell 回收站），因此
//! 与资源管理器看到的是同一份数据。枚举、元数据读取和 IFileOperation 都
//! 可能走 COM 且很慢（几百项时能到数秒），统一放后台线程；UI 只读内存快照。

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use zenfile_core::model::{self, Entry, FileKind, VIRTUAL_RECYCLE};

#[derive(Clone, Debug)]
pub struct RecycleRow {
    pub name: String,
    /// 删除前的完整路径，显示在「原位置」列 / 悬停提示里。
    pub original: String,
    pub deleted: i64,
    pub size: u64,
    pub is_dir: bool,
    /// 编码进伪路径的稳定标识。
    pub id: String,
    pub path: PathBuf,
}

/// 后台操作类型。UI 只提交任务，绝不直接调 Shell API。
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ActionKind { Restore, Purge, Empty }

fn kind_is_empty(kind: ActionKind) -> bool { kind == ActionKind::Empty }

/// id -> (大小, 是否文件夹)。删除项的内容不会变，可跨刷新复用，避免每次
/// 都对全部条目做一遍 IShellItem2 属性查询。只保留当前存在的 id，自动收敛。
type Meta = HashMap<String, (u64, bool)>;

struct State {
    rows: Arc<Vec<RecycleRow>>,
    /// 伪路径 -> 删除前完整路径。列表每帧都会查，不能线性扫 359 项。
    originals: Arc<HashMap<PathBuf, String>>,
    entries: Arc<Vec<Entry>>,
    total: u64,
    items: Vec<trash::TrashItem>,
    meta: Meta,
    /// 每次成功刷新自增；UI 只在 gen 变化时重建 DirView。
    gen: u64,
    at: Instant,
    busy: bool,
    op_busy: bool,
    /// 一次 force 请求撞上正在枚举时记下来，下一次轮询补上，避免清空后
    /// 界面停留在旧快照最多 8 秒。
    pending_force: bool,
    error: Option<String>,
}

fn state() -> &'static Mutex<State> {
    static S: OnceLock<Mutex<State>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(State {
        rows: Arc::new(Vec::new()), originals: Arc::new(HashMap::new()),
        entries: Arc::new(Vec::new()), total: 0,
        items: Vec::new(), meta: Meta::new(), gen: 0,
        at: Instant::now() - Duration::from_secs(60),
        busy: false, op_busy: false, pending_force: false, error: None,
    }))
}

fn hex(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 2);
    for b in s.as_bytes() { out.push_str(&format!("{b:02x}")); }
    out
}

fn unhex(s: &str) -> Option<String> {
    if !s.len().is_multiple_of(2) { return None; }
    let mut bytes = Vec::with_capacity(s.len() / 2);
    let mut i = 0;
    while i + 2 <= s.len() {
        bytes.push(u8::from_str_radix(&s[i..i + 2], 16).ok()?);
        i += 2;
    }
    String::from_utf8(bytes).ok()
}

fn id_of(item: &trash::TrashItem) -> String {
    item.id.to_string_lossy().into_owned()
}

fn row_path(id: &str) -> PathBuf {
    PathBuf::from(format!("{VIRTUAL_RECYCLE}/{}", hex(id)))
}

/// 从回收站条目的伪路径还原出 TrashItem::id。
fn path_id(path: &Path) -> Option<String> {
    path.to_string_lossy()
        .strip_prefix(&format!("{VIRTUAL_RECYCLE}/"))
        .and_then(unhex)
}

/// 选中态用的伪路径是否属于回收站（is_recycle 只匹配页根）。
pub fn is_item_path(path: &Path) -> bool {
    path.to_string_lossy().starts_with(&format!("{VIRTUAL_RECYCLE}/"))
}

fn build_entries(rows: &[RecycleRow]) -> Vec<Entry> {
    rows.iter().map(|r| Entry {
        name: r.name.clone(),
        path: r.path.clone(),
        is_dir: r.is_dir,
        size: r.size,
        modified: r.deleted,
        kind: if r.is_dir { FileKind::Folder }
              else { model::classify(Path::new(&r.original), false) },
        attributes: 0,
    }).collect()
}

fn load(cached: &Meta)
    -> Result<(Vec<RecycleRow>, Vec<trash::TrashItem>, Meta), String>
{
    let mut items = trash::os_limited::list()
        .map_err(|e| format!("无法读取回收站：{e}"))?;
    // 最近删除的排前面，顺序稳定才可安全用索引渲染。
    items.sort_by(|a, b| b.time_deleted.cmp(&a.time_deleted)
        .then_with(|| a.name.cmp(&b.name)));
    let mut meta = Meta::with_capacity(items.len());
    let rows: Vec<RecycleRow> = items.iter().map(|it| {
        let id = id_of(it);
        let (size, is_dir) = match cached.get(&id) {
            Some(v) => *v,
            None => {
                let m = trash::os_limited::metadata(it).ok();
                let is_dir = m.as_ref()
                    .map(|m| matches!(m.size, trash::TrashItemSize::Entries(_)))
                    .unwrap_or(false);
                let size = match m.as_ref().and_then(|m| m.size.size()) {
                    Some(s) => s,
                    None if is_dir => dir_size(Path::new(&it.id)),
                    None => 0,
                };
                (size, is_dir)
            }
        };
        meta.insert(id.clone(), (size, is_dir));
        RecycleRow {
            name: it.name.to_string_lossy().into_owned(),
            original: it.original_path().to_string_lossy().into_owned(),
            deleted: it.time_deleted,
            size, is_dir,
            path: row_path(&id),
            id,
        }
    }).collect();
    Ok((rows, items, meta))
}

/// 触发一次后台刷新；`force` 用于进入页面 / 操作完成后立刻重读。
/// 正在跑时不重复派发。TTL 8 秒，且调用方只在真的有回收站页时轮询。
pub fn refresh(force: bool) {
    let (need, cached) = {
        let Ok(mut g) = state().lock() else { return; };
        if force { g.pending_force = true; }
        let stale = g.at.elapsed() > Duration::from_secs(8);
        // force 必须能穿透 op_busy：清空/还原完成后就是在操作线程里调用的。
        let go = !g.busy && (g.pending_force || (!g.op_busy && stale));
        if go { g.busy = true; g.pending_force = false; }
        (go, g.meta.clone())
    };
    if !need { return; }
    let spawned = std::thread::Builder::new()
        .name("zenfile-recycle".into())
        .stack_size(256 * 1024)
        .spawn(move || {
            let result = load(&cached);
            if let Ok(mut g) = state().lock() {
                match result {
                    Ok((rows, items, meta)) => {
                        g.total = rows.iter().map(|r| r.size).sum();
                        g.originals = Arc::new(rows.iter()
                            .map(|r| (r.path.clone(), r.original.clone())).collect());
                        g.entries = Arc::new(build_entries(&rows));
                        g.rows = Arc::new(rows);
                        g.items = items;
                        g.meta = meta;
                        g.error = None;
                        g.gen = g.gen.wrapping_add(1);
                    }
                    Err(e) => g.error = Some(e),
                }
                g.busy = false;
                g.at = Instant::now();
            }
        });
    if spawned.is_err() {
        if let Ok(mut g) = state().lock() { g.busy = false; }
    }
}

pub fn generation() -> u64 { state().lock().map(|g| g.gen).unwrap_or(0) }

/// (条数, 合计大小, 是否在读取)。工具条用，不再每帧克隆整张表。
pub fn summary() -> (usize, u64, bool) {
    state().lock().map(|g| (g.rows.len(), g.total, g.busy || g.op_busy))
        .unwrap_or((0, 0, false))
}

pub fn action_busy() -> bool {
    state().lock().map(|g| g.op_busy).unwrap_or(false)
}

pub fn rows() -> Arc<Vec<RecycleRow>> {
    state().lock().map(|g| g.rows.clone()).unwrap_or_default()
}

pub fn error() -> Option<String> {
    state().lock().ok().and_then(|g| g.error.clone())
}

pub fn busy() -> bool {
    state().lock().map(|g| g.busy).unwrap_or(false)
}

/// 条目的删除前完整路径，用于「原位置」列和悬停提示。
pub fn original_for(path: &Path) -> Option<String> {
    state().lock().ok().and_then(|g| g.originals.get(path).cloned())
}

/// Windows Shell 对回收站里的文件夹只返回 `TrashItemSize::Entries(n)`，
/// 它的 `size()` 返回 `None`：直接求和会把所有目录算成 0 字节，合计容量
/// 因此永远偏低。`TrashItem.id` 是 `$Recycle.Bin` 下的解析名，按真实路径
/// 迭代求占用；有硬性上限，读不到时回退 0，绝不阻塞枚举线程。
fn dir_size(root: &Path) -> u64 {
    let mut total = 0u64;
    let mut visited = 0usize;
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else { continue; };
        for de in rd.flatten() {
            visited += 1;
            if visited > 20_000 || stack.len() > 64 { return total; }
            let Ok(md) = de.metadata() else { continue; };
            if md.is_dir() { stack.push(de.path()); }
            else { total = total.saturating_add(md.len()); }
        }
    }
    total
}

fn by_paths(paths: &[PathBuf]) -> Vec<trash::TrashItem> {
    let wanted: HashSet<String> = paths.iter().filter_map(|p| path_id(p)).collect();
    if wanted.is_empty() { return Vec::new(); }
    state().lock().map(|g| g.items.iter()
        .filter(|it| wanted.contains(&id_of(it)))
        .cloned().collect()).unwrap_or_default()
}

pub fn set_op_busy(v: bool) {
    if let Ok(mut g) = state().lock() { g.op_busy = v; }
}

/// 由 OpQueue 的 worker 调用：分批执行 IFileOperation，每批推进进度并响应
/// 暂停 / 取消。单次 purge_all 处理几百项是原子阻塞，给不出中间进度，
/// 拆批后进度条与复制/移动的行为一致。
pub fn run_chunked(p: &std::sync::Arc<crate::ops::Progress>,
                   kind: ActionKind, paths: &[PathBuf]) -> Result<(), String> {
    use std::sync::atomic::Ordering;

    // 「清空」先拿内存快照，而不是一上来就全量 Shell 枚举。
    //
    // 旧实现在这里同步调 `trash::os_limited::list()`：几百个条目就是几百次
    // COM 属性查询，耗时可达数秒，而这期间 `done` 恒为 0——用户看到的就是
    // 「点了清空，窗口卡在 0% 不动」。快照本来就是后台线程枚举好的，先用它
    // 立刻开工，进度从第一项起就能推进；等主体清完再补一次枚举，把快照之后
    // 才删进回收站的残留一并清掉（正确性不依赖快照的新鲜度）。
    let (items, need_sweep) = match kind {
        ActionKind::Empty => {
            let snap = state().lock().map(|g| g.items.clone()).unwrap_or_default();
            if snap.is_empty() {
                // 从没进过回收站页 / 快照为空：只能同步枚举一次，没有别的来源。
                (trash::os_limited::list().unwrap_or_default(), false)
            } else {
                (snap, true)
            }
        }
        ActionKind::Restore | ActionKind::Purge => (by_paths(paths), false),
    };
    // 分母用真实待处理条数。提交阶段用的是 UI 快照条数，两者可能不同，
    // 不校正就会出现「38 / 738 却已到 100%」这种自相矛盾的读数。
    p.total_live.store(items.len() as u64, Ordering::Relaxed);
    let mut first_err: Option<String> = None;
    let mut failed = 0usize;
    // 一次 IFileOperation 只处理一个条目。批量调用里删除一个含大量文件的
    // 文件夹可能耗时数秒，且 Windows 不提供中途 Abort，取消请求只能等整批
    // 结束才被发现（表现为「正在停止…」卡死、进度恒为 0%）。逐项执行把
    // 控制点压到单项边界，取消/暂停在毫秒级生效，进度也随之逐项推进。
    let mut processed = 0u64;
    for item in items.iter() {
        if let Err(e) = crate::ops::control(p) {
            set_op_busy(false);
            refresh(true);
            return Err(e);
        }
        let r = match kind {
            ActionKind::Restore =>
                trash::os_limited::restore_all(vec![item.clone()]),
            ActionKind::Purge | ActionKind::Empty =>
                trash::os_limited::purge_all(std::iter::once(item)),
        };
        processed += 1;
        // 写真实条目数，不再按 p.total 缩放。缩放值只有在分母等于提交时
        // 快照时才成立；一旦真实回收站比快照多（清空路径必然如此），
        // `done/total` 会算出超过 100% 或被压到远小于真实进度，连续进度
        // 模型也就跟着算错。分母由上面的 total_live 校正，这里只报原始值。
        p.files_done.store(processed as usize - failed, Ordering::Relaxed);
        p.done.store(processed, Ordering::Relaxed);
        // 删完当前这一项就再检查一次；取消无需等待下一批开始。
        if let Err(e) = crate::ops::control(p) {
            set_op_busy(false);
            refresh(true);
            return Err(e);
        }
        // 单项失败不再中断整批：一个被占用的条目不该挡住其余项被清掉。
        // 记下首个错误与失败总数，收尾时一并汇报。
        if r.is_err() {
            failed += 1;
            if first_err.is_none() {
                first_err = Some(match kind {
                    ActionKind::Restore => format!("还原失败：{}", r.unwrap_err()),
                    ActionKind::Purge => format!("永久删除失败：{}", r.unwrap_err()),
                    ActionKind::Empty => format!("清空回收站失败：{}", r.unwrap_err()),
                });
            }
        }
    }
    // 快照是「开始清空那一刻」的集合；清空期间别的程序仍可能往回收站里丢
    // 东西。主体清完后补一次枚举，只处理快照里没有的新条目，把残留清干净。
    // 补清同样逐项推进进度，所以曲线不会在这里突然停住。
    if need_sweep && first_err.is_none() {
        let known: HashSet<String> = items.iter().map(id_of).collect();
        if let Ok(fresh) = trash::os_limited::list() {
            let extra: Vec<trash::TrashItem> = fresh.into_iter()
                .filter(|it| !known.contains(&id_of(it)))
                .collect();
            if !extra.is_empty() {
                p.total_live.store(processed + extra.len() as u64, Ordering::Relaxed);
                for item in &extra {
                    if crate::ops::control(p).is_err() { break; }
                    let _ = trash::os_limited::purge_all(std::iter::once(item));
                    processed += 1;
                    p.files_done.store(processed as usize - failed, Ordering::Relaxed);
                    p.done.store(processed, Ordering::Relaxed);
                }
            }
        }
    }
    set_op_busy(false);
    // 成功或中途失败都可能已改变回收站内容，必须重读快照。
    refresh(true);
    match first_err {
        Some(e) => Err(if failed > 1 {
            format!("{e}（共失败 {failed} 项）")
        } else {
            e
        }),
        None => Ok(()),
    }
}

/// 删除到系统回收站（不硬删除）。给操作队列用，能拿到具体错误类型。
pub fn trash_path(path: &Path) -> Result<(), trash::Error> {
    trash::delete(path)
}

/// 「拒绝访问」类错误需要 UAC 提权；其它错误直接反馈给用户。
pub fn is_denied(e: &trash::Error) -> bool {
    if let trash::Error::Os { code, .. } = e {
        // ERROR_ACCESS_DENIED / ERROR_PRIVILEGE_NOT_HELD / HRESULT 变体
        if *code == 5 || *code == 1314 || (*code as u32 & 0xffff) == 5 { return true; }
    }
    let s = format!("{e}");
    s.contains("denied") || s.contains("权限") || s.contains("拒绝")
        || s.contains("Access is denied")
}

/// 把回收站快照映射成文件列表用的 Entry。视图只在 gen 变化时重建，
/// 因此这里的克隆不再每 400 ms 发生一次。
pub fn entries() -> Vec<Entry> {
    state().lock().map(|g| (*g.entries).clone()).unwrap_or_default()
}

/// 页根路径，供导航入口复用。
pub fn root() -> PathBuf { model::recycle_path() }

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    /// 真机验证：Shell 回收站可枚举、元数据可读、伪路径与 TrashItem::id
    /// 能无损往返（还原/永久删除完全依赖这个映射）。
    #[test]
    fn recycle_snapshot_round_trips_on_this_machine() {
        let items = trash::os_limited::list().expect("回收站应可枚举");
        for it in items.iter().take(3) {
            let _ = trash::os_limited::metadata(it);
        }
        let (rows, _, _) = load(&Meta::new()).expect("快照应可构建");
        assert_eq!(rows.len(), items.len());
        assert!(rows.iter().all(|r| !r.name.is_empty()));
        assert!(rows.iter().all(|r| is_item_path(&r.path)));
        assert!(rows.iter().all(|r| path_id(&r.path).as_deref() == Some(r.id.as_str())),
                "伪路径必须能还原出 TrashItem::id");
    }

    /// 同名的多个删除项是 Windows 的正常状态（每次删除都有独立的解析名和
    /// 删除时间），不是枚举重复。这里断言 id 唯一、且构建出的伪路径唯一。
    #[test]
    fn duplicate_names_are_distinct_items_not_an_enumeration_bug() {
        let items = trash::os_limited::list().expect("回收站应可枚举");
        let ids: HashSet<String> = items.iter().map(id_of).collect();
        assert_eq!(ids.len(), items.len(), "Shell 不应返回重复 id");
        let mut seen_names = HashSet::new();
        let mut dup_names = 0usize;
        for it in &items {
            if !seen_names.insert(it.name.clone()) { dup_names += 1; }
        }
        let (rows, _, _) = load(&Meta::new()).expect("快照应可构建");
        let paths: HashSet<PathBuf> = rows.iter().map(|r| r.path.clone()).collect();
        assert_eq!(paths.len(), rows.len(), "同名项也必须有不同的伪路径");
        eprintln!("[recycle] {} 项，{} 个同名重复（均视为独立删除项）",
                  items.len(), dup_names);
    }

    /// Shell 对文件夹只给条目数，旧实现把它们的字节数记成 0，合计容量
    /// 因此永远偏低。这里确认按真实路径求和。
    #[test]
    fn directory_size_counts_real_file_bytes() {
        let dir = std::env::temp_dir().join("zf-dir-size-probe");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join("a.bin"), vec![0u8; 1000]).unwrap();
        std::fs::write(dir.join("sub").join("b.bin"), vec![0u8; 2000]).unwrap();
        assert_eq!(dir_size(&dir), 3000);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 逐项执行时，取消的控制点必须在单项边界内可见，不需要等待整批。
    #[test]
    fn cancellation_is_visible_at_the_next_item_boundary() {
        let p = std::sync::Arc::new(crate::ops::Progress {
            id: 99, kind: crate::ops::OpKind::RecycleEmpty,
            label: String::new(), detail: String::new(),
            started: std::time::Instant::now(),
            done: std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0)),
            total: 10, total_live: std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0)),
            counting: std::sync::atomic::AtomicBool::new(false),
            unit: crate::ops::OpUnit::Items, total_bytes: 0,
            files_done: std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            files_total: 10,
            skipped: std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            finished: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            policy: std::sync::Arc::new(std::sync::Mutex::new(crate::ops::CopyPolicy::Single)),
            effective_policy: std::sync::Arc::new(std::sync::Mutex::new(crate::ops::CopyPolicy::Single)),
            auto_candidate: std::sync::Arc::new(std::sync::Mutex::new(None)),
            auto_tried: std::sync::Arc::new(std::sync::Mutex::new(Vec::new())),
            thread_limit: crate::ops::effective_thread_limit(4),
            finished_at: std::sync::Arc::new(std::sync::Mutex::new(None)),
            reported: std::sync::atomic::AtomicBool::new(false),
            cancelled: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            paused: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            error: std::sync::Arc::new(std::sync::Mutex::new(None)),
        });
        assert!(crate::ops::control(&p).is_ok());
        p.cancelled.store(true, std::sync::atomic::Ordering::Relaxed);
        assert_eq!(crate::ops::control(&p).unwrap_err(), crate::ops::CANCEL_TOKEN);
    }
}
