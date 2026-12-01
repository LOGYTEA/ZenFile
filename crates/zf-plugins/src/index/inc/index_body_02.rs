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
